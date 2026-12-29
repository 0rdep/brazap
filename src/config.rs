use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use directories::ProjectDirs;

#[derive(Clone, Debug)]
pub struct Config {
    pub data_dir: PathBuf,
    /// Dedicated service, managed by the host rather than the desktop updater.
    pub server: bool,
    /// WSS or SSH destination for a client-only profile. Never open a local archive.
    pub connect: Option<String>,
    /// Desktop-only routing preference, outside per-server caches.
    pub desktop_route: PathBuf,
    pub demo: bool,
    /// `BRAZAP_DEMO_DENSITY=compact` selects the compact layout as the initial
    /// demo default. A density saved in Settings → Appearance overrides it.
    pub demo_density: bool,
    /// `BRAZAP_MCP` override for the MCP server of the service started by this
    /// process. `None` follows the saved setting (Settings → MCP), which is off
    /// by default.
    pub mcp: Option<bool>,
    pub mcp_port: u16,
    pub mcp_origin: Option<String>,
}

/// Parse `BRAZAP_MCP`. Unset or empty follows the saved setting.
pub fn parse_mcp_override(value: Option<&std::ffi::OsStr>) -> Result<Option<bool>> {
    let Some(value) = value else {
        return Ok(None);
    };
    let value = value.to_string_lossy();
    Ok(match value.trim().to_ascii_lowercase().as_str() {
        "" => None,
        "1" | "true" | "on" | "yes" => Some(true),
        "0" | "false" | "off" | "no" => Some(false),
        _ => bail!("BRAZAP_MCP must be 1/true/on or 0/false/off, not {value:?}"),
    })
}

impl Config {
    pub fn load() -> Result<Self> {
        let data_dir = match std::env::var_os("BRAZAP_DATA_DIR") {
            Some(path) => PathBuf::from(path),
            None => ProjectDirs::from("app", "Brazap", "Brazap")
                .context("Could not locate the application data directory")?
                .data_local_dir()
                .to_owned(),
        };
        std::fs::create_dir_all(&data_dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&data_dir, std::fs::Permissions::from_mode(0o700))?;
        }
        let demo_density = std::env::var("BRAZAP_DEMO_DENSITY")
            .map(|value| value.trim().eq_ignore_ascii_case("compact"))
            .unwrap_or(false);
        Ok(Self {
            desktop_route: data_dir.join("desktop-mode.json"),
            data_dir,
            mcp_origin: None,
            server: false,
            connect: None,
            demo: false,
            demo_density,
            mcp: parse_mcp_override(std::env::var_os("BRAZAP_MCP").as_deref())?,
            mcp_port: match std::env::var_os("BRAZAP_MCP_PORT") {
                None => crate::mcp_http::DEFAULT_PORT,
                Some(port) => port
                    .to_string_lossy()
                    .parse::<std::num::NonZeroU16>()
                    .context("BRAZAP_MCP_PORT must be between 1 and 65535")?
                    .get(),
            },
        })
    }

    pub fn wss_address(value: &str) -> Result<String> {
        let address = value.trim().trim_end_matches('/');
        let authority = address
            .strip_prefix("wss://")
            .or_else(|| address.strip_prefix("https://"))
            .unwrap_or(address);
        let parsed = authority
            .parse::<axum::http::uri::Authority>()
            .context("Invalid server address")?;
        anyhow::ensure!(
            !authority.contains('@')
                && !parsed.host().is_empty()
                && (parsed.host() == authority || parsed.port_u16().is_some_and(|port| port != 0)),
            "Use wss://HOST[:PORT]"
        );
        Ok(format!("wss://{}", authority.to_ascii_lowercase()))
    }

    pub fn saved_server(&self) -> Result<Option<String>> {
        match std::fs::read(&self.desktop_route) {
            Ok(bytes) => serde_json::from_slice::<Option<String>>(&bytes)?
                .as_deref()
                .map(Self::wss_address)
                .transpose(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    #[cfg(feature = "desktop")]
    pub fn switch_desktop(&self, server: Option<&str>) -> Result<bool> {
        let server = server.map(Self::wss_address).transpose()?;
        let mut file = tempfile::NamedTempFile::new_in(
            self.desktop_route.parent().context("Missing profile")?,
        )?;
        serde_json::to_writer(&mut file, &server)?;
        file.as_file().sync_all()?;
        file.persist(&self.desktop_route)?;
        if self.connect == server {
            return Ok(false);
        }
        // Do not replay one-shot flags, chat links, or a previous --connect.
        let mut child = std::process::Command::new(std::env::current_exe()?);
        if self.demo {
            child.arg("--demo");
        }
        let args: Vec<_> = std::env::args_os().collect();
        if let Some(pair) = args.windows(2).find(|pair| pair[0] == "--data-dir") {
            child.args(pair);
        }
        child.spawn()?;
        Ok(true)
    }

    /// The density an unsaved profile starts with: a demo can preview compact
    /// through `BRAZAP_DEMO_DENSITY=compact`. Regular profiles start normal.
    pub fn compact_demo(&self) -> bool {
        self.demo && self.demo_density
    }

    pub fn database(&self) -> PathBuf {
        self.data_dir.join("brazap.db")
    }

    pub fn mcp_base(&self) -> String {
        self.mcp_origin
            .clone()
            .unwrap_or_else(|| format!("http://127.0.0.1:{}", self.mcp_port))
    }
    pub fn logs_dir(&self) -> PathBuf {
        self.data_dir.join("logs")
    }
    pub fn cache_dir(&self) -> PathBuf {
        self.data_dir.join("cache")
    }

    /// Keeps temporary files, such as decoded audio and videos being played, on
    /// disk beside the profile. `/tmp` is often a small in-memory filesystem with
    /// a per-user quota shared with every other app. An explicit `TMPDIR` wins.
    ///
    /// The caller must hold the profile's lease for `role`: whatever a previous
    /// run left in that role's folder is deleted.
    #[cfg(target_os = "linux")]
    pub fn use_disk_temp(&self, role: &str) {
        if std::env::var_os("TMPDIR").is_some_and(|dir| !dir.is_empty()) {
            return;
        }
        let prepare = || -> Result<PathBuf> {
            let dir = std::path::absolute(self.cache_dir())?
                .join("temp")
                .join(role);
            match std::fs::remove_dir_all(&dir) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    return Err(error.into());
                }
                _ => {}
            }
            std::fs::create_dir_all(&dir)?;
            Ok(dir)
        };
        match prepare() {
            Ok(dir) => {
                let _ = tempfile::env::override_temp_dir(&dir);
            }
            Err(error) => {
                log::warn!("Could not prepare the temporary folder; using the system's: {error:#}")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::parse_mcp_override;
    use std::ffi::OsStr;

    #[test]
    fn mcp_override_is_unset_by_default() {
        assert_eq!(parse_mcp_override(None).unwrap(), None);
        assert_eq!(parse_mcp_override(Some(OsStr::new(" "))).unwrap(), None);
    }

    #[test]
    fn mcp_override_accepts_on_and_off_values() {
        for value in ["1", "true", "ON", "yes"] {
            assert_eq!(
                parse_mcp_override(Some(OsStr::new(value))).unwrap(),
                Some(true)
            );
        }
        for value in ["0", "false", "Off", "no"] {
            assert_eq!(
                parse_mcp_override(Some(OsStr::new(value))).unwrap(),
                Some(false)
            );
        }
        assert!(parse_mcp_override(Some(OsStr::new("maybe"))).is_err());
    }
}
