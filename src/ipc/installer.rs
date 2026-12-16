//! Windows installer handoff, including desktops started by older releases.
use anyhow::{Result, ensure};
use std::path::Path;
use windows::{
    Win32::{
        System::RestartManager::{
            CCH_RM_SESSION_KEY, RM_PROCESS_INFO, RmEndSession, RmGetList, RmMainWindow,
            RmOtherWindow, RmRegisterResources, RmShutdown, RmStartSession,
        },
        UI::WindowsAndMessaging::{IDRETRY, MB_ICONWARNING, MB_RETRYCANCEL, MessageBoxW},
    },
    core::{HSTRING, PCWSTR, PWSTR, w},
};

struct Session(u32);

impl Session {
    fn start() -> Result<Self> {
        let mut key = [0u16; CCH_RM_SESSION_KEY as usize + 1];
        let mut handle = 0;
        // SAFETY: both out parameters, including the terminating NUL, fit.
        unsafe { RmStartSession(&mut handle, None, PWSTR(key.as_mut_ptr())).ok()? };
        Ok(Self(handle))
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: this owns the handle returned by RmStartSession.
        unsafe {
            let _ = RmEndSession(self.0);
        }
    }
}

pub(super) fn close_previous(lock: &Path) -> Result<()> {
    let path = HSTRING::from(std::path::absolute(lock)?.as_os_str());
    let lookup = Session::start()?;
    let mut owner = RM_PROCESS_INFO::default();
    let (mut needed, mut count, mut reasons) = (0, 1, 0);
    // SAFETY: path lives through registration. The one-entry buffer matches
    // count. Multiple users of the lock file yield ERROR_MORE_DATA and abort.
    unsafe {
        RmRegisterResources(lookup.0, Some(&[PCWSTR(path.as_ptr())]), None, None).ok()?;
        RmGetList(
            lookup.0,
            &mut needed,
            &mut count,
            Some(&mut owner),
            &mut reasons,
        )
        .ok()?;
    }
    if count == 0 {
        return Ok(());
    }
    ensure!(
        reasons == 0 && [RmMainWindow, RmOtherWindow].contains(&owner.ApplicationType),
        "Cannot identify a single desktop in this session"
    );

    // RmShutdown enumerates resources again. Target only this PID and creation
    // time, never another process that might have since opened the same file.
    // Rune handles session end even in the tray, where WM_CLOSE just hides it.
    let shutdown = Session::start()?;
    // SAFETY: the process record comes from RmGetList. No forced termination.
    unsafe {
        RmRegisterResources(shutdown.0, None, Some(&[owner.Process]), None).ok()?;
        RmShutdown(shutdown.0, 0, None).ok()?;
    }
    Ok(())
}

pub(super) fn retry(language: &str) -> bool {
    let language = match language {
        "brazilianportuguese" => "pt-BR",
        "spanish" => "es",
        _ => "en",
    };
    let text = HSTRING::from(crate::i18n::tr(
        language,
        "Exit Brazap from the system tray, then retry to open the updated version.",
    ));
    // SAFETY: both strings live through the modal prompt, before Rune starts.
    unsafe { MessageBoxW(None, &text, w!("Brazap"), MB_ICONWARNING | MB_RETRYCANCEL) == IDRETRY }
}
