use crate::{
    actions::NetworkActions,
    error::{Error, Result},
    security::{Redactor, Vault},
    storage::enqueue,
};
use relay_engine::{Event, Graph, Status};
use serde_json::{Value, json};
use sqlx::{FromRow, PgPool};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    select,
    sync::{Semaphore, mpsc},
    time,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(FromRow)]
struct Job {
    id: Uuid,
    workspace_id: Uuid,
    workflow_id: Uuid,
    version: i32,
    input: Vec<u8>,
}

pub async fn start(
    db: PgPool,
    vault: Vault,
    worker_count: usize,
    branch_limit: usize,
    shutdown: CancellationToken,
) {
    let permits = Arc::new(Semaphore::new(worker_count));
    let mut poll = time::interval(Duration::from_millis(350));
    let mut schedule = time::interval(Duration::from_secs(2));
    let mut clean = time::interval(Duration::from_secs(30));
    loop {
        select! {
            biased;
            _ = shutdown.cancelled() => break,
            _ = schedule.tick() => {
                if schedule_one(&db, &vault).await.is_err() {
                    tracing::warn!("Schedule polling failed");
                }
            },
            _ = clean.tick() => {
                if cleanup(&db).await.is_err() {
                    tracing::warn!("Queue cleanup failed");
                }
            },
            _ = poll.tick() => {
                while let Ok(permit) = Arc::clone(&permits).try_acquire_owned() {
                    match claim(&db).await {
                        Ok(Some(job)) => {
                            let db = db.clone();
                            let vault = vault.clone();
                            let shutdown = shutdown.clone();
                            tokio::spawn(async move {
                                let _permit = permit;
                                if execute(&db, &vault, &job, branch_limit, shutdown).await.is_err() {
                                    tracing::error!(run = %job.id, "Run processing failed");
                                    let _ = finish(&db, job.id, "interrupted", Some("Run processing failed")).await;
                                }
                            });
                        }
                        Ok(None) => break,
                        Err(_) => { tracing::warn!("Queue polling failed"); break; }
                    }
                }
            }
        }
    }
    let _ = permits.acquire_many(worker_count as u32).await;
}

async fn claim(db: &PgPool) -> Result<Option<Job>> {
    Ok(sqlx::query_as("WITH waiting AS (
        SELECT id FROM runs WHERE status='queued' ORDER BY created_at FOR UPDATE SKIP LOCKED LIMIT 1
    ) UPDATE runs r SET status='running',started_at=now(),deadline_at=now()+interval '15 minutes'
      FROM waiting WHERE r.id=waiting.id RETURNING r.id,r.workspace_id,r.workflow_id,r.version,r.input")
        .fetch_optional(db).await?)
}

async fn schedule_one(db: &PgPool, vault: &Vault) -> Result<()> {
    for _ in 0..10 {
        let mut tx = db.begin().await?;
        let due: Option<(Uuid, Uuid, i32)> = sqlx::query_as("SELECT id,workspace_id,current_version
            FROM workflows WHERE next_run_at <= now() ORDER BY next_run_at FOR UPDATE SKIP LOCKED LIMIT 1")
            .fetch_optional(&mut *tx).await?;
        let Some((id, workspace, version)) = due else {
            break;
        };
        let input = json!({"scheduled_at":chrono::Utc::now()});
        let wait = match enqueue(&mut tx, vault, workspace, id, version, "schedule", &input).await {
            Ok(_) => false,
            Err(Error(axum::http::StatusCode::TOO_MANY_REQUESTS, _)) => true,
            Err(error) => return Err(error),
        };
        sqlx::query(
            "UPDATE workflows SET next_run_at=now()+make_interval(secs =>
            CASE WHEN $2 THEN 30 ELSE schedule_seconds END) WHERE id=$1",
        )
        .bind(id)
        .bind(wait)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
    }
    Ok(())
}

async fn cleanup(db: &PgPool) -> Result<()> {
    sqlx::query("UPDATE runs SET status=CASE WHEN cancel_requested THEN 'cancelled' ELSE 'interrupted' END,
        finished_at=now(),input=NULL,error=CASE WHEN cancel_requested THEN NULL ELSE 'Worker lease expired' END
        WHERE status='running' AND deadline_at<=now()").execute(db).await?;
    sqlx::query("DELETE FROM webhook_deliveries WHERE expires_at<=now()")
        .execute(db)
        .await?;
    Ok(())
}

async fn execute(
    db: &PgPool,
    vault: &Vault,
    job: &Job,
    branch_limit: usize,
    shutdown: CancellationToken,
) -> Result<()> {
    let (graph,): (sqlx::types::Json<Graph>,) =
        sqlx::query_as("SELECT graph FROM workflow_versions WHERE workflow_id=$1 AND version=$2")
            .bind(job.workflow_id)
            .bind(job.version)
            .fetch_one(db)
            .await?;
    let input = vault
        .open("run", job.workspace_id, job.id, &job.input)
        .map_err(|_| Error::internal())?;
    let input: Value = serde_json::from_slice(&input).map_err(|_| Error::internal())?;
    let actions = NetworkActions {
        db: db.clone(),
        vault: vault.clone(),
        workspace: job.workspace_id,
    };
    let cancel = CancellationToken::new();
    let (send, mut events) = mpsc::unbounded_channel();
    let redactor = Mutex::new(Redactor::default());
    let run = relay_engine::run(
        &graph.0,
        input,
        branch_limit,
        &cancel,
        &actions,
        move |event| {
            if let Ok(mut redactor) = redactor.lock() {
                let _ = send.send(log_event(event, &mut redactor));
            }
        },
    );
    tokio::pin!(run);
    let mut poll = time::interval(Duration::from_millis(300));
    let deadline = time::sleep(Duration::from_secs(14 * 60));
    tokio::pin!(deadline);
    let mut stopped = None;
    let status = loop {
        select! {
            _ = shutdown.cancelled(), if !cancel.is_cancelled() => {
                stopped = Some("Worker stopped");
                cancel.cancel();
            },
            _ = &mut deadline, if !cancel.is_cancelled() => {
                stopped = Some("Run exceeded 14 minutes");
                cancel.cancel();
            },
            _ = poll.tick(), if !cancel.is_cancelled() => {
                let (requested,): (bool,) = sqlx::query_as("SELECT cancel_requested FROM runs WHERE id=$1")
                    .bind(job.id).fetch_one(db).await?;
                if requested { cancel.cancel(); }
            },
            Some(event) = events.recv() => insert_event(db, job.id, event).await?,
            result = &mut run => break result,
        }
    };
    while let Ok(event) = events.try_recv() {
        insert_event(db, job.id, event).await?;
    }
    match (status, stopped) {
        (_, Some(reason)) => finish(db, job.id, "interrupted", Some(reason)).await,
        (Ok(Status::Failed), _) => {
            finish(db, job.id, "failed", Some("One or more nodes failed")).await
        }
        (Ok(status), _) => finish(db, job.id, status.as_str(), None).await,
        (Err(_), _) => finish(db, job.id, "failed", Some("Stored graph is invalid")).await,
    }
}

async fn insert_event(db: &PgPool, run: Uuid, event: Value) -> Result<()> {
    sqlx::query("INSERT INTO node_events (run_id,event) VALUES ($1,$2)")
        .bind(run)
        .bind(event)
        .execute(db)
        .await?;
    Ok(())
}

async fn finish(db: &PgPool, id: Uuid, status: &str, error: Option<&str>) -> Result<()> {
    sqlx::query(
        "UPDATE runs SET status=CASE WHEN cancel_requested THEN 'cancelled' ELSE $2 END,
        error=CASE WHEN cancel_requested THEN NULL ELSE $3 END,finished_at=now(),input=NULL
        WHERE id=$1 AND status='running'",
    )
    .bind(id)
    .bind(status)
    .bind(error)
    .execute(db)
    .await?;
    Ok(())
}

pub fn log_event(mut event: Event, redactor: &mut Redactor) -> Value {
    for data in [&mut event.input, &mut event.output].into_iter().flatten() {
        redactor.redact(data);
        if serde_json::to_vec(data).map_or(true, |bytes| bytes.len() > 8192) {
            *data = json!({"preview":"Value exceeds 8 KiB"});
        }
    }
    serde_json::to_value(event).unwrap_or(Value::Null)
}
