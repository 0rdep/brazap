use super::{State, locale};
use rune::{AppHandle, Tray, TrayEvent, TrayIcon, TrayItem, TraySpec, Tx};

#[derive(Default)]
pub(super) struct Background {
    pub tray: Option<Tray>,
    language: String,
}

fn menu() -> Vec<TrayItem> {
    vec![
        TrayItem::action("open", locale::tr("Open Brazap")),
        TrayItem::Separator,
        TrayItem::action("quit", locale::tr("Quit Brazap")),
    ]
}

impl Background {
    pub fn attach(&mut self, app: AppHandle<State>, demo: bool) {
        let (width, height, pixels) = super::startup::embedded_pixels(include_bytes!(concat!(
            env!("OUT_DIR"),
            "/tray-logo.rgba"
        )));
        let title = if demo { "Brazap — Demo" } else { "Brazap" };
        let icon = TrayIcon::rgba(width, height, pixels);
        #[cfg(target_os = "macos")]
        let icon = icon.template(true).point_size(20.0, 20.0);
        let spec = TraySpec::new(
            if demo {
                "Brazap.Demo"
            } else {
                "Brazap.Desktop"
            },
            title,
            icon,
        )
        .tooltip(title)
        .menu_on_primary_click(cfg!(target_os = "macos"))
        .menu(menu());
        match Tray::new(spec, move |event| match event {
            TrayEvent::Activate { token: Some(token) } => app.activate(token),
            TrayEvent::Activate { token: None } => app.open(),
            TrayEvent::Menu(id) if id == "open" => app.open(),
            TrayEvent::Menu(id) if id == "quit" => app.quit(),
            _ => {}
        }) {
            Ok(tray) => self.tray = Some(tray),
            Err(rune::TrayError::Unsupported) => {}
            Err(error) => log::warn!("Could not create the system tray icon: {error}"),
        }
    }

    pub fn localize(&mut self, language: &str) {
        if self.language != language {
            self.language = language.into();
            if let Some(tray) = &self.tray {
                tray.set_menu(menu());
            }
        }
    }
}

pub(super) fn close(s: &mut State, _: &mut Tx) {
    s.focused = false;
    let _ = s.tx.send(super::Command::Focused(false));
    s.set_visibility(false);
    s.update_viewing();
    s.composer_focus_at = None;
    s.search_focus_at = None;
    s.close_viewer();
    s.stop_voice();
    if let Some(chat) = &s.selected {
        s.drafts.insert(chat.clone(), s.draft.text.clone());
    }
    if s.snapshot
        .live_call
        .as_ref()
        .is_some_and(|call| !call.ended() && call.phase != "elsewhere")
    {
        s.minimize_call();
    }
}
