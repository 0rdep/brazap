use super::*;

const ACCESS: &str =
    "Linked devices have full access to this server, including messages and device management.";

pub(super) fn view(s: &State, body: El) -> El {
    let p = &s.preferences;
    let mut invite = col()
        .gap(12.0)
        .child(
            label(
                super::locale::tr(
                    "Invitations work once for five minutes. A new code replaces the previous one.",
                ),
                12.0,
                MUTED,
            )
            .wrap(),
        )
        .child(
            button("Generate invitation", |s, _| {
                s.preferences.device_pending = true;
                s.request_preference("invite", json!({"action":"invite"}));
            })
            .disabled(p.device_pending)
            .opacity(if p.device_pending { 0.5 } else { 1.0 }),
        );
    if let Some((code, at)) = &p.invitation
        && at.elapsed().as_secs() < 300
    {
        invite = invite.child(copy_code(code));
    }
    let instructions = locale::tr(
        "Open Brazap on the other computer and connect to this server. Compare the codes before approving the request here.",
    );
    let connect = col()
        .gap(10.0)
        .child(title(locale::tr("Connect another device"), 14.0))
        .child(label(instructions, 12.0, MUTED).wrap())
        .child(copy_code(s.config.connect.as_deref().unwrap_or_default()));
    let mut body = body
        .child(section("Sync devices", ACCESS))
        .child(target(s, "Connect another device", card(connect)))
        .child(title(locale::tr("Linked devices"), 16.0));
    for id in &p.devices {
        let target = id.clone();
        let current = p.current_device.as_ref() == Some(id);
        let name = p.names.get(id).cloned().unwrap_or_else(|| {
            if current {
                crate::ipc::devices::local_name()
            } else {
                locale::format("Device {id}", &[("id", id.chars().take(8).collect())])
            }
        });
        let mut line = row()
            .w_full()
            .center_y()
            .gap(12.0)
            .child(icon(Page::Appearance.icon(), 18.0).color(if current { MINT } else { MUTED }))
            .child(title(name, 13.0).grow(1.0).min_w(0.0).truncate().help(id));
        line = line.child(if current {
            label(locale::tr("This device"), 12.0, MINT)
        } else {
            secondary("Revoke", move |s| {
                s.preferences.device_pending = true;
                s.request_preference("revoke", json!({"action":"revoke","id":target}));
            })
            .color(DANGER)
            .disabled(p.device_pending)
        });
        body = body.child(card(line).key(format!("linked-{id}")));
    }
    body.child(target(s, "Generate invitation", card(invite)))
}

fn challenge(code: &str) -> El {
    let shown = format!("{}  {}", &code[..5], &code[5..]);
    row()
        .w_full()
        .center()
        .py(14.0)
        .radius(14.0)
        .fill(MINT.alpha(0.07))
        .border(1.0, MINT.alpha(0.16))
        .child(title(shown, 23.0).color(MINT))
}

impl State {
    pub(in crate::ui) fn device_prompt(&self) -> Option<&crate::ipc::devices::Request> {
        if self.config.connect.is_none() || self.offline || self.sync_id.is_some() {
            return None;
        }
        self.snapshot
            .device_requests
            .iter()
            .find(|p| p.code.len() == 10 && p.code.bytes().all(|c| c.is_ascii_hexdigit()))
    }

    fn decide_device(&mut self, code: &str, allow: bool) {
        let Some(r) = self.device_prompt().filter(|r| r.code == code) else {
            return;
        };
        let args = json!({"action":"decide","id":r.id,"code":code,"allow":allow});
        self.preferences.deciding = true;
        self.preferences.decision_error = false;
        self.request_preference("device_decide", args);
    }

    fn start_link(&mut self, invitation: String) {
        if self.linking {
            return;
        }
        self.linking = true;
        self.startup_error = None;
        self.link_code = None;
        let _ = self.tx.send(Command::LinkDevice(invitation));
    }
}

pub(in crate::ui) fn device_modal(s: &State) -> Option<El> {
    let request = s.device_prompt()?;
    let (deny, allow) = (request.code.clone(), request.code.clone());
    let warning = locale::tr(
        "The device name is unverified. Only approve if you started this connection and both codes match.",
    );
    let mut body = col()
        .w_full()
        .max_w(locale::scale(446.0))
        .padding(24.0)
        .gap(14.0)
        .child(title(locale::tr("Device access request"), 19.0).wrap())
        .child(title(&request.name, 16.0).color(MINT).wrap_anywhere())
        .child(label(warning, 13.0, INK).wrap())
        .child(challenge(&request.code))
        .child(label(locale::tr(ACCESS), 12.0, MUTED).wrap());
    if s.preferences.decision_error {
        body = body.child(
            label(
                locale::tr("Could not confirm the request. Check the connection and try again."),
                12.0,
                DANGER,
            )
            .wrap(),
        );
    }
    body = body.child(
        row()
            .w_full()
            .flex_wrap()
            .gap(10.0)
            .child(
                secondary("Deny", move |s| s.decide_device(&deny, false))
                    .focusable(true)
                    .press_on_return()
                    .disabled(s.preferences.deciding),
            )
            .child(
                button("Approve device", move |s, _| s.decide_device(&allow, true))
                    .focusable(true)
                    .press_on_return()
                    .disabled(s.preferences.deciding),
            ),
    );
    Some(
        el().absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .padding(20.0)
            .center()
            .key(format!("device-request-{}", request.code))
            .fill(Color::BLACK.alpha(0.7))
            .role("dialog")
            .label(locale::tr("Device access request"))
            .modal_trap()
            .child(dialog_entrance(
                glass(
                    body.max_h((s.viewport[1] - 40.0).max(180.0))
                        .scroll(ScrollSpec {
                            stick_bottom: false,
                        }),
                )
                .radius(20.0),
            )),
    )
}

pub(in crate::ui) fn link_device(s: &State, id: &str) -> El {
    let mut panel = col()
        .key(if s.link_code.is_some() {
            "link-code"
        } else if s.linking {
            "link-wait"
        } else {
            "link-options"
        })
        .w_full()
        .max_w(450.0)
        .gap(15.0)
        .padding(24.0)
        .child(title(locale::tr("Sync devices"), 22.0))
        .child(title(crate::ipc::devices::local_name(), 15.0).wrap_anywhere())
        .child(label(s.config.connect.as_deref().unwrap_or_default(), 12.0, MINT).wrap_anywhere());
    if s.linking {
        if let Some(code) = &s.link_code {
            panel = panel.child(challenge(code))
                .child(label(locale::tr("Check this code on a linked device and approve the request within two minutes."),13.0,INK).wrap())
                .child(label(locale::format("Or run brazap --approve {code} on the server.",&[("code",code.clone())]),12.0,MUTED).wrap());
        } else {
            panel = panel.child(label(locale::tr("Connecting…"), 13.0, MUTED));
        }
        panel = panel.child(secondary("Cancel", |s| {
            s.linking = false;
            s.link_code = None;
            let _ = s.tx.send(Command::CancelLink);
        }));
    } else {
        if let Some(error) = &s.startup_error {
            panel = panel.child(label(locale::tr(error), 12.0, DANGER).wrap());
        }
        panel = panel.child(label(locale::tr("A linked device can approve this computer. You can also use an invitation from the server."),13.0,INK).wrap())
            .child(button("Request access",|s,_|s.start_link(String::new())))
            .child(secondary("Use an invitation",|s|s.preferences.invitation_open=!s.preferences.invitation_open));
        if s.preferences.invitation_open {
            panel = panel.child(code_input(s, "Invitation code")).child(
                button("Connect to server", |s, _| {
                    s.start_link(s.sync_edit.text.trim().to_owned())
                })
                .disabled(s.sync_edit.text.trim().is_empty()),
            );
        }
        panel = panel.child(secondary("Device code", |s| {
            s.preferences.show_id = !s.preferences.show_id
        }));
        if s.preferences.show_id {
            panel = panel.child(copy_code(id));
        }
    }
    col()
        .w_full()
        .h_full()
        .center()
        .padding(18.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(glass(panel).radius(20.0))
}
