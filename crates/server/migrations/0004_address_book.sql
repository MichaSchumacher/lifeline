-- Adressbuch / Favoriten pro Konto (Full-Client)
CREATE TABLE address_book (
    user_id       UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    device_id     INTEGER NOT NULL,           -- öffentliche 9-stellige ID
    label         TEXT NOT NULL DEFAULT '',
    note          TEXT NOT NULL DEFAULT '',
    favorite      BOOLEAN NOT NULL DEFAULT FALSE,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    last_used_at  TIMESTAMPTZ,
    PRIMARY KEY (user_id, device_id)
);
