-- Two-character searches read the text index's own terms: runs of three
-- characters, so a match is the start of a run unless it ends the text. Texts
-- are stored with a space after the message, so only transcripts and button
-- labels end otherwise. Those are indexed by their last two characters, and the
-- rare text holding a NUL (which SQLite versions tokenize differently) by ''.
CREATE VIRTUAL TABLE IF NOT EXISTS brazap_message_terms USING fts5vocab(brazap_message_fts, instance);
CREATE INDEX IF NOT EXISTS brazap_message_search_ends
    ON brazap_message_search(CASE WHEN instr(text,char(0))>0 THEN '' ELSE substr(text,-2) END)
    WHERE substr(text,-1)!=' ' OR instr(text,char(0))>0;
INSERT OR IGNORE INTO brazap_schema(version) VALUES(36);
