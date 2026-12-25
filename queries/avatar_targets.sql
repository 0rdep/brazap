-- Only fetch missing avatars, invalidated ones (expires_at=0) and expired "no
-- photo" entries. An expired photo refreshes when it is requested. A fresh
-- negative cache entry also suppresses a lookup. Leave the BLOBs in SQLite until
-- an image is requested.
WITH targets AS (
    SELECT jid,MAX(common_group) AS common_group
    FROM (
        SELECT jid,NULL AS common_group FROM brazap_contacts WHERE account=?1
        UNION ALL
        SELECT jid,NULL FROM brazap_chats WHERE account=?1
        UNION ALL
        SELECT sender,chat FROM brazap_messages
        WHERE account=?1 AND chat LIKE '%@g.us' AND sender!='self' GROUP BY sender
    )
    WHERE jid LIKE '%@s.whatsapp.net' OR jid LIKE '%@lid' OR jid LIKE '%@g.us'
    GROUP BY jid
)
SELECT jid,common_group FROM targets t
WHERE NOT EXISTS (
    SELECT 1 FROM brazap_assets a
    WHERE a.account=?1 AND a.key='avatar:' || t.jid
        AND (a.expires_at>?2 OR (a.data IS NOT NULL AND a.expires_at>0))
)
