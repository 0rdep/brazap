use super::{Command, State};
use crate::{
    chat::ChatAction,
    ipc::Remote,
    model::{Chat, Phase, SearchResults, Snapshot},
};
use serde_json::json;
use std::time::Instant;

#[derive(Clone, Copy)]
pub(super) enum Change {
    Setting(ChatAction, bool),
    Unread(bool),
    Delete,
}

impl Change {
    pub(super) async fn execute(self, remote: &Remote, jid: &str) -> Result<(), String> {
        let (name, args) = match self {
            Self::Setting(action, enabled) => (
                "chat_action",
                json!({"chat":jid,"action":action,"enabled":enabled}),
            ),
            Self::Unread(true) => ("mark_unread", json!({"chat":jid})),
            Self::Unread(false) => ("mark_read", json!({"chat":jid})),
            Self::Delete => ("delete_chat", json!({"chat":jid})),
        };
        remote
            .call(name, args)
            .await
            .map_err(|e| format!("{e:#}"))?;
        Ok(())
    }

    fn apply(self, snapshot: &mut Snapshot, jid: &str, restore: Option<&Chat>) {
        if matches!(self, Self::Delete) {
            if let Some(chat) = restore {
                snapshot.chats.push(chat.clone());
                snapshot.chats.sort_unstable_by(Chat::list_order);
            } else {
                snapshot.chats.retain(|chat| !chat.matches_jid(jid));
            }
            return;
        }
        for chat in snapshot
            .chats
            .iter_mut()
            .chain(snapshot.current_chat.iter_mut())
            .filter(|chat| chat.matches_jid(jid))
        {
            match self {
                Self::Setting(ChatAction::Pin, enabled) => {
                    chat.pinned = restore.map_or(enabled, |row| row.pinned);
                }
                Self::Setting(ChatAction::Mute, enabled) => {
                    chat.muted = restore.map_or(enabled, |row| row.muted);
                }
                Self::Setting(ChatAction::Archive, enabled) => {
                    chat.archived = restore.map_or(enabled, |row| row.archived);
                }
                Self::Unread(unread) => {
                    chat.unread = restore.map_or(i64::from(unread), |row| row.unread);
                }
                Self::Delete => unreachable!(),
            }
        }
        if matches!(self, Self::Setting(ChatAction::Pin, _)) {
            snapshot.chats.sort_unstable_by(Chat::list_order);
        }
    }
}

pub(super) struct Pending {
    id: u64,
    jid: String,
    change: Change,
    latest: Option<Chat>,
    completed: Option<Instant>,
}

impl Pending {
    fn matches(&self, jid: &str) -> bool {
        self.jid == jid
            || self
                .latest
                .as_ref()
                .is_some_and(|chat| chat.matches_jid(jid))
    }
}

// Keep results through the optimistic hide so a failed delete restores them.
// Build one membership index for all panels, and none when no search is open.
pub(super) fn retain_search_results<'a>(
    actions: &[Pending],
    chats: &[Chat],
    panels: impl IntoIterator<Item = &'a mut SearchResults>,
) {
    let visible = std::cell::LazyCell::new(|| {
        let deleting = actions
            .iter()
            .filter(|action| matches!(action.change, Change::Delete))
            .filter_map(|action| action.latest.as_ref());
        chats
            .iter()
            .chain(deleting)
            .flat_map(|chat| std::iter::once(&chat.jid).chain(chat.aliases.iter()))
            .collect::<std::collections::HashSet<_>>()
    });
    for results in panels {
        results.chats.retain(|hit| visible.contains(&hit.jid));
        results
            .messages
            .retain(|hit| visible.contains(&hit.chat.jid));
    }
}

impl State {
    pub(super) fn can_manage_chat(&self, jid: &str) -> bool {
        self.snapshot.connection.phase == Phase::Connected
            && !self.chat_actions.iter().any(|action| action.matches(jid))
    }

    pub(super) fn chat_action_blocks_selection(&self, jid: &str) -> bool {
        self.chat_actions.iter().any(|action| {
            action.matches(jid) && matches!(action.change, Change::Delete | Change::Unread(true))
        })
    }

    pub(super) fn manage_chat(&mut self, jid: &str, change: Change) {
        self.close_context_menu();
        if !self.can_manage_chat(jid) {
            return;
        }
        let Some(chat) = self
            .snapshot
            .chats
            .iter()
            .find(|chat| chat.matches_jid(jid))
            .cloned()
        else {
            return;
        };
        let selected = self
            .selected
            .as_deref()
            .is_some_and(|jid| chat.matches_jid(jid));
        let deselect = selected && matches!(change, Change::Delete | Change::Unread(true));
        if deselect {
            if self.attachments.is_some() {
                self.error =
                    Some("Finish or discard the attachments before switching chats.".into());
                return;
            }
            if self.recording.is_some() {
                self.error =
                    Some("Finish or discard the voice recording before switching chats.".into());
                return;
            }
            if self
                .forwarding
                .as_ref()
                .is_some_and(|flow| flow.sending || flow.deleting)
            {
                return;
            }
        }
        self.error = None;
        self.chat_action_id = self.chat_action_id.wrapping_add(1);
        let id = self.chat_action_id;
        let jid = chat.jid.clone();
        if self
            .tx
            .send(Command::ManageChat(id, jid.clone(), change))
            .is_err()
        {
            self.error = Some("The local service stopped".into());
            return;
        }
        if deselect {
            self.deselect_for_chat_action();
        }
        change.apply(&mut self.snapshot, &jid, None);
        self.chat_actions.push(Pending {
            id,
            jid,
            change,
            latest: Some(chat),
            completed: None,
        });
        self.update_badge();
    }

    pub(super) fn receive_chat_action(&mut self, id: u64, at: Instant, result: Result<(), String>) {
        let Some(index) = self.chat_actions.iter().position(|action| action.id == id) else {
            return;
        };
        match result {
            Ok(()) => self.chat_actions[index].completed = Some(at),
            Err(error) => {
                let action = self.chat_actions.remove(index);
                if let Some(chat) = action.latest.as_ref() {
                    action
                        .change
                        .apply(&mut self.snapshot, &action.jid, Some(chat));
                }
                self.error = Some(error);
                self.update_badge();
            }
        }
        let _ = self.tx.send(Command::Refresh);
    }

    pub(super) fn project_chat_actions(
        &mut self,
        snapshot: &mut Snapshot,
        started: Instant,
    ) -> bool {
        let count = self.chat_actions.len();
        self.chat_actions.retain_mut(|action| {
            // The server may have started assembling a snapshot before the
            // action committed, even if that snapshot arrives after the reply.
            if action.completed.is_some_and(|at| started >= at) {
                return false;
            }
            let latest = snapshot
                .chats
                .iter()
                .find(|chat| action.matches(&chat.jid) || chat.matches_jid(&action.jid));
            if let Some(chat) = latest {
                action.jid.clone_from(&chat.jid);
            }
            action.latest = latest.cloned();
            action.change.apply(snapshot, &action.jid, None);
            true
        });
        count != self.chat_actions.len()
    }

    pub(super) fn listed_chat(&self, jid: &str) -> bool {
        self.snapshot.chats.iter().any(|chat| chat.matches_jid(jid))
    }

    fn deselect_for_chat_action(&mut self) {
        self.cancel_edit();
        if let Some(jid) = self.selected.take() {
            self.drafts.insert(jid, self.draft.text.clone());
        }
        self.snapshot.selected_chat = None;
        self.snapshot.current_chat = None;
        self.snapshot.messages.clear();
        self.clear_timeline();
        self.reply = None;
        self.forwarding = None;
        self.history_focus = false;
        self.history_generation = self.history_generation.wrapping_add(1);
        self.loading_chat = false;
        self.stop_voice();
        self.close_viewer();
        self.details = false;
        self.picker.open = false;
        self.chat_search.clear();
        self.chat_search.open = false;
        self.update_viewing();
        let _ = self.tx.send(Command::Deselect);
    }
}
