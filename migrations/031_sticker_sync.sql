CREATE TABLE IF NOT EXISTS brazap_sticker_pending_sync(
    account INTEGER NOT NULL,
    hash TEXT NOT NULL,
    generation INTEGER NOT NULL DEFAULT 1,
    PRIMARY KEY(account,hash),
    FOREIGN KEY(account,hash) REFERENCES brazap_stickers(account,hash) ON DELETE CASCADE
);
INSERT OR IGNORE INTO brazap_schema(version) VALUES(31);
