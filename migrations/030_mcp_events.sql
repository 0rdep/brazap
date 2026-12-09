CREATE TABLE IF NOT EXISTS brazap_mcp_events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    account INTEGER NOT NULL,
    chat TEXT NOT NULL,
    sender TEXT NOT NULL,
    message_id TEXT NOT NULL,
    timestamp INTEGER NOT NULL,
    received_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS brazap_mcp_events_chat ON brazap_mcp_events(account, chat, seq);
CREATE INDEX IF NOT EXISTS brazap_mcp_events_received ON brazap_mcp_events(received_at);
INSERT OR IGNORE INTO brazap_schema(version) VALUES(30);
