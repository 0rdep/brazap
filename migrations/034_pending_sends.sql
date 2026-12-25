-- Startup marks interrupted sends as failed. Without this index it reads every
-- message of the account; the index holds only messages still being sent.
CREATE INDEX IF NOT EXISTS brazap_messages_sending
    ON brazap_messages(account) WHERE status='sending';
