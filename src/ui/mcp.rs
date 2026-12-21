use std::collections::HashMap;

use super::preferences::{card, search::target};
use super::{Command, State, view::*};
use rune::{ClipboardContent, Color, El, ScrollSpec, Transition, col, el, icon, row, tok::motion};
use rune_kit::{Switch, glyphs};
use serde_json::{Value, json};

const DANGER: Color = Color {
    r: 0.95,
    g: 0.33,
    b: 0.33,
    a: 1.0,
};

const WARN: Color = Color {
    r: 0.95,
    g: 0.68,
    b: 0.24,
    a: 1.0,
};

/// One MCP client as reported by `brazap/mcp_clients`.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Client {
    pub id: String,
    pub name: String,
    /// The client may send messages and save attachments, not just read.
    pub write: bool,
    /// The client has a live Streamable HTTP session. An authorized client
    /// without one is still listed and can be revoked.
    pub connected: bool,
}

/// MCP client authorization state shared by the settings page and the modal.
#[derive(Default)]
pub(super) struct Panel {
    pub pending: Vec<Client>,
    pub clients: Vec<Client>,
    /// The send-permission choice for each pending client, seeded from its request.
    write: HashMap<String, bool>,
    /// The client whose allow, deny, or revoke request is running.
    pub busy: Option<String>,
    pub error: Option<String>,
    /// Why the HTTP listener could not bind, as reported by the service.
    listener_error: Option<String>,
    loaded: bool,
    polling: bool,
    next_poll: f64,
    failures: u32,
    /// Whether the effective `BRAZAP_MCP` override has been read this session.
    status_checked: bool,
    endpoint: Option<String>,
    pub(super) force: bool,
}

impl Panel {
    pub(super) fn refresh_status(&mut self) {
        self.status_checked = false;
        self.endpoint = None;
        self.force = true;
    }

    fn address(&self) -> String {
        self.endpoint
            .clone()
            .unwrap_or_else(|| format!("http://127.0.0.1:{}/mcp", crate::mcp_http::DEFAULT_PORT))
    }

    pub(super) fn awaiting(&self) -> bool {
        !self.pending.is_empty()
    }

    fn write_for(&self, id: &str) -> bool {
        self.write.get(id).copied().unwrap_or(false)
    }

    fn toggle_write(&mut self, id: &str) {
        let write = self.write_for(id);
        self.write.insert(id.to_owned(), !write);
    }

    fn clear(&mut self) {
        self.pending.clear();
        self.clients.clear();
        self.write.clear();
        self.busy = None;
        self.error = None;
        self.listener_error = None;
        self.loaded = false;
    }

    fn receive(&mut self, result: Result<Value, String>, enabled: bool) {
        self.polling = false;
        match result {
            Ok(value) => {
                self.failures = 0;
                // With the server off, pending requests cannot be approved; keep
                // the authorized list so access can still be revoked.
                let pending = if enabled {
                    clients(&value["pending"])
                } else {
                    Vec::new()
                };
                let authorized = clients(&value["clients"]);
                self.write
                    .retain(|id, _| pending.iter().any(|client| &client.id == id));
                for client in &pending {
                    // Writing is never granted by default, even when requested.
                    self.write.entry(client.id.clone()).or_insert(false);
                }
                self.pending = pending;
                self.clients = authorized;
                self.listener_error = value["listener_error"]
                    .as_str()
                    .map(str::trim)
                    .filter(|error| !error.is_empty())
                    .map(str::to_owned);
                self.loaded = true;
                self.error = None;
            }
            Err(error) => {
                self.failures = self.failures.saturating_add(1);
                // Keep the last good lists; only explain the failure in Settings.
                self.error = Some(error.clone());
                log::debug!("Could not read MCP clients: {error}");
            }
        }
    }
}

fn clients(value: &Value) -> Vec<Client> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let id = item["id"].as_str()?.to_owned();
            let name = item["name"]
                .as_str()
                .filter(|name| !name.is_empty())
                .unwrap_or(&id)
                .to_owned();
            Some(Client {
                id,
                name,
                write: item["write"].as_bool().unwrap_or(false),
                connected: item["connected"].as_bool().unwrap_or(false),
            })
        })
        .collect()
}

impl State {
    fn mcp_enabled(&self) -> bool {
        self.preferences
            .value
            .mcp
            .effective(self.preferences.mcp_override)
    }

    /// Ask the service for pending and authorized clients. Only the desktop
    /// window polls: every 2 seconds on screen, every 10 seconds hidden, never
    /// while MCP is off or before WhatsApp has been restored.
    pub(super) fn poll_mcp(&mut self, elapsed: f64, tx: &mut rune::Tx) {
        if !self.authenticated {
            if !self.mcp.pending.is_empty() || !self.mcp.clients.is_empty() {
                self.mcp.clear();
            }
            self.mcp.polling = false;
            self.mcp.next_poll = 0.0;
            self.mcp.force = false;
            return;
        }
        // The saved setting alone cannot see `BRAZAP_MCP`. Read the effective
        // status once, then poll clients only while the server is really on.
        if !self.mcp.status_checked {
            self.mcp.status_checked = true;
            let _ = self.tx.send(Command::Mcp("status", json!({})));
            tx.wake_after(std::time::Duration::from_millis(250));
            return;
        }
        let enabled = self.mcp_enabled();
        let page_open =
            self.preferences.open && self.preferences.page == super::preferences::Page::Mcp;
        if !enabled && !page_open {
            if !self.mcp.pending.is_empty() || !self.mcp.clients.is_empty() {
                self.mcp.clear();
            }
            self.mcp.polling = false;
            self.mcp.next_poll = 0.0;
            self.mcp.force = false;
            return;
        }
        if self.mcp.force {
            self.mcp.force = false;
            self.mcp.next_poll = 0.0;
        }
        // While the server is off, only the settings page needs the authorized
        // list, and only to offer revocation.
        let base = if self.config.connect.is_some() && !page_open && self.mcp.pending.is_empty() {
            60.0
        } else if !enabled {
            5.0
        } else if self.window_visible {
            2.0
        } else {
            10.0
        };
        let backoff = if self.mcp.failures == 0 {
            1.0
        } else {
            (2_u32.pow(self.mcp.failures.min(3)) as f64).min(3.0)
        };
        let interval = base * backoff;
        if self.mcp.polling {
            // The in-flight request can stall; keep a wake so polling resumes.
            tx.wake_after(std::time::Duration::from_secs_f64(interval));
            return;
        }
        if elapsed + 0.001 < self.mcp.next_poll {
            let delay = (self.mcp.next_poll - elapsed).max(0.05);
            tx.wake_after(std::time::Duration::from_secs_f64(delay));
            return;
        }
        self.mcp.polling = true;
        self.mcp.next_poll = elapsed + interval;
        let _ = self.tx.send(Command::Mcp("clients", json!({})));
        tx.wake_after(std::time::Duration::from_secs_f64(interval));
    }

    pub(super) fn receive_mcp(&mut self, action: &str, result: Result<Value, String>) {
        match action {
            "status" => match result {
                Ok(value) => {
                    self.mcp.endpoint = value["address"].as_str().map(str::to_owned);
                    self.preferences.mcp_override = value["override"].as_bool();
                }
                Err(error) => {
                    log::debug!("Could not read MCP status: {error}");
                }
            },
            "clients" => {
                if result.is_ok() && self.config.connect.is_some() && self.mcp.endpoint.is_none() {
                    self.mcp.status_checked = false;
                }
                self.mcp.receive(result, self.mcp_enabled());
            }
            "decide" | "revoke" => {
                let busy = self.mcp.busy.take();
                match result {
                    Ok(_) => {
                        // Drop the decided entry at once so the modal cannot be
                        // answered twice before the refreshed list arrives.
                        if let Some(id) = busy {
                            if action == "decide" {
                                self.mcp.pending.retain(|client| client.id != id);
                                self.mcp.write.remove(&id);
                            } else {
                                self.mcp.clients.retain(|client| client.id != id);
                            }
                        }
                        self.mcp.error = None;
                        // Refresh at once so the modal and Settings agree with the decision.
                        self.mcp.force = true;
                    }
                    Err(error) => self.mcp.error = Some(error),
                }
            }
            _ => {}
        }
    }

    pub(super) fn decide_mcp(&mut self, id: &str, allow: bool) {
        if self.mcp.busy.is_some() {
            return;
        }
        let write = allow && self.mcp.write_for(id);
        self.mcp.busy = Some(id.to_owned());
        self.mcp.error = None;
        let _ = self.tx.send(Command::Mcp(
            "decide",
            json!({"id":id,"allow":allow,"write":write}),
        ));
    }

    pub(super) fn revoke_mcp(&mut self, id: &str) {
        if self.mcp.busy.is_some() {
            return;
        }
        self.mcp.busy = Some(id.to_owned());
        self.mcp.error = None;
        let _ = self.tx.send(Command::Mcp("revoke", json!({"id":id})));
    }
}

fn access(write: bool) -> &'static str {
    if write { "Read and act" } else { "Read only" }
}

fn quiet_button(
    name: &str,
    color: Color,
    disabled: bool,
    action: impl Fn(&mut State, &mut rune::Tx) + 'static,
) -> El {
    row()
        .h(38.0)
        .px(15.0)
        .center()
        .radius(10.0)
        .fill(Color::WHITE.alpha(0.035))
        .border(1.0, CONTROL_BORDER)
        .hover(Color::WHITE.alpha(0.06))
        .press(Color::WHITE.alpha(0.09))
        .role("button")
        .label(super::locale::tr(name))
        .disabled(disabled)
        .focusable(!disabled)
        .tab_always(!disabled)
        .press_on_return()
        .opacity(if disabled { 0.5 } else { 1.0 })
        .motion(motion::SNAPPY)
        .on_press_tx(action)
        .child(label(super::locale::tr(name), 12.0, color))
}

fn listener_warning(s: &State) -> Option<El> {
    let detail = s.mcp.listener_error.as_deref()?;
    Some(
        col()
            .w_full()
            .padding(16.0)
            .gap(8.0)
            .radius(14.0)
            .fill(WARN.alpha(0.06))
            .border(1.0, WARN.alpha(0.32))
            .child(
                row()
                    .center_y()
                    .gap(10.0)
                    .child(icon(&glyphs::WARNING, 16.0).color(WARN))
                    .child(title(
                        super::locale::tr("MCP listener unavailable"),
                        13.0,
                    )),
            )
            .child(
                label(
                    super::locale::format(
                        "MCP could not listen at {address}. The address or port is unavailable, possibly because another Brazap profile or process is using it. Authorized agents remain listed below and can be revoked.",
                        &[("address", s.mcp.address())],
                    ),
                    11.0,
                    MUTED,
                )
                .wrap(),
            )
            .child(label(detail, 10.0, MUTED).wrap()),
    )
}

pub(super) fn view(s: &State, mut body: El) -> El {
    let saved = s.preferences.value.mcp.enabled;
    let enabled = s
        .preferences
        .value
        .mcp
        .effective(s.preferences.mcp_override);
    body = body
        .child(super::preferences::section(
            "MCP · AI agents",
            "Connect an MCP-compatible agent to your WhatsApp account through Brazap.",
        ))
        .child(super::preferences::toggle(s,
            "Enable MCP server",
            if s.config.connect.is_some() {
                "MCP runs on the remote server. Choose how agents reach it on that server."
            } else {
                "Let local AI agents read and send WhatsApp messages through Brazap. Off by default."
            },
            saved,
            |p| p.mcp.enabled = !p.mcp.enabled,
        ));
    if s.preferences
        .mcp_override
        .is_some_and(|value| value != saved)
    {
        body = body.child(label(super::locale::tr("The BRAZAP_MCP environment variable overrides this setting until Brazap restarts without it."), 11.0, MUTED).wrap());
    }
    if s.config.connect.is_some() {
        body = body.child(quiet_button("Remote MCP setup guide", INK, false, |s, tx| {
            if let Err(error) = tx.open_url("https://github.com/0rdep/brazap/blob/main/docs/SERVER.md#3-mcp-on-another-machine") {
                s.preferences.error = Some(error.to_string());
            }
        }));
    }
    if let Some(warning) = listener_warning(s) {
        body = body.child(warning);
    }
    if !enabled {
        body = body.child(label(super::locale::tr("The MCP server is off. Agents cannot connect and no tools are offered until you turn it on."), 12.0, MUTED).wrap());
    } else if s.config.connect.is_some() && s.mcp.endpoint.is_none() {
        body = body.child(
            label(
                super::locale::tr("Waiting for the server’s MCP address…"),
                12.0,
                MUTED,
            )
            .wrap(),
        );
    } else {
        let copy = s.mcp.address();
        let public = copy.starts_with("https://");
        body = body.child(target(s,"Connect your agent",card(col()
            .gap(12.0)
            .child(title(super::locale::tr("Connect your agent"), 15.0))
            .child(label(super::locale::tr(if public {
                "Connect with OAuth. Approve only requests whose code matches the browser."
            } else if s.config.connect.is_some() {
                "This address is local to the server. For another computer, use an SSH tunnel or configure HTTPS on the server."
            } else {
                "1. Keep Brazap open and connected to WhatsApp.\n2. Add this MCP address to your agent.\n3. Approve the agent when Brazap asks."
            }), 12.0, MUTED).wrap())
            .child(
                row()
                    .w_full()
                    .gap(10.0)
                    .center_y()
                    .child(label(copy.clone(), 11.0, INK).grow(1.0).wrap().padding(12.0).radius(10.0).fill(Color::BLACK.alpha(0.2)))
                    .child(icon_button(&glyphs::COPY, "Copy MCP address", move |_, tx| {
                        tx.copy_rich(ClipboardContent::new(copy.clone()));
                    })),
            )
            .child(label(super::locale::tr(if public {
                "Add this address to your agent’s MCP settings."
            } else if s.config.connect.is_some() {
                "Use this address on the server or through an SSH tunnel."
            } else {
                "Add this address to your agent’s MCP settings. Brazap only accepts connections from this computer."
            }), 11.0, MUTED).wrap()))));
    }
    // Authorizations remain revocable while the server is off.
    body = body.child(target(
        s,
        "Authorized agents",
        title(super::locale::tr("Authorized agents"), 17.0),
    ));
    if s.mcp.clients.is_empty() {
        body = body.child(
            label(
                super::locale::tr(if s.mcp.loaded {
                    "No agents are authorized yet."
                } else {
                    "Loading authorized agents…"
                }),
                12.0,
                MUTED,
            )
            .wrap(),
        );
    } else {
        for client in &s.mcp.clients {
            body = body.child(client_card(s, client));
        }
    }
    if let Some(error) = &s.mcp.error {
        body = body.child(label(error, 11.0, DANGER).wrap());
    }
    if !enabled {
        return body;
    }
    if s.config.connect.is_none() {
        body = body.child(label(super::locale::tr("Uses a local HTTP connection and the same session and SQLite archive as the app. No separate WhatsApp pairing is needed. Agents with access can send real messages and save attachments. You can revoke access here at any time."), 12.0, MUTED).wrap());
    }
    let tools = catalog(s);
    let open = s.preferences.tools_open;
    body = body.child(target(
        s,
        "Available tools",
        disclosure("Available tools", tools.len(), open, |s| {
            s.preferences.tools_open = !s.preferences.tools_open;
        }),
    ));
    if !open {
        return body;
    }
    for (i, label_key) in ["Read only", "Write access"].into_iter().enumerate() {
        let group = tools.iter().filter(|tool| tool_group(tool) == i);
        let show = !s.preferences.tool_collapsed[i];
        let mut list = col().gap(8.0).child(disclosure(
            label_key,
            group.clone().count(),
            show,
            move |s| s.preferences.tool_collapsed[i] = !s.preferences.tool_collapsed[i],
        ));
        if show {
            for tool in group {
                let name = tool["name"].as_str().unwrap_or_default();
                let description = tool_summary(tool);
                list = list.child(el().w_full().h(1.0).fill(BORDER)).child(target(
                    s,
                    name,
                    col()
                        .w_full()
                        .padding(8.0)
                        .gap(5.0)
                        .child(title(name, 13.0).wrap_anywhere())
                        .child(label(description, 12.0, MUTED).wrap()),
                ));
            }
        }
        body = body.child(card(list).key(format!("tool-group-{i}")));
    }
    body
}

fn disclosure(name: &str, count: usize, open: bool, toggle: impl Fn(&mut State) + 'static) -> El {
    let name = super::locale::tr(name);
    row()
        .w_full()
        .center_y()
        .gap(10.0)
        .padding(11.0)
        .radius(11.0)
        .role("button")
        .label(&name)
        .expanded(open)
        .focusable(true)
        .press_on_return()
        .focus_ring(1.5, -1.0, MINT)
        .fill(Color::WHITE.alpha(0.035))
        .hover(Color::WHITE.alpha(0.075))
        .press(MINT.alpha(0.13))
        .on_press(toggle)
        .child(title(name, 14.0).min_w(0.0).grow(1.0).wrap())
        .child(
            label(count.to_string(), 12.0, MINT)
                .px(8.0)
                .py(3.0)
                .radius(8.0)
                .fill(MINT.alpha(0.09)),
        )
        .child(
            icon(
                if open {
                    &glyphs::CHEVRON_UP
                } else {
                    &glyphs::CHEVRON_DOWN
                },
                16.0,
            )
            .color(MUTED),
        )
}

/// The full protocol descriptions are aimed at agents. The disclosure uses
/// localized summaries without changing the descriptions sent over MCP.
pub(super) fn tool_summary(tool: &Value) -> String {
    let key = format!("mcp.tool.{}", tool["name"].as_str().unwrap_or_default());
    if super::locale::has_key(&key) {
        super::locale::tr(&key)
    } else {
        tool["description"].as_str().unwrap_or_default().to_owned()
    }
}

pub(super) fn tool_group(tool: &Value) -> usize {
    usize::from(tool["annotations"]["readOnlyHint"] != true)
}

pub(super) fn catalog(s: &State) -> &'static [Value] {
    static LOCAL: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    static REMOTE: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    let remote = s.config.connect.is_some();
    let cache = if remote { &REMOTE } else { &LOCAL };
    cache
        .get_or_init(|| crate::mcp::tools_for_host(remote))
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
}

fn status_badge(connected: bool) -> El {
    let color = if connected { MINT } else { MUTED };
    label(
        super::locale::tr(if connected {
            "Active session"
        } else {
            "Authorized only"
        }),
        10.0,
        color,
    )
    .px(8.0)
    .py(3.0)
    .radius(7.0)
    .fill(if connected {
        MINT.alpha(0.12)
    } else {
        Color::WHITE.alpha(0.04)
    })
    .border(1.0, if connected { MINT.alpha(0.28) } else { BORDER })
}

fn client_card(s: &State, client: &Client) -> El {
    let busy = s.mcp.busy.as_deref() == Some(client.id.as_str());
    let id = client.id.clone();
    card(
        row()
            .gap(14.0)
            .center_y()
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(4.0)
                    .child(title(client.name.clone(), 13.0).truncate())
                    .child(
                        row()
                            .gap(8.0)
                            .center_y()
                            .child(label(
                                super::locale::tr(access(client.write)),
                                11.0,
                                if client.write { MINT } else { MUTED },
                            ))
                            .child(status_badge(client.connected)),
                    ),
            )
            .child(quiet_button(
                if busy { "Revoking…" } else { "Revoke" },
                DANGER,
                busy,
                move |s, _| s.revoke_mcp(&id),
            )),
    )
}

fn pending_card(s: &State, client: &Client, first: bool) -> El {
    let busy = s.mcp.busy.as_deref() == Some(client.id.as_str());
    let requested = client.write;
    let write = s.mcp.write_for(&client.id);
    let toggle = client.id.clone();
    let deny = client.id.clone();
    let allow = client.id.clone();
    let mut deny_button = quiet_button("Deny", INK, busy, move |s, _| s.decide_mcp(&deny, false));
    if first {
        // Safer initial action: Return denies unless the user moves to Allow.
        deny_button = deny_button.autofocus();
    }
    card(
        col()
            .gap(12.0)
            .child(
                row()
                    .w_full()
                    .center_y()
                    .gap(10.0)
                    .child(title(client.name.clone(), 14.0).grow(1.0).min_w(0.0).truncate())
                    .child(label(
                        super::locale::tr(access(requested)),
                        10.0,
                        if requested { MINT } else { MUTED },
                    )),
            )
            .child(
                label(
                    super::locale::tr(if requested {
                        "Requests read and act access"
                    } else {
                        "Requests read access"
                    }),
                    11.0,
                    MUTED,
                )
                .wrap(),
            )
            .child(
                row()
                    .w_full()
                    .gap(14.0)
                    .center_y()
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(3.0)
                            .child(label(super::locale::tr("Allow actions"), 12.0, INK))
                            .child(label(super::locale::tr("Lets the agent send messages, save local files, start calls, and use other actions. With it off, the agent can only read."), 10.0, MUTED).wrap()),
                    )
                    .child(
                        Switch::new(write)
                            .label(super::locale::tr("Allow actions"))
                            .hide_label()
                            .disabled(busy)
                            .on_toggle(move |s: &mut State| s.mcp.toggle_write(&toggle))
                            .build(kit())
                            .tab_always(!busy),
                    ),
            )
            .child(
                row()
                    .w_full()
                    .gap(10.0)
                    .child(deny_button)
                    .child(
                        button(
                            if busy { "Allowing…" } else { "Allow" },
                            move |s, _| s.decide_mcp(&allow, true),
                        )
                        .grow(1.0)
                        .focusable(!busy)
                        .tab_always(!busy)
                        .press_on_return()
                        .disabled(busy)
                        .opacity(if busy { 0.6 } else { 1.0 }),
                    ),
            ),
    )
}

pub(super) fn modal(s: &State) -> Option<El> {
    if !s.mcp.awaiting() {
        return None;
    }
    let mut body = col()
        .w_full()
        .gap(12.0)
        .child(
            row()
                .center_y()
                .gap(12.0)
                .child(
                    el().size(36.0, 36.0)
                        .center()
                        .radius(18.0)
                        .fill(MINT.alpha(0.12))
                        .border(1.0, MINT.alpha(0.28))
                        .child(icon(&glyphs::LOCK, 18.0).color(MINT)),
                )
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(3.0)
                        .child(title(super::locale::tr("MCP access request"), 18.0))
                        .child(label(super::locale::tr("A local agent wants to connect to Brazap. Only allow agents you trust."), 11.0, MUTED).wrap()),
                ),
        )
        .child(label(super::locale::tr("The name is provided by the agent and is not verified."), 10.0, MUTED).wrap());
    for (index, client) in s.mcp.pending.iter().enumerate() {
        body = body.child(pending_card(s, client, index == 0));
    }
    body = body.child(
        label(
            super::locale::tr("Tab to choose · Enter to confirm"),
            10.0,
            MUTED,
        )
        .wrap(),
    );
    if let Some(error) = &s.mcp.error {
        body = body.child(label(error, 11.0, DANGER).wrap());
    }
    Some(
        el().key("mcp-authorization")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .center()
            .padding(28.0)
            .fill(Color::BLACK.alpha(0.7))
            .role("dialog")
            .label(super::locale::tr("MCP access request"))
            // Authorization needs an explicit decision; Escape and outside presses do nothing.
            .modal_trap()
            .child(glass(
                col()
                    .w_full()
                    .max_w(super::locale::scale(520.0))
                    .padding(24.0)
                    .gap(14.0)
                    .motion(motion::SNAP)
                    .transition(
                        Transition::offset(0.0, 8.0)
                            .combined(Transition::opacity())
                            .springs(motion::pair::SNAP),
                    )
                    .child(
                        body.max_h(super::locale::scale(480.0))
                            .scroll(ScrollSpec {
                                stick_bottom: false,
                            })
                            .scroll_edge_fade(8.0),
                    ),
            )),
    )
}
