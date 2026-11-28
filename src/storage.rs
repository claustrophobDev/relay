use crate::{
    error::{Error, Result},
    security::{self, Vault},
};
use chrono::{DateTime, Utc};
use relay_engine::{Graph, Kind};
use serde::Serialize;
use serde_json::Value;
use sqlx::{FromRow, PgPool, Postgres, Transaction};
use uuid::Uuid;

pub const MAX_INPUT: usize = 131_072;
const BOOTSTRAP_ID: Uuid = Uuid::from_u128(1);

#[derive(Clone, FromRow, Serialize)]
pub struct Member {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub name: String,
    pub role: String,
}

impl Member {
    pub fn edit(&self) -> Result<()> {
        if self.role == "viewer" {
            Err(Error::forbidden())
        } else {
            Ok(())
        }
    }

    pub fn owner(&self) -> Result<()> {
        if self.role == "owner" {
            Ok(())
        } else {
            Err(Error::forbidden())
        }
    }
}

#[derive(FromRow, Serialize)]
pub struct Workflow {
    pub id: Uuid,
    pub name: String,
    pub version: i32,
    pub updated_at: DateTime<Utc>,
    pub webhook_configured: bool,
}

#[derive(FromRow)]
pub struct Version {
    pub id: Uuid,
    pub name: String,
    pub version: i32,
    pub graph: sqlx::types::Json<Graph>,
    pub updated_at: DateTime<Utc>,
    pub webhook_configured: bool,
}

impl Version {
    pub fn response(self) -> Value {
        serde_json::json!({
            "id": self.id, "name": self.name, "version": self.version, "graph": self.graph.0,
            "updated_at": self.updated_at, "webhook_configured": self.webhook_configured
        })
    }
}

#[derive(FromRow, Serialize)]
pub struct RunSummary {
    pub id: Uuid,
    pub workflow_id: Uuid,
    pub workflow_name: String,
    pub version: i32,
    pub source: String,
    pub status: String,
    pub created_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub error: Option<String>,
    pub cancel_requested: bool,
}

#[derive(FromRow, Serialize)]
pub struct Integration {
    pub id: Uuid,
    pub name: String,
    pub kind: String,
    pub created_at: DateTime<Utc>,
}

pub async fn bootstrap(db: &PgPool, token: &str) -> Result<()> {
    let mut tx = db.begin().await?;
    sqlx::query("INSERT INTO workspaces (id,name) VALUES ($1,'Relay') ON CONFLICT DO NOTHING")
        .bind(BOOTSTRAP_ID)
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO members (id,workspace_id,name,role,token_hash)
        VALUES ($1,$1,'Owner','owner',$2) ON CONFLICT (id) DO UPDATE SET token_hash=EXCLUDED.token_hash")
        .bind(BOOTSTRAP_ID).bind(security::digest(token)).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

pub fn checked_name(name: &str) -> Result<&str> {
    let name = name.trim();
    if name.is_empty() || name.len() > 180 {
        return Err(Error::bad("Name must be 1–180 bytes"));
    }
    Ok(name)
}

pub async fn get_workflow(db: &PgPool, workspace: Uuid, id: Uuid) -> Result<Version> {
    Ok(sqlx::query_as("SELECT w.id,w.name,w.current_version AS version,w.updated_at,v.graph,
        w.webhook_secret IS NOT NULL AS webhook_configured
        FROM workflows w JOIN workflow_versions v ON v.workflow_id=w.id AND v.version=w.current_version
        WHERE w.workspace_id=$1 AND w.id=$2")
        .bind(workspace).bind(id).fetch_one(db).await?)
}

pub async fn validate_integrations(
    tx: &mut Transaction<'_, Postgres>,
    workspace: Uuid,
    graph: &Graph,
) -> Result<()> {
    for node in &graph.nodes {
        if let Some((id, kind)) = node.kind.integration() {
            let id = Uuid::parse_str(id)
                .map_err(|_| Error::bad(format!("Select an integration for {}", node.label)))?;
            let found: Option<(Uuid,)> = sqlx::query_as(
                "SELECT id FROM integrations WHERE workspace_id=$1 AND id=$2 AND kind=$3 FOR KEY SHARE")
                .bind(workspace).bind(id).bind(kind).fetch_optional(&mut **tx).await?;
            if found.is_none() {
                return Err(Error::bad(format!(
                    "Integration unavailable for {}",
                    node.label
                )));
            }
        }
    }
    Ok(())
}

pub fn schedule_interval(graph: &Graph) -> Result<Option<i32>> {
    let root = graph.validate().map_err(Error::bad)?;
    Ok(match root.kind {
        Kind::Schedule { seconds } => Some(seconds as i32),
        _ => None,
    })
}

pub async fn enqueue(
    tx: &mut Transaction<'_, Postgres>,
    vault: &Vault,
    workspace: Uuid,
    workflow: Uuid,
    version: i32,
    source: &str,
    input: &Value,
) -> Result<Uuid> {
    let bytes = serde_json::to_vec(input).map_err(|_| Error::bad("Invalid JSON input"))?;
    if bytes.len() > MAX_INPUT {
        return Err(Error::bad("Run input exceeds 128 KiB"));
    }
    let id = Uuid::new_v4();
    let input = vault
        .seal("run", workspace, id, &bytes)
        .map_err(|_| Error::internal())?;
    // Блокировка делает проверку квоты и постановку атомарными для одного пространства.
    sqlx::query("SELECT id FROM workspaces WHERE id=$1 FOR NO KEY UPDATE")
        .bind(workspace)
        .execute(&mut **tx)
        .await?;
    let (waiting,): (i64,) =
        sqlx::query_as("SELECT count(*) FROM runs WHERE workspace_id=$1 AND status='queued'")
            .bind(workspace)
            .fetch_one(&mut **tx)
            .await?;
    if waiting >= 100 {
        return Err(Error::limited("Workspace queue is full"));
    }
    sqlx::query("INSERT INTO runs (id,workspace_id,workflow_id,version,source,input) VALUES ($1,$2,$3,$4,$5,$6)")
        .bind(id).bind(workspace).bind(workflow).bind(version).bind(source).bind(input)
        .execute(&mut **tx).await?;
    Ok(id)
}

pub const RUN_COLUMNS: &str =
    "SELECT r.id,r.workflow_id,v.name AS workflow_name,r.version,r.source,
    r.status,r.created_at,r.started_at,r.finished_at,r.error,r.cancel_requested
    FROM runs r JOIN workflow_versions v ON v.workflow_id=r.workflow_id AND v.version=r.version";
