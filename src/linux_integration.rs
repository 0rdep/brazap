//! An AppImage carries its icons and menu entry inside, where launchers, docks and
//! notification servers do not look. Copy them to the user's data folder.
use anyhow::{Context, Result};
use std::{
    io::Write,
    path::{Path, PathBuf},
};

const ENTRY: &str = "applications/brazap.desktop";
/// Marks an entry Brazap wrote and may update. Any other entry belongs to the user.
const MANAGED: &str = "X-Brazap-Managed=true";

/// Does nothing for the `.deb`, which installs these files itself, or a bare executable.
pub fn install_launcher() {
    let Some(image) = crate::updates::appimage() else {
        return;
    };
    let spawned = std::thread::Builder::new()
        .name("launcher entry".into())
        .spawn(move || {
            if let Err(error) = install(&image) {
                log::warn!("Could not add Brazap to the applications menu: {error:#}");
            }
        });
    if let Err(error) = spawned {
        log::warn!("Could not add Brazap to the applications menu: {error}");
    }
}

fn install(image: &Path) -> Result<()> {
    let bundled = std::env::current_exe()?
        .parent()
        .and_then(Path::parent)
        .context("Missing AppImage files")?
        .join("share");
    let data = directories::BaseDirs::new()
        .context("Could not locate the user's data folder")?
        .data_dir()
        .to_owned();

    let icons = Path::new("icons/hicolor");
    for size in std::fs::read_dir(bundled.join(icons))? {
        let icon = icons.join(size?.file_name()).join("apps/brazap.png");
        if let Ok(bytes) = std::fs::read(bundled.join(&icon)) {
            write_changed(&data.join(&icon), &bytes)?;
        }
    }

    let entry = data.join(ENTRY);
    match std::fs::read_to_string(&entry) {
        Ok(current) if !current.lines().any(|line| line == MANAGED) => return Ok(()),
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
        Err(_) if system_entry() => return Ok(()),
        _ => {}
    }
    let image = image.to_str().context("Unsupported AppImage path")?;
    let mut text = String::new();
    for line in std::fs::read_to_string(bundled.join(ENTRY))?.lines() {
        if line.starts_with("Exec=") {
            // TryExec hides the entry once the AppImage is deleted.
            text += &format!("TryExec={}\nExec={}\n", escape(image), exec(image));
        } else {
            text += line;
            text.push('\n');
        }
    }
    text += MANAGED;
    text.push('\n');
    write_changed(&entry, text.as_bytes())
}

/// Whether a system package already provides the menu entry.
fn system_entry() -> bool {
    let dirs = std::env::var_os("XDG_DATA_DIRS")
        .filter(|dirs| !dirs.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    let mount = std::env::var_os("APPDIR").map(PathBuf::from);
    std::env::split_paths(&dirs)
        .filter(|dir| mount.as_ref().is_none_or(|mount| !dir.starts_with(mount)))
        .any(|dir| dir.join(ENTRY).is_file())
}

/// The escaping every string value in a desktop entry needs.
fn escape(value: &str) -> String {
    value.replace('\\', "\\\\").replace('\n', "\\n")
}

/// A quoted `Exec` argument: shell-like escapes, `%%` for field codes, then `escape`.
fn exec(path: &str) -> String {
    let mut quoted = String::from("\"");
    for c in path.chars() {
        match c {
            '"' | '`' | '$' | '\\' => quoted.extend(['\\', c]),
            '%' => quoted.push_str("%%"),
            _ => quoted.push(c),
        }
    }
    quoted.push('"');
    escape(&quoted)
}

fn write_changed(path: &Path, bytes: &[u8]) -> Result<()> {
    if std::fs::read(path).is_ok_and(|current| current == bytes) {
        return Ok(());
    }
    let dir = path.parent().context("Missing folder")?;
    std::fs::create_dir_all(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(bytes)?;
    file.persist(path)?;
    Ok(())
}
