-- One counter for everything Brazap's own tables contribute to the shared
-- identity view (`identity_cache.rs`): links, locks, names and which chats
-- exist. The triggers that raise it are created there, from the same list the
-- loader is held to. The library's `lid_pn_mapping` and `device` tables get no
-- trigger; they are compared directly.
CREATE TABLE IF NOT EXISTS brazap_identity_generation(
    id INTEGER PRIMARY KEY CHECK(id=1), value INTEGER NOT NULL
);
INSERT OR IGNORE INTO brazap_identity_generation(id,value) VALUES(1,1);
INSERT OR IGNORE INTO brazap_schema(version) VALUES(35);
