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
//!
//! What the view is built from comes from two places only, so that a new input
//! cannot be left out of the stamp:
//!
//! - Brazap's own tables listed in [`COUNTED`]. The triggers that count their
//!   changes are generated from that list, and SQLite reports every column a
//!   load reads: a view that used anything else is returned but never kept.
//! - Values read by [`Stamp::read`], which hands them to the loader. They are
//!   compared as they are.
//!
//! Anything else unexpected (a missing or altered trigger, no counter, a changed
//! schema) also means loading again, and no view is kept past [`MAX_AGE`].
use crate::{
    identity::Identities,
    storage::{Archive, db_error},
};
use anyhow::Result;
use diesel::{
    connection::{DefaultLoadingMode, SimpleConnection},
    prelude::*,
    sql_types::{BigInt, Nullable, Text},
    sqlite::{AuthorizerContext, AuthorizerDecision},
};
use std::{
    hash::{BuildHasher, Hash, Hasher, RandomState},
    sync::{
        Arc, LazyLock, Mutex, Once, PoisonError,
        atomic::{AtomicBool, AtomicI64, Ordering},
    },
    time::{Duration, Instant},
};

/// Brazap's own tables the view reads, with every column it reads there. Add a
/// table or column here when the loader needs one; nothing else has to change.
const COUNTED: &[(&str, &[&str])] = &[
    (
        "brazap_identity_links",
        &["account", "lid", "phone_number", "updated_at"],
    ),
    // `changed_at` decides which of two aliases' locks wins.
    (
        "brazap_chat_locks",
        &["account", "jid", "locked", "changed_at"],
    ),
    (
        "brazap_saved_contacts",
        &["account", "jid", "name", "rowid"],
    ),
    ("brazap_contacts", &["account", "jid", "name"]),
    ("brazap_chats", &["account", "jid", "name"]),
];

/// SQL functions a load may use: their result depends on their arguments only.
const PURE: &[&str] = &["like", "trim"];

/// Bounds how long a view could outlive a change that went unnoticed after all.
const MAX_AGE: Duration = Duration::from_secs(5 * 60);

/// Name and definition of each trigger, as SQLite stores it. They count in the
/// writer's transaction, whichever connection, process or older version writes,
/// and only when a listed value really changes, so previews, unread counts and
/// repeated names leave the counter alone.
static TRIGGERS: LazyLock<Vec<(String, String)>> = LazyLock::new(|| {
    let mut triggers = Vec::new();
    for (table, columns) in COUNTED {
        let row = |side: &str| {
            let values: Vec<_> = columns.iter().map(|c| format!("{side}.{c}")).collect();
            values.join(",")
        };
        let changed = format!(" WHEN ({}) IS NOT ({})", row("OLD"), row("NEW"));
        for (event, when) in [("INSERT", ""), ("DELETE", ""), ("UPDATE", &changed)] {
            let name = format!("{table}_identity_{}", event.to_lowercase());
            let sql = format!(
                "CREATE TRIGGER {name} AFTER {event} ON {table}{when} BEGIN UPDATE brazap_identity_generation SET value=value+1; END"
            );
            triggers.push((name, sql));
        }
    }
    triggers
});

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

#[derive(QueryableByName)]
struct Trigger {
    #[diesel(sql_type=Text)]
    name: String,
    #[diesel(sql_type=Text)]
    sql: String,
}

fn triggers(conn: &mut SqliteConnection) -> QueryResult<Vec<Trigger>> {
    diesel::sql_query("SELECT name,sql FROM main.sqlite_schema WHERE type='trigger'").load(conn)
}

/// Whether every trigger exists exactly as this version defines it.
fn counting(found: &[Trigger]) -> bool {
    TRIGGERS
        .iter()
        .all(|(name, sql)| found.iter().any(|t| t.name == *name && t.sql == *sql))
}

/// Creates the triggers, and removes the counting ones of a version that listed
/// other tables or columns.
pub(crate) fn install(conn: &mut SqliteConnection) -> QueryResult<()> {
    let counted: Vec<_> = triggers(conn)?
        .into_iter()
        .filter(|t| t.sql.contains("UPDATE brazap_identity_generation"))
        .collect();
    if counted.len() == TRIGGERS.len() && counting(&counted) {
        return Ok(());
    }
    conn.immediate_transaction(|conn| {
        for Trigger { name, .. } in &counted {
            conn.batch_execute(&format!("DROP TRIGGER IF EXISTS {name}"))?;
        }
        for (name, sql) in TRIGGERS.iter() {
            conn.batch_execute(&format!("DROP TRIGGER IF EXISTS {name};{sql};"))?;
        }
        Ok(())
    })
}

/// Whether a load may do this and still be covered by the triggers.
fn covered(action: &AuthorizerContext<'_>) -> bool {
    let listed = |list: &[&str], value: Option<&str>| {
        value.is_some_and(|value| list.iter().any(|item| item.eq_ignore_ascii_case(value)))
    };
    match action {
        AuthorizerContext::Select(_) => true,
        AuthorizerContext::Function(call) => listed(PURE, call.function),
        AuthorizerContext::Read(read) => COUNTED
            .iter()
            .any(|(table, columns)| read.table == Some(*table) && listed(columns, read.column)),
        _ => false,
    }
}

/// Runs `read` and says whether it used only what the triggers cover.
fn watched<T>(
    conn: &mut SqliteConnection,
    read: impl FnOnce(&mut SqliteConnection) -> QueryResult<T>,
) -> QueryResult<(T, bool)> {
    let only_covered = Arc::new(AtomicBool::new(true));
    let seen = Arc::clone(&only_covered);
    conn.on_authorize(move |action| {
        if !covered(&action) {
            seen.store(false, Ordering::Relaxed);
        }
        AuthorizerDecision::Allow
    });
    let value = read(conn);
    conn.remove_authorizer();
    Ok((value?, only_covered.load(Ordering::Relaxed)))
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
    /// The tables in [`COUNTED`]. Without it no view is kept.
    generation: Option<Generation>,
    /// Which chats are locked, compared directly as well: a missed lock would
    /// show its chat, so that must not rest on the triggers alone.
    locks: Vec<Locked>,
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
#[derive(PartialEq, QueryableByName)]
struct Generation {
    #[diesel(sql_type=BigInt)]
    value: i64,
    /// Changes with any trigger or table, whoever alters it.
    #[diesel(sql_type=BigInt)]
    schema: i64,
}
#[derive(PartialEq, QueryableByName)]
struct Locked {
    #[diesel(sql_type=Text)]
    jid: String,
    #[diesel(sql_type=BigInt)]
    changed_at: i64,
}
/// A phone number's LID. Hashed whole, so what the loader gets is what the
/// stamp compares.
#[derive(Hash, QueryableByName)]
pub(crate) struct Mapping {
    #[diesel(sql_type=Text)]
    pub(crate) lid: String,
    #[diesel(sql_type=Text)]
    pub(crate) phone_number: String,
    #[diesel(sql_type=BigInt)]
    pub(crate) updated_at: i64,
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

/// Any failure to read the counter is a reason to load, never to fail.
fn generation(conn: &mut SqliteConnection) -> Option<Generation> {
    diesel::sql_query("SELECT g.value,s.schema_version AS schema FROM brazap_identity_generation g,pragma_schema_version s WHERE g.id=1")
        .get_result(conn)
        .ok()
}

fn locks(conn: &mut SqliteConnection, account: i64) -> QueryResult<Vec<Locked>> {
    diesel::sql_query(
        "SELECT jid,changed_at FROM brazap_chat_locks WHERE account=? AND locked!=0 ORDER BY jid",
    )
    .bind::<BigInt, _>(account)
    .load(conn)
}

fn own(conn: &mut SqliteConnection, account: i64) -> QueryResult<Option<Own>> {
    diesel::sql_query("SELECT pn,lid FROM device WHERE id=?")
        .bind::<BigInt, _>(account)
        .get_result(conn)
        .optional()
}

/// The broadcast lists there are.
fn lists(conn: &mut SqliteConnection, account: i64) -> QueryResult<Vec<List>> {
    diesel::sql_query("SELECT jid FROM brazap_chats WHERE account=? AND jid LIKE '%@broadcast' AND jid!='status@broadcast'")
        .bind::<BigInt, _>(account)
        .load(conn)
}

/// Earlier versions stored received broadcast-list messages under the list.
fn list_owner(conn: &mut SqliteConnection, account: i64, jid: &str) -> QueryResult<Option<String>> {
    diesel::sql_query("SELECT (SELECT m.sender FROM brazap_messages m WHERE m.account=? AND m.chat=? AND m.sender!='self' LIMIT 1) AS owner")
        .bind::<BigInt, _>(account)
        .bind::<Text, _>(jid)
        .get_result::<ListOwner>(conn)
        .map(|row| row.owner)
}

/// Digest of the library's mappings, giving each row to `keep`.
fn mappings(
    conn: &mut SqliteConnection,
    account: i64,
    hasher: &RandomState,
    mut keep: impl FnMut(Mapping),
) -> QueryResult<u64> {
    let mut hasher = hasher.build_hasher();
    let rows = diesel::sql_query(
        "SELECT lid,phone_number,updated_at FROM lid_pn_mapping WHERE device_id=?",
    )
    .bind::<BigInt, _>(account)
    .load_iter::<Mapping, DefaultLoadingMode>(conn)?;
    for row in rows {
        let row = row?;
        row.hash(&mut hasher);
        keep(row);
    }
    Ok(hasher.finish())
}

impl Stamp {
    /// The stamp, and the rows its digest of the mappings stands for.
    fn read(
        conn: &mut SqliteConnection,
        account: i64,
        lists: Vec<List>,
        hasher: &RandomState,
    ) -> QueryResult<(Self, Vec<Mapping>)> {
        let mut rows = Vec::new();
        let stamp = Self {
            generation: generation(conn),
            locks: locks(conn, account)?,
            own: own(conn, account)?,
            lists: lists
                .into_iter()
                .map(|List { jid }| {
                    let owner = list_owner(conn, account, &jid)?;
                    Ok((jid, owner))
                })
                .collect::<QueryResult<_>>()?,
            mappings: mappings(conn, account, hasher, |row| rows.push(row))?,
        };
        Ok((stamp, rows))
    }

    /// Whether `Self::read` would return this same stamp, cheapest input first.
    fn holds(
        &self,
        conn: &mut SqliteConnection,
        account: i64,
        hasher: &RandomState,
    ) -> QueryResult<bool> {
        if self.generation.is_none()
            || self.generation != generation(conn)
            || self.own != own(conn, account)?
            || self.locks != locks(conn, account)?
        {
            return Ok(false);
        }
        for (jid, owner) in &self.lists {
            if *owner != list_owner(conn, account, jid)? {
                return Ok(false);
            }
        }
        Ok(self.mappings == mappings(conn, account, hasher, drop)?)
    }
}

#[derive(Clone)]
struct Loaded {
    stamp: Arc<Stamp>,
    identities: Arc<Identities>,
    since: Instant,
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
        let Some((stamp, identities, unmoved)) = self
            .loaded()
            .as_ref()
            .filter(|loaded| loaded.since.elapsed() < MAX_AGE)
            .map(|loaded| {
                (
                    Arc::clone(&loaded.stamp),
                    Arc::clone(&loaded.identities),
                    loaded.positions.contains(&position),
                )
            })
        else {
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

    /// Loads the view, and keeps it only if its stamp covers all it was built from.
    fn load(&self, conn: &mut SqliteConnection, account: i64) -> QueryResult<Arc<Identities>> {
        let position = position(conn)?;
        let (lists, lists_covered) = watched(conn, |conn| lists(conn, account))?;
        let (stamp, mappings) = Stamp::read(conn, account, lists, &self.hasher)?;
        let (identities, covered) = watched(conn, |conn| {
            Identities::load(conn, account, &stamp, mappings)
        })?;
        let covered = lists_covered && covered;
        let counted = stamp.generation.is_some() && counting(&triggers(conn)?);
        if !(covered && counted) {
            static WARNED: Once = Once::new();
            WARNED.call_once(|| {
                log::error!("Contact identities are loaded on every use: reads covered {covered}, changes counted {counted}");
            });
        }
        let identities = Arc::new(identities);
        *self.loaded() = (covered && counted).then(|| Loaded {
            stamp: Arc::new(stamp),
            identities: Arc::clone(&identities),
            since: Instant::now(),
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
