CREATE TABLE IF NOT EXISTS brazap_hidden_stickers(
    account INTEGER NOT NULL,
    hash TEXT NOT NULL,
    removed_at INTEGER NOT NULL,
    PRIMARY KEY(account,hash),
    FOREIGN KEY(account,hash) REFERENCES brazap_stickers(account,hash) ON DELETE CASCADE
);
INSERT OR IGNORE INTO brazap_schema(version) VALUES(32);
