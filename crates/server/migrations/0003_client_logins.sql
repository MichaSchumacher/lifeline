-- Konto-Anmeldung im Full-Client: welches Konto ist auf welchem Gerät angemeldet
CREATE TABLE client_logins (
    device_uuid  UUID PRIMARY KEY REFERENCES devices(id) ON DELETE CASCADE,
    user_id      UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at   TIMESTAMPTZ NOT NULL
);
CREATE INDEX client_logins_user_idx ON client_logins(user_id);
