-- Only pending operations carry content. Completed ids acknowledge a repeated
-- request whose original response was lost with the client connection.
CREATE TABLE IF NOT EXISTS brazap_delivery (
    seq INTEGER PRIMARY KEY,
    scope TEXT NOT NULL,
    op TEXT NOT NULL,
    chat TEXT NOT NULL,
    body TEXT,
    state TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    due INTEGER NOT NULL DEFAULT 0,
    UNIQUE(scope, op)
);
CREATE INDEX IF NOT EXISTS brazap_delivery_due ON brazap_delivery(scope, state, due);
