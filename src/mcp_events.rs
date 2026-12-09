//! The durable queue for incoming-message events. The archive inserts into it
//! in the same transaction as the message, using the archive's alias-aware
//! duplicate detection.

use anyhow::Result;
use diesel::{
    prelude::*,
    sql_types::{BigInt, Text},
};

use crate::{
    model::{Message, now},
    storage::{Archive, db_error},
};

pub(crate) const RETENTION_SECS: i64 = 24 * 60 * 60;
pub(crate) const MESSAGE_RECEIVED: &str = "message.received";
pub(crate) const EXTENSION: &str = "io.modelcontextprotocol/events";

pub(crate) fn record(
    conn: &mut SqliteConnection,
    account: i64,
    message: &Message,
) -> QueryResult<()> {
    diesel::sql_query(
        "INSERT INTO brazap_mcp_events(account,chat,sender,message_id,timestamp,received_at)
         VALUES(?,?,?,?,?,?)",
    )
    .bind::<BigInt, _>(account)
    .bind::<Text, _>(&message.chat)
    .bind::<Text, _>(&message.sender)
    .bind::<Text, _>(&message.id)
    .bind::<BigInt, _>(message.timestamp)
    .bind::<BigInt, _>(now())
    .execute(conn)?;
    Ok(())
}

pub(crate) fn prune(conn: &mut SqliteConnection) -> QueryResult<()> {
    diesel::sql_query("DELETE FROM brazap_mcp_events WHERE received_at < ?")
        .bind::<BigInt, _>(now() - RETENTION_SECS)
        .execute(conn)?;
    Ok(())
}

#[derive(QueryableByName)]
pub(crate) struct Window {
    #[diesel(sql_type = BigInt)]
    pub head: i64,
    #[diesel(sql_type = BigInt)]
    pub floor: i64,
}

#[derive(QueryableByName)]
pub(crate) struct Occurrence {
    #[diesel(sql_type = BigInt)]
    pub seq: i64,
    #[diesel(sql_type = Text)]
    pub chat: String,
    #[diesel(sql_type = Text)]
    pub sender: String,
    #[diesel(sql_type = Text)]
    pub message_id: String,
    #[diesel(sql_type = BigInt)]
    pub timestamp: i64,
}

impl Archive {
    pub(crate) async fn event_window(&self, since: i64) -> Result<Window> {
        Ok(self
            .sql()
            .read(move |conn| {
                // sqlite_sequence retains the head even if the journal is empty
                // after deleting expired rows.
                diesel::sql_query(
                    "SELECT head, MAX(
                    COALESCE((SELECT MIN(seq)-1 FROM brazap_mcp_events), head),
                    COALESCE((SELECT MAX(seq) FROM brazap_mcp_events WHERE received_at < ?), 0)
                 ) AS floor
                 FROM (SELECT COALESCE(
                    (SELECT seq FROM sqlite_sequence WHERE name='brazap_mcp_events'), 0
                 ) AS head)",
                )
                .bind::<BigInt, _>(since)
                .get_result(conn)
                .map_err(db_error)
            })
            .await?)
    }

    pub(crate) async fn incoming_events(
        &self,
        aliases: String,
        after: i64,
        through: i64,
    ) -> Result<Vec<Occurrence>> {
        let account = self.account as i64;
        Ok(self
            .sql()
            .read(move |conn| {
                diesel::sql_query(
                    "SELECT seq,chat,sender,message_id,timestamp FROM brazap_mcp_events
                 WHERE account=? AND chat IN (SELECT value FROM json_each(?))
                   AND seq>? AND seq<=? ORDER BY seq LIMIT 32",
                )
                .bind::<BigInt, _>(account)
                .bind::<Text, _>(aliases)
                .bind::<BigInt, _>(after)
                .bind::<BigInt, _>(through)
                .load(conn)
                .map_err(db_error)
            })
            .await?)
    }
}
