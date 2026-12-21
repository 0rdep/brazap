//! Only the running user unit can replace its own writable executable.
//! A linked desktop supplies a version, never a path, URL, command or checksum.
use super::*;

pub(super) fn managed() -> bool {
    if !cfg!(target_os = "linux") || std::env::var_os("INVOCATION_ID").is_none() {
        return false;
    }
    let Ok(info) = std::process::Command::new("systemctl")
        .args([
            "--user",
            "show",
            "brazap-server.service",
            "-p",
            "MainPID",
            "-p",
            "Restart",
        ])
        .output()
    else {
        return false;
    };
    let properties = String::from_utf8_lossy(&info.stdout);
    let pid = format!("MainPID={}", std::process::id());
    info.status.success()
        && properties.lines().any(|p| p == pid)
        && properties.lines().any(|p| p == "Restart=always")
        && matches!(Install::detect(), Install::Executable(_))
}

impl UpdateState {
    pub(crate) fn for_desktop(mut self, server: bool) -> Self {
        if server {
            // Older clients use this state as their own. Offer a release link,
            // including when a returning desktop is behind the running server.
            self.server_ready = Some(self.status == "ready" && self.ready_for(&self.current));
            self.server_manual = self.manual;
            self.downloaded = false;
            self.manual = true;
            if !self.newer_than(&self.current) {
                self.latest = Some(self.current.clone());
                self.release_url = Some(format!(
                    "https://github.com/{REPO}/releases/tag/v{}",
                    self.current
                ));
            }
        }
        self
    }
}

impl Service {
    pub async fn wait_for_server_update(&self) {
        self.update_restart.notified().await;
    }

    pub(crate) async fn install_server_update(&self, version: &str) -> Result<()> {
        ensure!(
            self.config.server && !self.config.demo,
            "Expected a live server"
        );
        let _guard = self.update_lock.lock().await;
        let settings = self.settings.read().await;
        let channel = settings.update_channel;
        let state = self.updates.read().await.clone();
        ensure!(
            state.channel == channel
                && state.status == "ready"
                && state.ready_for(&state.current)
                && state.latest.as_deref() == Some(version),
            "Server update changed"
        );
        let config = self.config.clone();
        let version = version.to_owned();
        tokio::task::spawn_blocking(move || replace(&config, channel, &version)).await??;
        self.updates.write().await.status = "restarting".into();
        self.changed();
        let restart = self.update_restart.clone();
        // Allow the bridge to deliver the acknowledgement before graceful shutdown.
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(1)).await;
            restart.notify_one();
        });
        Ok(())
    }
}

#[cfg(target_os = "linux")]
fn replace(config: &Config, channel: UpdateChannel, version: &str) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    ensure!(managed(), "This server requires a manual update");
    let install = Install::detect();
    let update = staged(config, &install, channel)?;
    ensure!(update.version == version, "Unexpected server version");
    let Install::Executable(target) = install else {
        anyhow::bail!("Expected a standalone server")
    };
    let mut next =
        tempfile::NamedTempFile::new_in(target.parent().context("Missing server directory")?)?;
    std::io::copy(&mut std::fs::File::open(update.path)?, &mut next)?;
    next.as_file()
        .set_permissions(std::fs::Permissions::from_mode(0o755))?;
    next.as_file().sync_all()?;
    let next = next.into_temp_path();
    ensure!(hash_file(&next)? == update.sha256, "Invalid server update");
    // A minimal server may lack shared libraries required by the release.
    let probe = std::process::Command::new(&next)
        .arg("--version")
        .output()?;
    ensure!(
        probe.status.success()
            && String::from_utf8_lossy(&probe.stdout).trim() == format!("Brazap {version}"),
        "New server failed its startup check"
    );
    next.persist(target)?;
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn replace(_: &Config, _: UpdateChannel, _: &str) -> Result<()> {
    anyhow::bail!("This server requires a manual update")
}
