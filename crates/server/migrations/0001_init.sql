-- Lifeline Grundschema

CREATE TABLE users (
    id            UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    username      TEXT NOT NULL UNIQUE,
    display_name  TEXT NOT NULL DEFAULT '',
    password_hash TEXT NOT NULL,
    role          TEXT NOT NULL CHECK (role IN ('admin', 'technician', 'viewer')),
    totp_secret   TEXT,
    totp_pending  TEXT,
    disabled      BOOLEAN NOT NULL DEFAULT FALSE,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE sessions (
    token_hash  TEXT PRIMARY KEY,
    user_id     UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at  TIMESTAMPTZ NOT NULL
);
CREATE INDEX sessions_user_idx ON sessions(user_id);

-- Benutzergruppen (z. B. "Technikteam", "Externe")
CREATE TABLE user_groups (
    id          UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    name        TEXT NOT NULL UNIQUE,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE user_group_members (
    user_id   UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    group_id  UUID NOT NULL REFERENCES user_groups(id) ON DELETE CASCADE,
    PRIMARY KEY (user_id, group_id)
);

-- Gerätegruppen (z. B. "Johanneskirche", "Büro")
CREATE TABLE device_groups (
    id           UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    name         TEXT NOT NULL UNIQUE,
    description  TEXT NOT NULL DEFAULT '',
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- Welche Benutzergruppe darf was auf welcher Gerätegruppe
CREATE TABLE group_permissions (
    user_group_id    UUID NOT NULL REFERENCES user_groups(id) ON DELETE CASCADE,
    device_group_id  UUID NOT NULL REFERENCES device_groups(id) ON DELETE CASCADE,
    can_view         BOOLEAN NOT NULL DEFAULT TRUE,
    can_control      BOOLEAN NOT NULL DEFAULT FALSE,
    can_terminal     BOOLEAN NOT NULL DEFAULT FALSE,
    can_files        BOOLEAN NOT NULL DEFAULT FALSE,
    PRIMARY KEY (user_group_id, device_group_id)
);

CREATE TABLE enrollment_tokens (
    id               UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    token_hash       TEXT NOT NULL UNIQUE,
    label            TEXT NOT NULL DEFAULT '',
    device_group_id  UUID REFERENCES device_groups(id) ON DELETE CASCADE,
    client_kind      TEXT NOT NULL CHECK (client_kind IN ('host', 'full')),
    expires_at       TIMESTAMPTZ,
    max_uses         INTEGER,
    uses             INTEGER NOT NULL DEFAULT 0,
    created_by       UUID REFERENCES users(id) ON DELETE SET NULL,
    created_at       TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE devices (
    id               UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    device_id        INTEGER NOT NULL UNIQUE CHECK (device_id BETWEEN 100000000 AND 999999999),
    public_key       BYTEA NOT NULL UNIQUE,
    client_kind      TEXT NOT NULL CHECK (client_kind IN ('host', 'full')),
    build_kind       TEXT,
    device_group_id  UUID REFERENCES device_groups(id) ON DELETE SET NULL,
    name             TEXT,
    hostname         TEXT NOT NULL DEFAULT '',
    os               TEXT NOT NULL DEFAULT '',
    os_version       TEXT NOT NULL DEFAULT '',
    kernel_version   TEXT NOT NULL DEFAULT '',
    arch             TEXT NOT NULL DEFAULT '',
    agent_version    TEXT NOT NULL DEFAULT '',
    lan_enabled      BOOLEAN NOT NULL DEFAULT FALSE,
    lan_port         INTEGER,
    lan_addresses    TEXT[] NOT NULL DEFAULT '{}',
    last_ip          TEXT,
    last_seen        TIMESTAMPTZ,
    online           BOOLEAN NOT NULL DEFAULT FALSE,
    created_at       TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX devices_group_idx ON devices(device_group_id);

CREATE TABLE audit_log (
    id         BIGSERIAL PRIMARY KEY,
    at         TIMESTAMPTZ NOT NULL DEFAULT now(),
    user_id    UUID REFERENCES users(id) ON DELETE SET NULL,
    device_id  UUID REFERENCES devices(id) ON DELETE SET NULL,
    action     TEXT NOT NULL,
    detail     JSONB NOT NULL DEFAULT '{}'
);
CREATE INDEX audit_log_at_idx ON audit_log(at DESC);
