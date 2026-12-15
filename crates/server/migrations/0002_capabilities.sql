-- Fähigkeiten, die ein Agent meldet (z. B. "sessions-v1"), damit der Server
-- veraltete Geräte erkennt und eine klare Meldung geben kann.
ALTER TABLE devices ADD COLUMN capabilities TEXT[] NOT NULL DEFAULT '{}';
