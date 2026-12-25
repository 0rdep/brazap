-- Earlier versions cached a "not authorized" photo lookup (common right after a
-- new pairing, before WhatsApp's privacy tokens return) as "no photo" for a day.
-- Ask once more for every cached empty avatar; stored photos are untouched.
-- Runs on every open: checking the version first, as in 010, avoids a full scan.
UPDATE brazap_assets SET expires_at=0
WHERE rowid IN (
    SELECT a.rowid FROM (SELECT 1 WHERE NOT EXISTS(SELECT 1 FROM brazap_schema WHERE version=24))
    CROSS JOIN brazap_assets a WHERE a.data IS NULL
    AND (a.key LIKE 'avatar:%' OR a.key LIKE 'profile:%'));
INSERT OR IGNORE INTO brazap_schema(version) VALUES(24);
