-- Channel pictures were looked up like contact photos, which channels never
-- answer, so each was cached as "no photo". Ask again once, from the channel's
-- metadata.
-- Runs on every open: checking the version first, as in 010, avoids a full scan.
UPDATE brazap_assets SET expires_at=0
WHERE rowid IN (
    SELECT a.rowid FROM (SELECT 1 WHERE NOT EXISTS(SELECT 1 FROM brazap_schema WHERE version=27))
    CROSS JOIN brazap_assets a WHERE a.data IS NULL
    AND (a.key LIKE 'avatar:%@newsletter' OR a.key LIKE 'profile:%@newsletter'));
INSERT OR IGNORE INTO brazap_schema(version) VALUES(27);
