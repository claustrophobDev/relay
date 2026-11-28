use crate::{
    actions::{NetworkActions, validate_credentials},
    error::{Error, Result},
    security::{self, Redactor, Vault},
    storage::{self, Integration, Member, RunSummary, Workflow},
    worker::log_event,
};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{ConnectInfo, DefaultBodyLimit, FromRequestParts, Path, Query, Request, State},
    http::{HeaderMap, StatusCode, header, request::Parts},
    middleware::{self, Next},
    response::Response,
    routing::{get, post},
};
use relay_engine::{Graph, Kind, Node};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgPool;
use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use uuid::Uuid;

#[derive(Clone)]
pub struct App {
    pub db: PgPool,
    pub vault: Vault,
    rate: Arc<Mutex<Rate>>,
    debug_slots: Arc<tokio::sync::Semaphore>,
}

struct Rate {
    started: Instant,
    total: usize,
    clients: HashMap<IpAddr, usize>,
}

impl App {
    pub fn new(db: PgPool, vault: Vault) -> Self {
        Self {
            db,
            vault,
            debug_slots: Arc::new(tokio::sync::Semaphore::new(2)),
            rate: Arc::new(Mutex::new(Rate {
                started: Instant::now(),
                total: 0,
                clients: HashMap::new(),
            })),
        }
    }
}

pub fn router(app: App) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/api/me", get(me))
        .route("/api/workspaces", post(create_workspace))
        .route("/api/members", get(members).post(add_member))
        .route("/api/members/{id}", axum::routing::delete(revoke_member))
        .route("/api/workflows", get(workflows).post(create_workflow))
        .route(
            "/api/workflows/{id}",
            get(get_workflow).put(update_workflow),
        )
        .route("/api/workflows/{id}/webhook", post(rotate_webhook))
        .route("/api/workflows/{id}/runs", post(start_run))
        .route(
            "/api/integrations",
            get(integrations).post(create_integration),
        )
        .route(
            "/api/integrations/{id}",
            axum::routing::put(update_integration).delete(remove_integration),
        )
        .route("/api/runs", get(runs))
        .route("/api/runs/{id}", get(run_detail))
        .route("/api/runs/{id}/cancel", post(cancel_run))
        .route("/api/debug", post(debug))
        .route(
            "/hooks/{id}",
            post(webhook).layer(DefaultBodyLimit::max(storage::MAX_INPUT)),
        )
        .layer(DefaultBodyLimit::max(524_288))
        .layer(middleware::from_fn_with_state(app.clone(), rate_limit))
        .layer(middleware::from_fn(no_cache))
        .with_state(app)
}

async fn no_cache(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    response
}

async fn rate_limit(State(app): State<App>, request: Request, next: Next) -> Result<Response> {
    if request.uri().path() != "/health" {
        let ip = request
            .extensions()
            .get::<ConnectInfo<SocketAddr>>()
            .map(|info| info.0.ip())
            .unwrap_or(IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED));
        let mut rate = app.rate.lock().map_err(|_| Error::internal())?;
        if rate.started.elapsed() >= Duration::from_secs(60) {
            *rate = Rate {
                started: Instant::now(),
                total: 0,
                clients: HashMap::new(),
            };
        }
        if rate.total >= 5000 {
            return Err(Error::limited("Service request limit reached"));
        }
        let count = rate.clients.entry(ip).or_default();
        if *count >= 1200 {
            return Err(Error::limited("Client request limit reached"));
        }
        *count += 1;
        rate.total += 1;
    }
    Ok(next.run(request).await)
}

impl FromRequestParts<App> for Member {
    type Rejection = Error;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self> {
        let token = parts
            .headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "))
            .filter(|value| (32..=128).contains(&value.len()))
            .ok_or_else(Error::unauthorized)?;
        sqlx::query_as("SELECT id,workspace_id,name,role FROM members WHERE token_hash=$1")
            .bind(security::digest(token))
            .fetch_optional(&app.db)
            .await?
            .ok_or_else(Error::unauthorized)
    }
}

async fn health(State(app): State<App>) -> Result<Json<Value>> {
    sqlx::query("SELECT 1").execute(&app.db).await?;
    Ok(Json(json!({"status":"ok"})))
}

async fn me(State(app): State<App>, actor: Member) -> Result<Json<Value>> {
    let (name,): (String,) = sqlx::query_as("SELECT name FROM workspaces WHERE id=$1")
        .bind(actor.workspace_id)
        .fetch_one(&app.db)
        .await?;
    Ok(Json(json!({"member":actor,"workspace_name":name})))
}

#[derive(Deserialize)]
struct Name {
    name: String,
}

async fn create_workspace(
    State(app): State<App>,
    actor: Member,
    Json(data): Json<Name>,
) -> Result<(StatusCode, Json<Value>)> {
    actor.owner()?;
    let name = storage::checked_name(&data.name)?;
    let mut tx = app.db.begin().await?;
    let workspace = Uuid::new_v4();
    let id = Uuid::new_v4();
    let token = security::token();
    sqlx::query("INSERT INTO workspaces (id,name) VALUES ($1,$2)")
        .bind(workspace)
        .bind(name)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO members (id,workspace_id,name,role,token_hash) VALUES ($1,$2,$3,'owner',$4)",
    )
    .bind(id)
    .bind(workspace)
    .bind(&actor.name)
    .bind(security::digest(&token))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({"workspace_id":workspace,"token":token})),
    ))
}

async fn members(State(app): State<App>, actor: Member) -> Result<Json<Vec<Member>>> {
    actor.owner()?;
    let members = sqlx::query_as("SELECT id,workspace_id,name,role FROM members WHERE workspace_id=$1 ORDER BY created_at LIMIT 200")
        .bind(actor.workspace_id).fetch_all(&app.db).await?;
    Ok(Json(members))
}

#[derive(Deserialize)]
struct Invitation {
    name: String,
    role: String,
}

async fn add_member(
    State(app): State<App>,
    actor: Member,
    Json(data): Json<Invitation>,
) -> Result<(StatusCode, Json<Value>)> {
    actor.owner()?;
    let name = storage::checked_name(&data.name)?;
    if !matches!(data.role.as_str(), "editor" | "viewer") {
        return Err(Error::bad("Select the editor or viewer role"));
    }
    let id = Uuid::new_v4();
    let token = security::token();
    sqlx::query(
        "INSERT INTO members (id,workspace_id,name,role,token_hash) VALUES ($1,$2,$3,$4,$5)",
    )
    .bind(id)
    .bind(actor.workspace_id)
    .bind(name)
    .bind(&data.role)
    .bind(security::digest(&token))
    .execute(&app.db)
    .await?;
    Ok((StatusCode::CREATED, Json(json!({"id":id,"token":token}))))
}

async fn revoke_member(
    State(app): State<App>,
    actor: Member,
    Path(id): Path<Uuid>,
) -> Result<StatusCode> {
    actor.owner()?;
    let result =
        sqlx::query("DELETE FROM members WHERE id=$1 AND workspace_id=$2 AND role<>'owner'")
            .bind(id)
            .bind(actor.workspace_id)
            .execute(&app.db)
            .await?;
    if result.rows_affected() == 0 {
        return Err(Error::not_found());
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn workflows(State(app): State<App>, actor: Member) -> Result<Json<Vec<Workflow>>> {
    let items = sqlx::query_as(
        "SELECT id,name,current_version AS version,updated_at,
        webhook_secret IS NOT NULL AS webhook_configured FROM workflows
        WHERE workspace_id=$1 ORDER BY updated_at DESC LIMIT 200",
    )
    .bind(actor.workspace_id)
    .fetch_all(&app.db)
    .await?;
    Ok(Json(items))
}

async fn get_workflow(
    State(app): State<App>,
    actor: Member,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>> {
    Ok(Json(
        storage::get_workflow(&app.db, actor.workspace_id, id)
            .await?
            .response(),
    ))
}

#[derive(Deserialize)]
struct WorkflowInput {
    name: String,
    graph: Graph,
    version: Option<i32>,
}

async fn create_workflow(
    State(app): State<App>,
    actor: Member,
    Json(data): Json<WorkflowInput>,
) -> Result<(StatusCode, Json<Value>)> {
    actor.edit()?;
    let name = storage::checked_name(&data.name)?;
    let interval = storage::schedule_interval(&data.graph)?;
    let id = Uuid::new_v4();
    let mut tx = app.db.begin().await?;
    storage::validate_integrations(&mut tx, actor.workspace_id, &data.graph).await?;
    sqlx::query("INSERT INTO workflows (id,workspace_id,name,schedule_seconds,next_run_at)
        VALUES ($1,$2,$3,$4,CASE WHEN $4::int IS NULL THEN NULL ELSE now()+make_interval(secs => $4::int) END)")
        .bind(id).bind(actor.workspace_id).bind(name).bind(interval).execute(&mut *tx).await?;
    sqlx::query(
        "INSERT INTO workflow_versions (workflow_id,version,name,graph) VALUES ($1,1,$2,$3)",
    )
    .bind(id)
    .bind(name)
    .bind(sqlx::types::Json(data.graph))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok((
        StatusCode::CREATED,
        Json(
            storage::get_workflow(&app.db, actor.workspace_id, id)
                .await?
                .response(),
        ),
    ))
}

async fn update_workflow(
    State(app): State<App>,
    actor: Member,
    Path(id): Path<Uuid>,
    Json(data): Json<WorkflowInput>,
) -> Result<Json<Value>> {
    actor.edit()?;
    let name = storage::checked_name(&data.name)?;
    let interval = storage::schedule_interval(&data.graph)?;
    let webhook = matches!(
        data.graph.validate().map_err(Error::bad)?.kind,
        Kind::Webhook
    );
    let expected = data
        .version
        .ok_or_else(|| Error::bad("Send the current workflow version"))?;
    let mut tx = app.db.begin().await?;
    storage::validate_integrations(&mut tx, actor.workspace_id, &data.graph).await?;
    let (current,): (i32,) = sqlx::query_as(
        "SELECT current_version FROM workflows WHERE id=$1 AND workspace_id=$2 FOR UPDATE",
    )
    .bind(id)
    .bind(actor.workspace_id)
    .fetch_one(&mut *tx)
    .await?;
    if current != expected {
        return Err(Error::conflict(
            "Workflow changed. Open its latest version and try again",
        ));
    }
    let version = current.checked_add(1).ok_or_else(Error::internal)?;
    sqlx::query(
        "INSERT INTO workflow_versions (workflow_id,version,name,graph) VALUES ($1,$2,$3,$4)",
    )
    .bind(id)
    .bind(version)
    .bind(name)
    .bind(sqlx::types::Json(data.graph))
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE workflows SET name=$2,current_version=$3,updated_at=now(),
        next_run_at=CASE WHEN $4::int IS NULL THEN NULL WHEN schedule_seconds=$4 THEN next_run_at
            ELSE now()+make_interval(secs => $4::int) END,schedule_seconds=$4,
        webhook_secret=CASE WHEN $5 THEN webhook_secret ELSE NULL END WHERE id=$1",
    )
    .bind(id)
    .bind(name)
    .bind(version)
    .bind(interval)
    .bind(webhook)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(
        storage::get_workflow(&app.db, actor.workspace_id, id)
            .await?
            .response(),
    ))
}

async fn rotate_webhook(
    State(app): State<App>,
    actor: Member,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>> {
    actor.owner()?;
    let mut tx = app.db.begin().await?;
    let (graph,): (sqlx::types::Json<Graph>,) = sqlx::query_as("SELECT v.graph FROM workflows w JOIN workflow_versions v
        ON v.workflow_id=w.id AND v.version=w.current_version WHERE w.id=$1 AND w.workspace_id=$2 FOR UPDATE OF w")
        .bind(id).bind(actor.workspace_id).fetch_one(&mut *tx).await?;
    if !matches!(graph.0.validate().map_err(Error::bad)?.kind, Kind::Webhook) {
        return Err(Error::bad("Save a workflow with a Webhook trigger first"));
    }
    let secret = security::token();
    let encrypted = app
        .vault
        .seal("webhook", actor.workspace_id, id, secret.as_bytes())
        .map_err(|_| Error::internal())?;
    sqlx::query("UPDATE workflows SET webhook_secret=$2 WHERE id=$1")
        .bind(id)
        .bind(encrypted)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Json(json!({"path":format!("/hooks/{id}"),"secret":secret})))
}

async fn webhook(
    State(app): State<App>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<(StatusCode, Json<Value>)> {
    let header = |key| {
        headers
            .get(key)
            .and_then(|value| value.to_str().ok())
            .ok_or_else(Error::unauthorized)
    };
    let timestamp = header("x-relay-timestamp")?;
    let signature = header("x-relay-signature")?;
    let mut tx = app.db.begin().await?;
    let (workspace, version, encrypted): (Uuid, i32, Vec<u8>) = sqlx::query_as(
        "SELECT workspace_id,current_version,webhook_secret
        FROM workflows WHERE id=$1 AND webhook_secret IS NOT NULL FOR SHARE",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(Error::unauthorized)?;
    let secret = app
        .vault
        .open("webhook", workspace, id, &encrypted)
        .map_err(|_| Error::internal())?;
    let digest = security::verify_signature(&secret, timestamp, signature, &body)
        .ok_or_else(Error::unauthorized)?;
    let input =
        serde_json::from_slice(&body).map_err(|_| Error::bad("Webhook body must be JSON"))?;
    let inserted = sqlx::query(
        "INSERT INTO webhook_deliveries (workflow_id,signature,expires_at)
        VALUES ($1,$2,now()+interval '11 minutes') ON CONFLICT DO NOTHING",
    )
    .bind(id)
    .bind(digest)
    .execute(&mut *tx)
    .await?;
    if inserted.rows_affected() == 0 {
        return Err(Error::conflict("Webhook delivery already accepted"));
    }
    let run = storage::enqueue(
        &mut tx, &app.vault, workspace, id, version, "webhook", &input,
    )
    .await?;
    tx.commit().await?;
    Ok((StatusCode::ACCEPTED, Json(json!({"id":run}))))
}

async fn start_run(
    State(app): State<App>,
    actor: Member,
    Path(id): Path<Uuid>,
    Json(input): Json<Value>,
) -> Result<(StatusCode, Json<Value>)> {
    actor.edit()?;
    let mut tx = app.db.begin().await?;
    let (version,): (i32,) = sqlx::query_as(
        "SELECT current_version FROM workflows WHERE id=$1 AND workspace_id=$2 FOR SHARE",
    )
    .bind(id)
    .bind(actor.workspace_id)
    .fetch_one(&mut *tx)
    .await?;
    let id = storage::enqueue(
        &mut tx,
        &app.vault,
        actor.workspace_id,
        id,
        version,
        "manual",
        &input,
    )
    .await?;
    tx.commit().await?;
    Ok((StatusCode::ACCEPTED, Json(json!({"id":id}))))
}

async fn integrations(State(app): State<App>, actor: Member) -> Result<Json<Vec<Integration>>> {
    let items = sqlx::query_as(
        "SELECT id,name,kind,created_at FROM integrations WHERE workspace_id=$1
        ORDER BY created_at DESC LIMIT 200",
    )
    .bind(actor.workspace_id)
    .fetch_all(&app.db)
    .await?;
    Ok(Json(items))
}

#[derive(Deserialize)]
struct IntegrationInput {
    name: String,
    kind: String,
    credentials: Value,
}

fn encrypted_integration(
    app: &App,
    tenant: Uuid,
    id: Uuid,
    data: &IntegrationInput,
) -> Result<Vec<u8>> {
    let credentials =
        validate_credentials(&data.kind, data.credentials.clone()).map_err(Error::bad)?;
    let bytes = serde_json::to_vec(&credentials).map_err(|_| Error::internal())?;
    app.vault
        .seal("integration", tenant, id, &bytes)
        .map_err(|_| Error::internal())
}

async fn create_integration(
    State(app): State<App>,
    actor: Member,
    Json(data): Json<IntegrationInput>,
) -> Result<(StatusCode, Json<Integration>)> {
    actor.owner()?;
    let id = Uuid::new_v4();
    let name = storage::checked_name(&data.name)?;
    let encrypted = encrypted_integration(&app, actor.workspace_id, id, &data)?;
    let item = sqlx::query_as(
        "INSERT INTO integrations (id,workspace_id,name,kind,secret)
        VALUES ($1,$2,$3,$4,$5) RETURNING id,name,kind,created_at",
    )
    .bind(id)
    .bind(actor.workspace_id)
    .bind(name)
    .bind(&data.kind)
    .bind(encrypted)
    .fetch_one(&app.db)
    .await?;
    Ok((StatusCode::CREATED, Json(item)))
}

async fn update_integration(
    State(app): State<App>,
    actor: Member,
    Path(id): Path<Uuid>,
    Json(data): Json<IntegrationInput>,
) -> Result<Json<Integration>> {
    actor.owner()?;
    let name = storage::checked_name(&data.name)?;
    let encrypted = encrypted_integration(&app, actor.workspace_id, id, &data)?;
    let item = sqlx::query_as(
        "UPDATE integrations SET name=$4,secret=$5 WHERE id=$1 AND workspace_id=$2 AND kind=$3
        RETURNING id,name,kind,created_at",
    )
    .bind(id)
    .bind(actor.workspace_id)
    .bind(&data.kind)
    .bind(name)
    .bind(encrypted)
    .fetch_one(&app.db)
    .await?;
    Ok(Json(item))
}

async fn remove_integration(
    State(app): State<App>,
    actor: Member,
    Path(id): Path<Uuid>,
) -> Result<StatusCode> {
    actor.owner()?;
    let mut tx = app.db.begin().await?;
    let _: (Uuid,) =
        sqlx::query_as("SELECT id FROM integrations WHERE id=$1 AND workspace_id=$2 FOR UPDATE")
            .bind(id)
            .bind(actor.workspace_id)
            .fetch_one(&mut *tx)
            .await?;
    let reference = json!({"nodes":[{"config":{"integration_id":id}}]});
    let (used,): (bool,) = sqlx::query_as("SELECT EXISTS (SELECT 1 FROM workflows w JOIN workflow_versions v
        ON v.workflow_id=w.id AND v.version=w.current_version WHERE w.workspace_id=$1 AND v.graph @> $2
        UNION ALL SELECT 1 FROM runs r JOIN workflow_versions v
        ON v.workflow_id=r.workflow_id AND v.version=r.version
        WHERE r.workspace_id=$1 AND r.status IN ('queued','running') AND v.graph @> $2)")
        .bind(actor.workspace_id).bind(reference).fetch_one(&mut *tx).await?;
    if used {
        return Err(Error::conflict(
            "This integration is used by a current workflow or an active run",
        ));
    }
    sqlx::query("DELETE FROM integrations WHERE id=$1 AND workspace_id=$2")
        .bind(id)
        .bind(actor.workspace_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct RunQuery {
    before: Option<chrono::DateTime<chrono::Utc>>,
    workflow: Option<Uuid>,
}

async fn runs(
    State(app): State<App>,
    actor: Member,
    Query(filters): Query<RunQuery>,
) -> Result<Json<Vec<RunSummary>>> {
    let query = format!(
        "{} WHERE r.workspace_id=$1 AND ($2::timestamptz IS NULL OR r.created_at<$2)
        AND ($3::uuid IS NULL OR r.workflow_id=$3) ORDER BY r.created_at DESC LIMIT 50",
        storage::RUN_COLUMNS
    );
    let items = sqlx::query_as(&query)
        .bind(actor.workspace_id)
        .bind(filters.before)
        .bind(filters.workflow)
        .fetch_all(&app.db)
        .await?;
    Ok(Json(items))
}

async fn run_detail(
    State(app): State<App>,
    actor: Member,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>> {
    let query = format!(
        "{} WHERE r.workspace_id=$1 AND r.id=$2",
        storage::RUN_COLUMNS
    );
    let summary: RunSummary = sqlx::query_as(&query)
        .bind(actor.workspace_id)
        .bind(id)
        .fetch_one(&app.db)
        .await?;
    let events: Vec<(Value, chrono::DateTime<chrono::Utc>)> =
        sqlx::query_as("SELECT event,created_at FROM node_events WHERE run_id=$1 ORDER BY id")
            .bind(id)
            .fetch_all(&app.db)
            .await?;
    let events: Vec<_> = events
        .into_iter()
        .map(|(mut event, at)| {
            event["at"] = json!(at);
            event
        })
        .collect();
    let (graph,): (Value,) =
        sqlx::query_as("SELECT graph FROM workflow_versions WHERE workflow_id=$1 AND version=$2")
            .bind(summary.workflow_id)
            .bind(summary.version)
            .fetch_one(&app.db)
            .await?;
    Ok(Json(json!({"run":summary,"events":events,"graph":graph})))
}

async fn cancel_run(
    State(app): State<App>,
    actor: Member,
    Path(id): Path<Uuid>,
) -> Result<StatusCode> {
    actor.edit()?;
    let result = sqlx::query("UPDATE runs SET cancel_requested=true,status=CASE WHEN status='queued' THEN 'cancelled' ELSE status END,
        finished_at=CASE WHEN status='queued' THEN now() ELSE finished_at END,input=CASE WHEN status='queued' THEN NULL ELSE input END
        WHERE id=$1 AND workspace_id=$2 AND status IN ('queued','running')")
        .bind(id).bind(actor.workspace_id).execute(&app.db).await?;
    if result.rows_affected() == 0 {
        return Err(Error::not_found());
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct DebugInput {
    node: Node,
    input: Value,
}

async fn debug(
    State(app): State<App>,
    actor: Member,
    Json(data): Json<DebugInput>,
) -> Result<Json<Value>> {
    actor.edit()?;
    if serde_json::to_vec(&data.input).map_or(true, |input| input.len() > storage::MAX_INPUT) {
        return Err(Error::bad("Debug input exceeds 128 KiB"));
    }
    let _permit = app
        .debug_slots
        .try_acquire()
        .map_err(|_| Error::limited("Service is busy"))?;
    let mut tx = app.db.begin().await?;
    let (locked,): (bool,) =
        sqlx::query_as("SELECT pg_try_advisory_xact_lock(hashtextextended($1,42))")
            .bind(actor.workspace_id.to_string())
            .fetch_one(&mut *tx)
            .await?;
    if !locked {
        return Err(Error::limited("Another node debug is in progress"));
    }
    let actions = NetworkActions {
        db: app.db.clone(),
        vault: app.vault.clone(),
        workspace: actor.workspace_id,
    };
    let mut node = data.node;
    node.timeout_ms = node.timeout_ms.min(30_000);
    node.retries = 0;
    let results = Mutex::new((Vec::new(), Redactor::default()));
    relay_engine::debug(&node, data.input, &actions, |event| {
        if let Ok(mut results) = results.lock() {
            let (events, redactor) = &mut *results;
            events.push(log_event(event, redactor));
        }
    })
    .await;
    drop(tx);
    let (events, _) = results.into_inner().map_err(|_| Error::internal())?;
    Ok(Json(json!({"events":events})))
}
