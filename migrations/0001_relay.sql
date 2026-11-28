CREATE TABLE workspaces (
    id uuid PRIMARY KEY,
    name text NOT NULL
);

CREATE TABLE members (
    id uuid PRIMARY KEY,
    workspace_id uuid NOT NULL REFERENCES workspaces(id),
    name text NOT NULL,
    role text NOT NULL CHECK (role IN ('owner', 'editor', 'viewer')),
    token_hash bytea NOT NULL UNIQUE,
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE workflows (
    id uuid PRIMARY KEY,
    workspace_id uuid NOT NULL REFERENCES workspaces(id),
    name text NOT NULL,
    current_version integer NOT NULL DEFAULT 1,
    webhook_secret bytea,
    schedule_seconds integer,
    next_run_at timestamptz,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX workflows_workspace ON workflows (workspace_id, updated_at DESC);
CREATE INDEX workflows_due ON workflows (next_run_at) WHERE next_run_at IS NOT NULL;

CREATE TABLE workflow_versions (
    workflow_id uuid NOT NULL REFERENCES workflows(id),
    version integer NOT NULL,
    name text NOT NULL,
    graph jsonb NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (workflow_id, version)
);

CREATE TABLE integrations (
    id uuid PRIMARY KEY,
    workspace_id uuid NOT NULL REFERENCES workspaces(id),
    name text NOT NULL,
    kind text NOT NULL CHECK (kind IN ('telegram', 'discord', 'email')),
    secret bytea NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX integrations_workspace ON integrations (workspace_id, created_at DESC);

CREATE TABLE runs (
    id uuid PRIMARY KEY,
    workspace_id uuid NOT NULL REFERENCES workspaces(id),
    workflow_id uuid NOT NULL,
    version integer NOT NULL,
    source text NOT NULL CHECK (source IN ('manual', 'webhook', 'schedule')),
    input bytea,
    status text NOT NULL DEFAULT 'queued'
        CHECK (status IN ('queued', 'running', 'succeeded', 'failed', 'cancelled', 'interrupted')),
    created_at timestamptz NOT NULL DEFAULT now(),
    started_at timestamptz,
    finished_at timestamptz,
    deadline_at timestamptz,
    cancel_requested boolean NOT NULL DEFAULT false,
    error text,
    FOREIGN KEY (workflow_id, version) REFERENCES workflow_versions(workflow_id, version)
);
CREATE INDEX runs_workspace ON runs (workspace_id, created_at DESC);
CREATE INDEX runs_queue ON runs (created_at) WHERE status = 'queued';
CREATE INDEX runs_running ON runs (deadline_at) WHERE status = 'running';

CREATE TABLE node_events (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    run_id uuid NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
    event jsonb NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX node_events_run ON node_events (run_id, id);

CREATE TABLE webhook_deliveries (
    workflow_id uuid NOT NULL REFERENCES workflows(id),
    signature bytea NOT NULL,
    expires_at timestamptz NOT NULL,
    PRIMARY KEY (workflow_id, signature)
);
CREATE INDEX webhook_deliveries_expiry ON webhook_deliveries (expires_at);
