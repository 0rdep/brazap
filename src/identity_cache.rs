//! Shares one loaded [`Identities`] for as long as the database still says the
//! same thing. Every use asks the database, inside its own read snapshot; a
//! cached view is never assumed current, because a stale one could show a chat
//! that was locked meanwhile, and because whatsapp-rust, another connection or
//! another process may write between two reads.
//!
//! 1. `PRAGMA data_version` (commits by others) and `total_changes()` (this
//!    connection's own writes) say whether anything was written at all since
//!    this connection last checked. Usually nothing was, and that is the answer.
//! 2. Otherwise the [`Stamp`] of everything the view is built from is compared,
//!    and only a different one reloads the view.
use crate::{
    identity::Identities,
    storage::{Archive, db_error},
};
use anyhow::Result;
use diesel::{
    connection::DefaultLoadingMode,
    prelude::*,
    sql_types::{BigInt, Nullable, Text},
};
use std::{
    hash::{BuildHasher, Hash, Hasher, RandomState},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicI64, Ordering},
    },
};

#[diesel::declare_sql_function]
extern "SQL" {
    fn brazap_connection() -> BigInt;
}

/// Names a pooled connection for its lifetime. `data_version` compares only
/// with values from the same connection, and the pool replaces idle ones.
pub(crate) fn name_connection(conn: &mut SqliteConnection) -> QueryResult<()> {
    static NEXT: AtomicI64 = AtomicI64::new(0);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    brazap_connection_utils::register_nondeterministic_impl(conn, move || id)
}

/// One connection's position in the database's history.
#[derive(Clone, Copy, PartialEq, QueryableByName)]
struct Position {
    #[diesel(sql_type=BigInt)]
    connection: i64,
    #[diesel(sql_type=BigInt)]
    data_version: i64,
    #[diesel(sql_type=BigInt)]
    changes: i64,
}

/// Compares equal only if every input of the view is unchanged.
#[derive(PartialEq)]
pub(crate) struct Stamp {
    /// Brazap's own tables, counted by the triggers of migration 35.
    generation: i64,
    /// This account's addresses.
    pub(crate) own: Option<Own>,
    /// The person each broadcast list is shown under, from its messages. Which
    /// lists exist is covered by `generation`.
    pub(crate) lists: Vec<(String, Option<String>)>,
    /// Digest of `lid_pn_mapping`. The library's upsert may repeat or lower
    /// `updated_at` (`Client::persist_and_migrate_lid_pn` stores `created_at`,
    /// which is 0 for stale sources), so no count or maximum can stand in for
    /// the contents.
    mappings: u64,
}

#[derive(PartialEq, QueryableByName)]
pub(crate) struct Own {
    #[diesel(sql_type=Text)]
    pub(crate) pn: String,
    #[diesel(sql_type=Text)]
    pub(crate) lid: String,
}
#[derive(QueryableByName)]
struct Generation {
    #[diesel(sql_type=BigInt)]
    value: i64,
}
#[derive(Hash, QueryableByName)]
struct Mapping {
    #[diesel(sql_type=Text)]
    lid: String,
    #[diesel(sql_type=Text)]
    phone_number: String,
    #[diesel(sql_type=BigInt)]
    updated_at: i64,
}
#[derive(QueryableByName)]
struct List {
    #[diesel(sql_type=Text)]
    jid: String,
}
#[derive(QueryableByName)]
struct ListOwner {
    #[diesel(sql_type=Nullable<Text>)]
    owner: Option<String>,
}

fn generation(conn: &mut SqliteConnection) -> QueryResult<i64> {
    diesel::sql_query("SELECT value FROM brazap_identity_generation WHERE id=1")
        .get_result::<Generation>(conn)
        .map(|row| row.value)
}

fn own(conn: &mut SqliteConnection, account: i64) -> QueryResult<Option<Own>> {
    diesel::sql_query("SELECT pn,lid FROM device WHERE id=?")
        .bind::<BigInt, _>(account)
        .get_result(conn)
        .optional()
}

/// Earlier versions stored received broadcast-list messages under the list.
fn list_owner(conn: &mut SqliteConnection, account: i64, jid: &str) -> QueryResult<Option<String>> {
    diesel::sql_query("SELECT (SELECT m.sender FROM brazap_messages m WHERE m.account=? AND m.chat=? AND m.sender!='self' LIMIT 1) AS owner")
        .bind::<BigInt, _>(account)
        .bind::<Text, _>(jid)
        .get_result::<ListOwner>(conn)
        .map(|row| row.owner)
}

fn mappings(conn: &mut SqliteConnection, account: i64, hasher: &RandomState) -> QueryResult<u64> {
    let mut hasher = hasher.build_hasher();
    let rows = diesel::sql_query(
        "SELECT lid,phone_number,updated_at FROM lid_pn_mapping WHERE device_id=?",
    )
    .bind::<BigInt, _>(account)
    .load_iter::<Mapping, DefaultLoadingMode>(conn)?;
    for row in rows {
        row?.hash(&mut hasher);
    }
    Ok(hasher.finish())
}

impl Stamp {
    fn read(conn: &mut SqliteConnection, account: i64, hasher: &RandomState) -> QueryResult<Self> {
        let lists = diesel::sql_query("SELECT jid FROM brazap_chats WHERE account=? AND jid LIKE '%@broadcast' AND jid!='status@broadcast'")
            .bind::<BigInt, _>(account)
            .load::<List>(conn)?;
        Ok(Self {
            generation: generation(conn)?,
            own: own(conn, account)?,
            lists: lists
                .into_iter()
                .map(|list| Ok((list.jid.clone(), list_owner(conn, account, &list.jid)?)))
                .collect::<QueryResult<_>>()?,
            mappings: mappings(conn, account, hasher)?,
        })
    }

    /// Whether `Self::read` would return this same stamp, cheapest input first.
    fn holds(
        &self,
        conn: &mut SqliteConnection,
        account: i64,
        hasher: &RandomState,
    ) -> QueryResult<bool> {
        if self.generation != generation(conn)? || self.own != own(conn, account)? {
            return Ok(false);
        }
        for (jid, owner) in &self.lists {
            if *owner != list_owner(conn, account, jid)? {
                return Ok(false);
            }
        }
        Ok(self.mappings == mappings(conn, account, hasher)?)
    }
}

#[derive(Clone)]
struct Loaded {
    stamp: Arc<Stamp>,
    identities: Arc<Identities>,
    /// Where connections stood when they last found `stamp` to hold.
    positions: Vec<Position>,
}

#[derive(Default)]
pub(crate) struct IdentityCache {
    loaded: Mutex<Option<Loaded>>,
    /// Concurrent misses wait for one load instead of each building a copy.
    loading: Arc<tokio::sync::Mutex<()>>,
    /// Keyed per process, so stored addresses cannot be chosen to collide.
    hasher: RandomState,
}

impl IdentityCache {
    fn loaded(&self) -> std::sync::MutexGuard<'_, Option<Loaded>> {
        // The value is replaced or appended to whole, so a panic leaves it valid.
        self.loaded.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The shared view, if it is what `conn`'s current snapshot would load.
    fn current(
        &self,
        conn: &mut SqliteConnection,
        account: i64,
    ) -> QueryResult<Option<Arc<Identities>>> {
        let position = position(conn)?;
        let Some((stamp, identities, unmoved)) = self.loaded().as_ref().map(|loaded| {
            (
                Arc::clone(&loaded.stamp),
                Arc::clone(&loaded.identities),
                loaded.positions.contains(&position),
            )
        }) else {
            return Ok(None);
        };
        if unmoved {
            return Ok(Some(identities));
        }
        if !stamp.holds(conn, account, &self.hasher)? {
            return Ok(None);
        }
        if let Some(loaded) = self.loaded().as_mut()
            && Arc::ptr_eq(&loaded.stamp, &stamp)
        {
            // Retired connections never return; keep only the newest few.
            loaded
                .positions
                .retain(|known| known.connection != position.connection);
            if loaded.positions.len() >= 16 {
                loaded.positions.remove(0);
            }
            loaded.positions.push(position);
        }
        Ok(Some(identities))
    }

    fn load(&self, conn: &mut SqliteConnection, account: i64) -> QueryResult<Arc<Identities>> {
        let position = position(conn)?;
        let stamp = Stamp::read(conn, account, &self.hasher)?;
        let identities = Arc::new(Identities::load(conn, account, &stamp)?);
        *self.loaded() = Some(Loaded {
            stamp: Arc::new(stamp),
            identities: Arc::clone(&identities),
            positions: vec![position],
        });
        Ok(identities)
    }
}

fn position(conn: &mut SqliteConnection) -> QueryResult<Position> {
    diesel::sql_query("SELECT brazap_connection() AS connection,data_version,total_changes() AS changes FROM pragma_data_version")
        .get_result(conn)
}

impl Archive {
    pub(crate) async fn shared_identities(&self) -> Result<Arc<Identities>> {
        let account = self.account as i64;
        let cache = Arc::clone(&self.identity_cache);
        let current = self
            .sql()
            .read(move |conn| cache.current(conn, account).map_err(db_error))
            .await?;
        if let Some(identities) = current {
            return Ok(identities);
        }
        let loading = Arc::clone(&self.identity_cache.loading).lock_owned().await;
        let cache = Arc::clone(&self.identity_cache);
        Ok(self
            .sql()
            .read(move |conn| {
                let _loading = loading;
                // Another caller may have loaded it while this one waited. This
                // snapshot is newer than the call, so the answer is as fresh as
                // a load of its own.
                match cache.current(conn, account).map_err(db_error)? {
                    Some(identities) => Ok(identities),
                    None => cache.load(conn, account).map_err(db_error),
                }
            })
            .await?)
    }
}
