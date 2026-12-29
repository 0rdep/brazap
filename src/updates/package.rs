//! Updates of the Debian package. Only root may replace it, so a small helper that the
//! package installs does that part after the system or a terminal asks for the password.
use anyhow::{Context, Result};
use std::{
    path::Path,
    process::{Command, Stdio},
    sync::LazyLock,
    time::{Duration, Instant},
};

pub(super) const BINARY: &str = "/usr/bin/brazap";
const HELPER: &str = "/usr/lib/brazap/install-update";

/// Whether this copy came from a `.deb` that can update itself. Remembered for the whole
/// run: replacing the package changes what the running executable's path resolves to.
pub(super) fn installed() -> bool {
    static INSTALLED: LazyLock<bool> = LazyLock::new(|| {
        cfg!(target_os = "linux")
            && std::env::current_exe().is_ok_and(|exe| exe == Path::new(BINARY))
            && [HELPER, "/usr/bin/apt-get"]
                .iter()
                .all(|file| Path::new(file).is_file())
    });
    *INSTALLED
}

pub(super) enum Outcome {
    Installed,
    /// The user closed the password dialog.
    Dismissed,
    /// Nothing here can ask for a password. This command installs the update.
    Command(String),
}

/// Blocks until the user answers and the package is installed.
pub(super) fn install(deb: &Path, sha256: &str, prompt: &str) -> Result<Outcome> {
    // Without a password agent, pkexec's own fallback would ask in the terminal that
    // happened to start Brazap. Open a visible one instead.
    match Command::new("pkexec")
        .arg("--disable-internal-agent")
        .args([HELPER.as_ref(), deb.as_os_str(), sha256.as_ref()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .output()
    {
        Ok(output) if output.status.success() => return Ok(Outcome::Installed),
        Ok(output) if output.status.code() == Some(126) => return Ok(Outcome::Dismissed),
        Ok(output) => {
            let error = String::from_utf8_lossy(&output.stderr);
            anyhow::ensure!(
                error.contains("No authentication agent"),
                "{}",
                error.trim()
            );
            log::info!("No password agent is running; asking in a terminal");
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).context("Ask for the password"),
    }
    match terminal(deb, sha256, prompt)? {
        Some(0) => Ok(Outcome::Installed),
        Some(code) => anyhow::bail!("The installation in the terminal failed ({code})"),
        None => Ok(Outcome::Command(format!(
            "sudo apt install '{}'",
            deb.to_string_lossy().replace('\'', "'\\''")
        ))),
    }
}

/// Runs the helper with sudo in the user's terminal. `None` when none could be opened.
fn terminal(deb: &Path, sha256: &str, prompt: &str) -> Result<Option<i32>> {
    // Terminals often hand the command to a running instance and exit at once, so the
    // script reports through a file. Leaving a failure on screen lets the user read it.
    const SCRIPT: &str = r#"code=1
trap 'echo "$code" >"$4"' EXIT
trap 'exit 1' HUP INT TERM
echo started >"$4"
printf '%s\n\n' "$5"
sudo "$1" "$2" "$3"
code=$?
[ "$code" = 0 ] || { echo "$code" >"$4"; read -r _; }"#;
    const TERMINALS: [(&str, &[&str]); 7] = [
        ("xdg-terminal-exec", &[]),
        ("x-terminal-emulator", &["-e"]),
        ("ghostty", &["-e"]),
        ("kitty", &[]),
        ("foot", &[]),
        ("alacritty", &["-e"]),
        ("konsole", &["-e"]),
    ];
    let folder = tempfile::tempdir()?;
    for (index, (terminal, flags)) in TERMINALS.into_iter().enumerate() {
        let status = folder.path().join(index.to_string());
        let Ok(mut window) = Command::new(terminal)
            .args(flags)
            .args(["sh", "-c", SCRIPT, "sh", HELPER])
            .args([deb.as_os_str(), sha256.as_ref(), status.as_os_str()])
            .arg(prompt)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        else {
            continue;
        };
        let opened = Instant::now();
        loop {
            std::thread::sleep(Duration::from_millis(200));
            // Read whether it exited first: its last write precedes its exit.
            let exit = window.try_wait()?;
            let report = std::fs::read_to_string(&status).unwrap_or_default();
            if let Ok(code) = report.trim().parse() {
                return Ok(Some(code));
            }
            let started = !report.is_empty();
            let failed = exit.is_some_and(|exit| !exit.success());
            if !started && (failed || opened.elapsed() > Duration::from_secs(15)) {
                break;
            }
            anyhow::ensure!(
                opened.elapsed() < Duration::from_secs(15 * 60),
                "The terminal did not finish the installation"
            );
        }
    }
    Ok(None)
}
