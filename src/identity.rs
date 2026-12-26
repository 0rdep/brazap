//! A phone JID and its current WhatsApp LID address the same conversation.
//! Keep original archive keys intact; combine aliases only in application views.
use crate::{
    identity_cache::Mapping,
    model::{Chat, Message},
    storage::{Archive, db_error, display_identity, meaningful_name},
};
use anyhow::Result;
use diesel::{
    prelude::*,
    sql_types::{BigInt, Text},
};
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    sync::Arc,
};
use whatsapp_rust::prelude::wa;

#[derive(Default)]
pub(crate) struct Identities {
    canonical: HashMap<String, String>,
    peers: HashMap<String, Vec<String>>,
    saved_names: HashMap<String, String>,
    known_names: HashMap<String, String>,
    chat_locks: HashMap<String, bool>,
    /// Conversations joined only by a history chunk's word, and which of their
    /// addresses are locked themselves. See `skips_archive`.
    unconfirmed: HashSet<String>,
    locked_addresses: HashSet<String>,
    own: HashSet<String>,
}
#[derive(QueryableByName)]
struct Lock {
    #[diesel(sql_type=Text)]
    jid: String,
    #[diesel(sql_type=BigInt)]
    locked: i64,
}
#[derive(QueryableByName)]
struct SavedContact {
    #[diesel(sql_type=Text)]
    jid: String,
    #[diesel(sql_type=Text)]
    name: String,
}
#[derive(QueryableByName)]
struct SourceChat {
    #[diesel(sql_type=Text)]
    jid: String,
}
#[derive(QueryableByName)]
pub(crate) struct ChatSettings {
    #[diesel(sql_type=Text)]
    jid: String,
    #[diesel(sql_type=BigInt)]
    pinned: i64,
    #[diesel(sql_type=BigInt)]
    archived: i64,
    #[diesel(sql_type=BigInt)]
    muted: i64,
    #[diesel(sql_type=BigInt)]
    mute_until_ms: i64,
    #[diesel(sql_type=BigInt)]
    pin_changed_at: i64,
    #[diesel(sql_type=BigInt)]
    archive_changed_at: i64,
    #[diesel(sql_type=BigInt)]
    mute_changed_at: i64,
}
#[derive(QueryableByName)]
pub(crate) struct MessageSource {
    #[diesel(sql_type=Text)]
    pub chat: String,
    #[diesel(sql_type=Text)]
    pub sender: String,
}

fn normalize(jid: &str) -> Cow<'_, str> {
    // Most addresses are a bare number at one of these, which parsing keeps.
    let plain = jid.split_once('@').is_some_and(|(user, server)| {
        !user.is_empty()
            && user.bytes().all(|b| b.is_ascii_digit())
            && matches!(server, "lid" | "s.whatsapp.net" | "g.us")
    });
    if plain || jid == "self" {
        return jid.into();
    }
    jid.parse::<whatsapp_rust::Jid>()
        .map(|j| j.to_non_ad().to_string().into())
        .unwrap_or_else(|_| jid.into())
}
fn address(value: &str, server: &str) -> Option<String> {
    let jid = if value.contains('@') {
        normalize(value).into_owned()
    } else {
        format!("{value}@{server}")
    };
    let (user, host) = jid.split_once('@')?;
    (!user.is_empty() && host == server && user.bytes().all(|b| b.is_ascii_digit())).then_some(jid)
}

/// `updated_at` of a pair only a history chunk mentioned. The library's are 0 or later.
const UNCONFIRMED: i64 = -1;

/// The phone/LID pairs (as bare numbers) a history chunk teaches, one per address.
/// The library processes them after the hook, with a background write. Its
/// explicit table outranks what each conversation says about itself.
pub(crate) fn history_links(history: &wa::HistorySync) -> Vec<(String, String)> {
    let pair = |phone: &str, lid: &str| {
        let phone: whatsapp_rust::Jid = phone.parse().ok()?;
        let lid: whatsapp_rust::Jid = lid.parse().ok()?;
        (phone.server.is_pn_family()
            && lid.server.is_lid_family()
            && !phone.user_base().is_empty()
            && !lid.user_base().is_empty())
        .then(|| (lid.user_base().to_owned(), phone.user_base().to_owned()))
    };
    let table = history
        .phone_number_to_lid_mappings
        .iter()
        .filter_map(|link| pair(link.pn_jid.as_deref()?, link.lid_jid.as_deref()?));
    // A conversation is addressed by one of the two itself.
    let chats = history.conversations.iter().filter_map(|chat| {
        pair(
            chat.pn_jid.as_deref().unwrap_or(&chat.id),
            chat.lid_jid.as_deref().unwrap_or(&chat.id),
        )
    });
    let mut phones = HashSet::new();
    let mut lids = HashSet::new();
    table
        .chain(chats)
        // Reject a conflict without reserving its other address.
        .filter(|(lid, phone)| {
            if lids.contains(lid) || phones.contains(phone) {
                return false;
            }
            lids.insert(lid.clone());
            phones.insert(phone.clone());
            true
        })
        .collect()
}

/// Adds a pair for a LID the library has not learned. Dated `UNCONFIRMED`, so it
/// never outranks what the library knows or will learn about either address.
pub(crate) fn store_history_link(
    conn: &mut SqliteConnection,
    account: i64,
    lid: &str,
    phone: &str,
) -> QueryResult<usize> {
    diesel::sql_query(
        "INSERT OR IGNORE INTO brazap_identity_links(account,lid,phone_number,updated_at)
        SELECT ?,?,?,? WHERE NOT EXISTS (SELECT 1 FROM lid_pn_mapping WHERE device_id=? AND lid=?)",
    )
    .bind::<BigInt, _>(account)
    .bind::<Text, _>(lid)
    .bind::<Text, _>(phone)
    .bind::<BigInt, _>(UNCONFIRMED)
    .bind::<BigInt, _>(account)
    .bind::<Text, _>(lid)
    .execute(conn)
}

impl Identities {
    pub(crate) fn is_locked(&self, jid: &str) -> bool {
        self.chat_lock(jid).unwrap_or(false)
    }
    pub(crate) fn chat_lock(&self, jid: &str) -> Option<bool> {
        self.chat_locks.get(&self.canonical(jid)).copied()
    }
    /// Whether new messages of a chat are left out of the archive. A locked
    /// chat's are, but while only a history chunk links the locked address to
    /// `jid`, they are kept, hidden like the rest of the locked chat.
    pub(crate) fn skips_archive(&self, jid: &str) -> bool {
        let chat = self.canonical(jid);
        self.chat_locks.get(&chat) == Some(&true)
            && (!self.unconfirmed.contains(&chat)
                || self.locked_addresses.contains(normalize(jid).as_ref()))
    }
    /// Whether a pair of bare numbers is in use, or can never be.
    pub(crate) fn follows_link(&self, lid: &str, phone: &str) -> bool {
        match (address(lid, "lid"), address(phone, "s.whatsapp.net")) {
            (Some(lid), Some(phone)) => self.canonical(&phone) == lid,
            _ => true,
        }
    }
    pub(crate) fn canonical(&self, jid: &str) -> String {
        let jid = normalize(jid);
        self.canonical
            .get(jid.as_ref())
            .cloned()
            .unwrap_or_else(|| jid.into_owned())
    }
    pub(crate) fn aliases(&self, jid: &str) -> Vec<String> {
        let canonical = self.canonical(jid);
        let mut aliases = self
            .peers
            .get(&canonical)
            .cloned()
            .unwrap_or_else(|| vec![canonical]);
        if !aliases.iter().any(|a| a == jid) {
            aliases.push(jid.into());
        }
        aliases
    }
    pub(crate) fn aliases_json(&self, jid: &str) -> String {
        serde_json::to_string(&self.aliases(jid)).expect("String aliases serialize")
    }
    pub(crate) fn person(&self, jid: &str, fallback: &str) -> (String, String) {
        let jid = self.canonical(jid);
        let name = self
            .saved_names
            .get(&jid)
            .or_else(|| self.known_names.get(&jid))
            .map(String::as_str)
            .unwrap_or(fallback);
        let phone = self
            .aliases(&jid)
            .into_iter()
            .find(|value| value.ends_with("@s.whatsapp.net"))
            .unwrap_or_default();
        display_identity(&jid, name, &phone)
    }

    pub(crate) fn mention(&self, mention: &mut crate::model::Mention) {
        let jid = self.canonical(&mention.jid);
        mention.me = self.own.contains(&jid);
        let named = self
            .saved_names
            .get(&jid)
            .or_else(|| self.known_names.get(&jid))
            .is_some();
        let (name, phone) = self.person(&jid, "");
        // Without a name or number there is nothing better than the raw tag.
        mention.name = if named || !phone.is_empty() {
            name
        } else {
            String::new()
        };
        mention.phone = phone;
        mention.jid = jid;
    }

    /// A quoted message keeps only its text, so identify `@number` tags by their
    /// digits, which are the user part of the tagged person's address.
    fn tagged_in(&self, text: &str) -> Vec<crate::model::Mention> {
        let mut found = Vec::<crate::model::Mention>::new();
        for part in text.split('@').skip(1) {
            let digits: String = part.chars().take_while(char::is_ascii_digit).collect();
            if digits.len() < 7 {
                continue;
            }
            for server in ["lid", "s.whatsapp.net"] {
                let mut mention = crate::model::Mention {
                    jid: format!("{digits}@{server}"),
                    ..Default::default()
                };
                self.mention(&mut mention);
                if (mention.me || !mention.name.is_empty())
                    && !found.iter().any(|m| m.jid == mention.jid)
                {
                    found.push(mention);
                    break;
                }
            }
        }
        found
    }

    pub(crate) fn message(&self, mut message: Message) -> Message {
        message.chat = self.canonical(&message.chat);
        for mention in &mut message.mentions {
            self.mention(mention);
        }
        if let Some(quote) = &mut message.quote {
            quote.mentions = self.tagged_in(&quote.text);
        }
        if !message.from_me {
            let sender = self.canonical(&message.sender);
            if let Some(name) = self.saved_names.get(&sender) {
                message.sender_name = name.clone();
            } else if !meaningful_name(&sender, &message.sender_name)
                || (!message.sender_phone.is_empty() && message.sender_name == message.sender_phone)
            {
                if let Some(name) = self.known_names.get(&sender) {
                    message.sender_name = name.clone();
                }
            }
            if message.sender_phone.is_empty() {
                if let Some(phone) = self
                    .aliases(&sender)
                    .into_iter()
                    .find(|jid| jid.ends_with("@s.whatsapp.net"))
                {
                    message.sender_phone = display_identity(&sender, "", &phone).1;
                }
            }
            (message.sender_name, message.sender_phone) =
                display_identity(&sender, &message.sender_name, &message.sender_phone);
        }
        message
    }

    /// Two bound alias arrays select one stored representative per logical
    /// message before LIMIT, so pagination cannot fill up with duplicates.
    pub(crate) fn message_scope(&self, jid: &str) -> String {
        let author = if jid.ends_with("@g.us") {
            "d.sender=m.sender"
        } else {
            "COALESCE(json_extract(d.payload,'$.from_me'),0)=COALESCE(json_extract(m.payload,'$.from_me'),0)"
        };
        format!(
            "m.chat IN (SELECT value FROM json_each(?)) AND m.rowid=(SELECT d.rowid FROM brazap_messages d WHERE d.account=m.account AND d.chat IN (SELECT value FROM json_each(?)) AND d.id=m.id AND {author} ORDER BY CASE json_extract(d.payload,'$.kind') WHEN 'protocol' THEN -1 WHEN 'placeholder' THEN 0 WHEN 'unsupported' THEN 0 ELSE 1 END DESC, CASE d.status WHEN 'read' THEN 4 WHEN 'delivered' THEN 3 WHEN 'sent' THEN 2 ELSE 0 END DESC,d.rowid LIMIT 1)"
        )
    }

    /// Query each address independently so SQLite can walk its timeline index
    /// and stop at LIMIT, instead of sorting an entire combined conversation.
    pub(crate) fn timeline_scope(&self, jid: &str) -> String {
        if self.aliases(jid).len() == 1 {
            return "m.chat=? AND ? IS NOT NULL".into();
        }
        self.message_scope(jid).replacen(
            "m.chat IN (SELECT value FROM json_each(?))",
            "m.chat=?",
            1,
        )
    }

    pub(crate) fn chats(&self, chats: Vec<Chat>, settings: Vec<ChatSettings>) -> Vec<Chat> {
        let mut groups = HashMap::<String, Vec<Chat>>::new();
        let mut seen = HashSet::new();
        for chat in chats {
            if self.is_locked(&chat.jid) {
                continue;
            }
            if seen.insert(chat.jid.clone()) {
                groups
                    .entry(self.canonical(&chat.jid))
                    .or_default()
                    .push(chat);
            }
        }
        let mut controls = HashMap::<String, Vec<ChatSettings>>::new();
        for setting in settings {
            controls
                .entry(self.canonical(&setting.jid))
                .or_default()
                .push(setting);
        }
        let mut result = Vec::with_capacity(groups.len());
        for (canonical, mut rows) in groups {
            // Preserve alias precedence for the first usable name and the last
            // preview at equal timestamps, without sorting the entire SQL result.
            // Duplicate joins for the same JID have already been discarded.
            if rows.len() > 1 {
                rows.sort_unstable_by(Chat::list_order);
            }
            let mut chat = rows
                .iter()
                .find(|c| c.jid == canonical)
                .unwrap_or(&rows[0])
                .clone();
            if !meaningful_name(&canonical, &chat.name) {
                chat.name = rows
                    .iter()
                    .find(|c| meaningful_name(&c.jid, &c.name))
                    .map(|c| c.name.clone())
                    .unwrap_or_default();
            }
            if let Some(latest) = rows.iter().max_by_key(|c| c.updated_at) {
                chat.updated_at = latest.updated_at;
                chat.preview = latest.preview.clone();
                chat.preview_kind = latest.preview_kind.clone();
                chat.preview_status = latest.preview_status.clone();
                chat.preview_from_me = latest.preview_from_me;
            }
            chat.unread = rows.iter().map(|c| c.unread).sum();
            chat.photo_version = rows.iter().map(|c| c.photo_version).max().unwrap_or(0);
            chat.jid = canonical.clone();
            chat.aliases = crate::model::ChatAliases(self.aliases(&canonical));
            let peer_settings = controls.remove(&canonical).unwrap_or_default();
            if let Some(s) = peer_settings
                .iter()
                .max_by_key(|s| (s.pin_changed_at, s.jid == canonical))
            {
                chat.pinned = s.pinned != 0;
            }
            if let Some(s) = peer_settings
                .iter()
                .max_by_key(|s| (s.archive_changed_at, s.jid == canonical))
            {
                chat.archived = s.archived != 0;
            }
            if let Some(s) = peer_settings
                .iter()
                .max_by_key(|s| (s.mute_changed_at, s.jid == canonical))
            {
                chat.muted = s.muted != 0
                    && (s.mute_until_ms == -1 || s.mute_until_ms > crate::model::now() * 1000);
            }
            let phone = chat
                .aliases
                .iter()
                .find(|a| a.ends_with("@s.whatsapp.net"))
                .cloned()
                .unwrap_or(chat.phone);
            if let Some(name) = self
                .saved_names
                .get(&canonical)
                .filter(|_| !canonical.ends_with("@g.us"))
            {
                chat.name = name.clone();
            }
            if !meaningful_name(&canonical, &chat.name) {
                if let Some(name) = self.known_names.get(&canonical) {
                    chat.name = name.clone();
                }
            }
            (chat.name, chat.phone) = display_identity(&canonical, &chat.name, &phone);
            result.push(chat);
        }
        result.sort_unstable_by(Chat::list_order);
        result
    }

    /// Builds the view in the caller's snapshot. Besides `stamp` and `mappings`,
    /// it may read only what `identity_cache::COUNTED` lists; SQLite checks that.
    pub(crate) fn load(
        conn: &mut SqliteConnection,
        account: i64,
        stamp: &crate::identity_cache::Stamp,
        mappings: Vec<Mapping>,
    ) -> QueryResult<Self> {
        let mut rows = mappings;
        rows.extend(
            diesel::sql_query(
                "SELECT lid,phone_number,updated_at FROM brazap_identity_links WHERE account=?",
            )
            .bind::<BigInt, _>(account)
            .load::<Mapping>(conn)?,
        );
        // Newest first; at a tie the library's comes before Brazap's own.
        rows.sort_by(|a, b| (b.updated_at, &a.lid).cmp(&(a.updated_at, &b.lid)));
        let sources = diesel::sql_query("SELECT jid FROM brazap_chats WHERE account=?")
            .bind::<BigInt, _>(account)
            .load::<SourceChat>(conn)?;
        let saved=diesel::sql_query("SELECT jid,name FROM brazap_saved_contacts WHERE account=? AND trim(name)!='' ORDER BY rowid")
            .bind::<BigInt,_>(account).load::<SavedContact>(conn)?;
        let locks = diesel::sql_query(
            "SELECT jid,locked FROM brazap_chat_locks WHERE account=? ORDER BY changed_at,locked",
        )
        .bind::<BigInt, _>(account)
        .load::<Lock>(conn)?;
        let names=diesel::sql_query("SELECT jid,name FROM brazap_chats WHERE account=? UNION ALL SELECT jid,name FROM brazap_contacts WHERE account=?")
            .bind::<BigInt,_>(account).bind::<BigInt,_>(account).load::<SavedContact>(conn)?;
        let mut identities = Identities::default();
        let mut used = HashSet::new();
        // Match the SDK's newest reverse PN mapping. Never merge by name or
        // attach an older competing LID just because it once used this number.
        for row in rows {
            let (Some(lid), Some(pn)) = (
                address(&row.lid, "lid"),
                address(&row.phone_number, "s.whatsapp.net"),
            ) else {
                continue;
            };
            if used.contains(&pn) || identities.canonical.contains_key(&lid) {
                continue;
            }
            used.insert(pn.clone());
            identities.canonical.insert(pn.clone(), lid.clone());
            identities.canonical.insert(lid.clone(), lid.clone());
            if row.updated_at <= UNCONFIRMED {
                identities.unconfirmed.insert(lid.clone());
            }
            identities.peers.insert(lid.clone(), vec![lid, pn]);
        }
        // WhatsApp shows a list's messages in the chat with its owner.
        for (list, owner) in &stamp.lists {
            if let Some(owner) = owner {
                let owner = identities.canonical(owner);
                identities.canonical.insert(list.clone(), owner);
            }
        }
        for source in sources {
            let canonical = identities.canonical(&source.jid);
            if canonical != source.jid {
                let peers = identities
                    .peers
                    .entry(canonical.clone())
                    .or_insert_with(|| vec![canonical]);
                if !peers.contains(&source.jid) {
                    peers.push(source.jid);
                }
            }
        }
        for lock in locks {
            let jid = identities.canonical(&lock.jid);
            if lock.locked != 0 && identities.unconfirmed.contains(&jid) {
                identities
                    .locked_addresses
                    .insert(normalize(&lock.jid).into_owned());
            }
            identities.chat_locks.insert(jid, lock.locked != 0);
        }
        if let Some(own) = &stamp.own {
            // As the library reads them: an unset address is an empty string.
            identities.own = [&own.pn, &own.lid]
                .into_iter()
                .filter(|jid| !jid.is_empty())
                .filter_map(|jid| jid.parse::<whatsapp_rust::Jid>().ok())
                .map(|jid| identities.canonical(&jid.to_non_ad().to_string()))
                .collect();
        }
        for contact in names {
            if meaningful_name(&contact.jid, &contact.name) {
                let jid = identities.canonical(&contact.jid);
                identities.known_names.insert(jid, contact.name);
            }
        }
        for contact in saved {
            let jid = identities.canonical(&contact.jid);
            if meaningful_name(&contact.jid, &contact.name) {
                identities.saved_names.insert(jid, contact.name);
            }
        }
        Ok(identities)
    }
}

tokio::task_local! {
    /// One identity view shared by everything a scoped task reads (see
    /// [`Archive::with_identities`]), instead of checking it again each time.
    static SHARED: Arc<Identities>;
}

impl Archive {
    /// Runs `work` with one freshly checked identity view: every
    /// [`Archive::identities`] call inside returns it. For read-only
    /// projections such as the sidebar snapshot, whose chat list, page, statuses
    /// and calls should all agree.
    pub(crate) async fn with_identities<T>(
        &self,
        work: impl std::future::Future<Output = T>,
    ) -> Result<T> {
        if SHARED.try_with(|_| ()).is_ok() {
            return Ok(work.await);
        }
        let identities = self.shared_identities().await?;
        Ok(SHARED.scope(identities, work).await)
    }

    pub(crate) async fn identities(&self) -> Result<Arc<Identities>> {
        if let Ok(shared) = SHARED.try_with(Arc::clone) {
            return Ok(shared);
        }
        self.shared_identities().await
    }

    pub(crate) async fn preserve_identity_links(&self) -> Result<()> {
        self.sql()
            .run(|conn| {
                use diesel::connection::SimpleConnection;
                conn.batch_execute(include_str!("../migrations/012_identity_links.sql"))
                    .map_err(db_error)
            })
            .await?;
        Ok(())
    }

    pub(crate) async fn alias_settings(&self) -> Result<Vec<ChatSettings>> {
        let account = self.account as i64;
        Ok(self.sql().read(move|conn| {
            diesel::sql_query("SELECT jid,pinned,archived,muted,mute_until_ms,pin_changed_at,archive_changed_at,mute_changed_at FROM brazap_chat_settings WHERE account=?")
                .bind::<BigInt,_>(account).load(conn).map_err(db_error)
        }).await?)
    }
    pub(crate) async fn canonical_chat(&self, jid: &str) -> Result<String> {
        Ok(self.identities().await?.canonical(jid))
    }
    pub(crate) async fn chat_aliases(&self, jid: &str) -> Result<Vec<String>> {
        Ok(self.identities().await?.aliases(jid))
    }
    pub(crate) async fn message_source(
        &self,
        chat: &str,
        sender: &str,
        id: &str,
    ) -> Result<MessageSource> {
        let identities = self.identities().await?;
        anyhow::ensure!(
            chat != crate::stories::CHAT || !identities.is_locked(sender),
            "This conversation is locked on WhatsApp and is excluded from Brazap."
        );
        let chats = identities.aliases_json(chat);
        let senders = identities.aliases_json(sender);
        let account = self.account as i64;
        let id = id.to_owned();

        Ok(self.sql().read(move|conn| {
            diesel::sql_query("SELECT chat,sender FROM brazap_messages WHERE account=? AND chat IN (SELECT value FROM json_each(?)) AND sender IN (SELECT value FROM json_each(?)) AND id=? ORDER BY CASE json_extract(payload,'$.kind') WHEN 'protocol' THEN -1 WHEN 'placeholder' THEN 0 WHEN 'unsupported' THEN 0 ELSE 1 END DESC,CASE status WHEN 'read' THEN 4 WHEN 'delivered' THEN 3 WHEN 'sent' THEN 2 ELSE 0 END DESC,rowid LIMIT 1")
                .bind::<BigInt,_>(account).bind::<Text,_>(chats).bind::<Text,_>(senders).bind::<Text,_>(id).get_result(conn).map_err(db_error)
        }).await?)
    }
}
