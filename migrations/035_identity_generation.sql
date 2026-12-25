-- One counter for everything Brazap's own tables contribute to the shared
-- identity view (`identity_cache.rs`): links, locks, names and which chats
-- exist. Triggers bump it in the writer's transaction, whichever connection,
-- process or older version writes, and only when such a value really changes,
-- so previews, unread counts and repeated names leave it alone. The library's
-- `lid_pn_mapping` and `device` tables get no trigger; they are compared directly.
CREATE TABLE IF NOT EXISTS brazap_identity_generation(
    id INTEGER PRIMARY KEY CHECK(id=1), value INTEGER NOT NULL
);
INSERT OR IGNORE INTO brazap_identity_generation(id,value) VALUES(1,1);

CREATE TRIGGER IF NOT EXISTS brazap_identity_link_insert AFTER INSERT ON brazap_identity_links BEGIN
    UPDATE brazap_identity_generation SET value=value+1;
END;
CREATE TRIGGER IF NOT EXISTS brazap_identity_link_delete AFTER DELETE ON brazap_identity_links BEGIN
    UPDATE brazap_identity_generation SET value=value+1;
END;
CREATE TRIGGER IF NOT EXISTS brazap_identity_link_update AFTER UPDATE ON brazap_identity_links
WHEN (OLD.account,OLD.lid,OLD.phone_number,OLD.updated_at) IS NOT (NEW.account,NEW.lid,NEW.phone_number,NEW.updated_at) BEGIN
    UPDATE brazap_identity_generation SET value=value+1;
END;

CREATE TRIGGER IF NOT EXISTS brazap_identity_lock_insert AFTER INSERT ON brazap_chat_locks BEGIN
    UPDATE brazap_identity_generation SET value=value+1;
END;
CREATE TRIGGER IF NOT EXISTS brazap_identity_lock_delete AFTER DELETE ON brazap_chat_locks BEGIN
    UPDATE brazap_identity_generation SET value=value+1;
END;
-- `changed_at` decides which of two aliases' locks wins.
CREATE TRIGGER IF NOT EXISTS brazap_identity_lock_update AFTER UPDATE ON brazap_chat_locks
WHEN (OLD.account,OLD.jid,OLD.locked,OLD.changed_at) IS NOT (NEW.account,NEW.jid,NEW.locked,NEW.changed_at) BEGIN
    UPDATE brazap_identity_generation SET value=value+1;
END;

CREATE TRIGGER IF NOT EXISTS brazap_identity_saved_insert AFTER INSERT ON brazap_saved_contacts BEGIN
    UPDATE brazap_identity_generation SET value=value+1;
END;
CREATE TRIGGER IF NOT EXISTS brazap_identity_saved_delete AFTER DELETE ON brazap_saved_contacts BEGIN
    UPDATE brazap_identity_generation SET value=value+1;
END;
CREATE TRIGGER IF NOT EXISTS brazap_identity_saved_update AFTER UPDATE OF account,jid,name ON brazap_saved_contacts
WHEN (OLD.account,OLD.jid,OLD.name) IS NOT (NEW.account,NEW.jid,NEW.name) BEGIN
    UPDATE brazap_identity_generation SET value=value+1;
END;

CREATE TRIGGER IF NOT EXISTS brazap_identity_contact_insert AFTER INSERT ON brazap_contacts BEGIN
    UPDATE brazap_identity_generation SET value=value+1;
END;
CREATE TRIGGER IF NOT EXISTS brazap_identity_contact_delete AFTER DELETE ON brazap_contacts BEGIN
    UPDATE brazap_identity_generation SET value=value+1;
END;
CREATE TRIGGER IF NOT EXISTS brazap_identity_contact_update AFTER UPDATE OF account,jid,name ON brazap_contacts
WHEN (OLD.account,OLD.jid,OLD.name) IS NOT (NEW.account,NEW.jid,NEW.name) BEGIN
    UPDATE brazap_identity_generation SET value=value+1;
END;

CREATE TRIGGER IF NOT EXISTS brazap_identity_chat_insert AFTER INSERT ON brazap_chats BEGIN
    UPDATE brazap_identity_generation SET value=value+1;
END;
CREATE TRIGGER IF NOT EXISTS brazap_identity_chat_delete AFTER DELETE ON brazap_chats BEGIN
    UPDATE brazap_identity_generation SET value=value+1;
END;
CREATE TRIGGER IF NOT EXISTS brazap_identity_chat_update AFTER UPDATE OF account,jid,name ON brazap_chats
WHEN (OLD.account,OLD.jid,OLD.name) IS NOT (NEW.account,NEW.jid,NEW.name) BEGIN
    UPDATE brazap_identity_generation SET value=value+1;
END;
INSERT OR IGNORE INTO brazap_schema(version) VALUES(35);
