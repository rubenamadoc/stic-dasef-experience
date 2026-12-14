-- Esquema inicial de la API de DASEF Experience.
--
-- El estado de cada aviso se guarda en JSONB con tipos estrictos en Rust
-- (`CaseState`). Las columnas `notice_type`, `phase` y `received_at` se
-- duplican para filtrar e indexar. Historial, conversación y partes van en
-- tablas propias porque solo crecen y se consultan por aviso.

CREATE TABLE workspace_settings (
    id SMALLINT PRIMARY KEY CHECK (id = 1),
    guard JSONB NOT NULL,
    clock_origin_at BIGINT NOT NULL,
    clock_origin_minute BIGINT NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE notices (
    id TEXT PRIMARY KEY,
    seq BIGSERIAL NOT NULL UNIQUE,
    notice_type TEXT NOT NULL
        CHECK (notice_type IN ('normal', 'urgent', 'guard', 'diy', 'direct')),
    phase TEXT NOT NULL,
    notice JSONB NOT NULL,
    state JSONB NOT NULL,
    received_at TIMESTAMPTZ NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX notices_phase_idx ON notices (phase);

CREATE TABLE notice_events (
    id BIGSERIAL PRIMARY KEY,
    notice_id TEXT NOT NULL REFERENCES notices (id) ON DELETE CASCADE,
    at TIMESTAMPTZ NOT NULL,
    text TEXT NOT NULL
);

CREATE INDEX notice_events_notice_idx ON notice_events (notice_id, id);

CREATE TABLE notice_messages (
    id BIGSERIAL PRIMARY KEY,
    notice_id TEXT NOT NULL REFERENCES notices (id) ON DELETE CASCADE,
    at TIMESTAMPTZ NOT NULL,
    sender TEXT NOT NULL CHECK (sender IN ('agent', 'client', 'worker', 'manager')),
    recipient TEXT,
    text TEXT NOT NULL,
    card JSONB
);

CREATE INDEX notice_messages_notice_idx ON notice_messages (notice_id, id);

CREATE TABLE work_reports (
    notice_id TEXT PRIMARY KEY REFERENCES notices (id) ON DELETE CASCADE,
    closed_by TEXT NOT NULL,
    report JSONB NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
