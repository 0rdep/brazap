#[cfg(feature = "desktop")]
pub(crate) mod desktop;
mod package;
mod server;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::Mutex,
    time::Duration,
};

use crate::{config::Config, service::Service};
const REPO: &str = "0rdep/brazap";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdateChannel {
    Main,
    Dev,
}
impl Default for UpdateChannel {
    fn default() -> Self {
        if env!("CARGO_PKG_VERSION_PRE").starts_with("dev.") {
            Self::Dev
        } else {
            Self::Main
        }
    }
}

impl UpdateChannel {
    fn accepts(self, version: &semver::Version) -> bool {
        match self {
            Self::Main => version.pre.is_empty(),
            Self::Dev => version
                .pre
                .as_str()
                .strip_prefix("dev.")
                .is_some_and(|number| {
                    !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
                }),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateState {
    #[serde(default)]
    pub channel: UpdateChannel,
    pub status: String,
    pub current: String,
    pub latest: Option<String>,
    pub release_url: Option<String>,
    pub notes: Option<String>,
    pub error: Option<String>,
    pub downloaded: bool,
    /// This copy is updated outside Brazap (a system package, or a location Brazap
    /// cannot write), so a newer release is offered from its release page instead.
    #[serde(default)]
    pub manual: bool,
    /// Present only on server snapshots that support independent desktop updates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_ready: Option<bool>,
    #[serde(default)]
    pub server_manual: bool,
}
impl UpdateState {
    fn idle(channel: UpdateChannel) -> Self {
        Self {
            channel,
            ..Default::default()
        }
    }

    pub fn newer_than(&self, current: &str) -> bool {
        self.latest
            .as_deref()
            .and_then(|v| semver::Version::parse(v).ok())
            .zip(semver::Version::parse(current).ok())
            .is_some_and(|(latest, current)| self.channel.accepts(&latest) && latest > current)
    }

    pub fn ready_for(&self, current: &str) -> bool {
        self.downloaded && self.newer_than(current)
    }
}
impl Default for UpdateState {
    fn default() -> Self {
        Self {
            channel: UpdateChannel::default(),
            status: "idle".into(),
            current: env!("CARGO_PKG_VERSION").into(),
            latest: None,
            release_url: None,
            notes: None,
            error: None,
            downloaded: false,
            manual: false,
            server_ready: None,
            server_manual: false,
        }
    }
}
#[derive(Clone, Deserialize)]
struct Release {
    tag_name: String,
    html_url: String,
    body: Option<String>,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}
#[derive(Clone, Deserialize)]
struct Asset {
    state: String,
    name: String,
    browser_download_url: String,
}
/// Parsed GitHub answers and their ETags, keyed by full URL. Memory only.
#[derive(Default)]
pub(crate) struct ReleaseCache(HashMap<String, (Option<String>, Vec<Release>)>);

impl ReleaseCache {
    /// The releases at `url`, or `None` when GitHub answers 404.
    fn fetch(
        &mut self,
        a: &ureq::Agent,
        url: &str,
        parse: impl FnOnce(&str) -> serde_json::Result<Vec<Release>>,
    ) -> Result<Option<&[Release]>> {
        let mut request = a.get(url).header("User-Agent", "Brazap-updater");
        if let Some((Some(etag), _)) = self.0.get(url) {
            request = request.header("If-None-Match", etag);
        }
        let mut response = match request.call() {
            Err(ureq::Error::StatusCode(404)) => return Ok(None),
            response => response?,
        };
        // ureq returns 304 as a success with an empty body.
        if response.status() != 304 {
            let etag = response
                .headers()
                .get("ETag")
                .and_then(|etag| etag.to_str().ok())
                .map(str::to_owned);
            let releases = parse(&response.body_mut().read_to_string()?)?;
            self.0.insert(url.to_owned(), (etag, releases));
        }
        let (_, releases) = self.0.get(url).context("Unexpected release answer")?;
        Ok(Some(releases))
    }
}

#[derive(Serialize, Deserialize)]
struct Staged {
    version: String,
    path: PathBuf,
    sha256: String,
    // The per-user setup and the executable it installs are separate assets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    installed_sha256: Option<String>,
}

/// How this copy of Brazap was installed. It decides which release asset updates it
/// and how that download replaces it.
#[derive(Clone, Debug)]
enum Install {
    /// A standalone executable, including the Windows installer's per-user copy.
    Executable(PathBuf),
    /// A macOS `.app` bundle, replaced as a whole.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    Bundle(PathBuf),
    /// A Linux AppImage file, replaced in place.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    AppImage(PathBuf),
    /// The Debian package, replaced by a root helper after a password prompt.
    Package,
    /// Another system package, or a location Brazap cannot write (such as an app that macOS
    /// runs from a read-only translocated copy). The user installs updates.
    External,
}

impl Install {
    fn detect() -> Self {
        #[cfg(target_os = "linux")]
        if let Some(image) = appimage() {
            return if writable(image.parent()) {
                Self::AppImage(image)
            } else {
                Self::External
            };
        }
        let Ok(exe) = std::env::current_exe() else {
            return Self::External;
        };
        #[cfg(target_os = "macos")]
        if let Some(bundle) = exe.canonicalize().ok().and_then(|exe| app_bundle(&exe)) {
            return if writable(bundle.parent()) {
                Self::Bundle(bundle)
            } else {
                Self::External
            };
        }
        if package::installed() {
            return Self::Package;
        }
        // Anything else there belongs to the package manager, even when Brazap runs
        // with permission to write to it.
        if cfg!(target_os = "linux") && exe.starts_with("/usr") && !exe.starts_with("/usr/local") {
            return Self::External;
        }
        if writable(exe.parent()) {
            Self::Executable(exe)
        } else {
            Self::External
        }
    }
}

/// The AppImage file running this process. The AppImage runtime sets `APPIMAGE` and
/// mounts the image at `APPDIR`; children inherit both, so the executable must also be
/// inside that mount for the file to be this app's.
#[cfg(target_os = "linux")]
pub(crate) fn appimage() -> Option<PathBuf> {
    let image = PathBuf::from(std::env::var_os("APPIMAGE")?);
    let mount = PathBuf::from(std::env::var_os("APPDIR")?)
        .canonicalize()
        .ok()?;
    let exe = std::env::current_exe().ok()?;
    (image.is_absolute() && image.is_file() && exe.starts_with(mount)).then_some(image)
}

/// `/Applications/Brazap.app` for `/Applications/Brazap.app/Contents/MacOS/brazap`.
#[cfg(target_os = "macos")]
fn app_bundle(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let bundle = contents.parent()?;
    (macos.file_name()? == "MacOS"
        && contents.file_name()? == "Contents"
        && bundle.extension()? == "app")
        .then(|| bundle.to_owned())
}

fn writable(dir: Option<&Path>) -> bool {
    let Some(dir) = dir else {
        return false;
    };
    // A per-process name could collide with another check or a stale probe.
    match tempfile::Builder::new()
        .prefix(".brazap-update-")
        .tempfile_in(dir)
    {
        Ok(_) => true,
        Err(error) => {
            log::warn!("Cannot stage an update in {}: {error}", dir.display());
            false
        }
    }
}

/// The path that starts this copy of Brazap again, such as for an agent's MCP
/// configuration. An AppImage runs from a temporary mount, so that is the AppImage.
pub fn launcher() -> PathBuf {
    #[cfg(target_os = "linux")]
    if let Some(image) = appimage() {
        return image;
    }
    std::env::current_exe().unwrap_or_else(|_| "brazap".into())
}

fn release_platform() -> Option<&'static str> {
    let platform = if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        "windows-x86_64"
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "macos-aarch64"
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        "linux-x86_64"
    } else {
        return None;
    };
    Some(platform)
}

impl Release {
    fn uploaded(&self, name: &str) -> Option<&Asset> {
        self.assets
            .iter()
            .find(|asset| asset.name == name && asset.state == "uploaded")
    }

    fn manifest(&self, platform: &str) -> Option<&Asset> {
        // A platform manifest is published last, after all its packages. Older
        // releases only have the combined checksum file.
        if self.assets.iter().any(|a| a.name.starts_with("checksums-")) {
            self.uploaded(&format!("checksums-{platform}.sha256"))
        } else {
            self.uploaded("checksums.sha256")
        }
    }
}

/// The release asset that updates this installation. Keep in sync with the release
/// workflow and docs/RELEASING.md. Older releases look for the bare executables, so
/// those names must stay published.
fn asset_name(install: &Install) -> Option<String> {
    let platform = release_platform()?;
    Some(match install {
        Install::Executable(_) if cfg!(target_os = "windows") => format!("brazap-{platform}.exe"),
        Install::Executable(_) => format!("brazap-{platform}"),
        Install::Bundle(_) => format!("brazap-{platform}.app.zip"),
        Install::AppImage(_) => format!("brazap-{platform}.AppImage"),
        Install::Package => format!("brazap-{platform}.deb"),
        Install::External => return None,
    })
}
// A Windows desktop can repair an unwritable installation using the release's
// per-user Inno installer. Demo profiles must never install a real application.
const WINDOWS_SETUP: &str = "brazap-windows-x86_64-setup.exe";

fn windows_repair(config: &Config) -> bool {
    cfg!(all(target_os = "windows", target_arch = "x86_64")) && !config.demo && !config.server
}

fn update_asset(config: &Config, install: &Install) -> Option<String> {
    if windows_repair(config)
        && (matches!(install, Install::External)
            || config.cache_dir().join("updates/repair").is_file())
    {
        return Some(WINDOWS_SETUP.into());
    }
    asset_name(install)
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(90)))
        .build()
        .into()
}
fn checked_url(url: &str) -> Result<()> {
    ensure!(
        url.starts_with(&format!("https://github.com/{REPO}/releases/download/")),
        "Unexpected update asset location"
    );
    Ok(())
}
fn hash_file(path: &Path) -> Result<String> {
    let mut f = std::fs::File::open(path)?;
    let mut hash = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    Ok(format!("{:x}", hash.finalize()))
}

fn staged(config: &Config, install: &Install, channel: UpdateChannel) -> Result<Staged> {
    let dir = config.cache_dir().join("updates");
    let mut staged: Staged = serde_json::from_slice(&std::fs::read(dir.join("staged.json"))?)?;
    let version = semver::Version::parse(&staged.version)?;
    ensure!(channel.accepts(&version), "Update is for another channel");
    ensure!(
        version > semver::Version::parse(env!("CARGO_PKG_VERSION"))?,
        "Update is not newer than this version"
    );
    staged.path = staged.path.canonicalize()?;
    ensure!(
        staged.path.starts_with(dir.canonicalize()?),
        "Update is outside its staging directory"
    );
    // A download for another kind of installation (say, a bare executable staged before
    // Brazap moved into an app bundle) cannot update this one.
    let name = staged.path.file_name().context("Missing update filename")?;
    let matches =
        |asset: &str| name == std::ffi::OsStr::new(&format!("{}-{asset}", staged.version));
    // A write probe may change between staging and restart. Keep using a
    // verified Windows package offline unless replacement already failed.
    let valid = if windows_repair(config) {
        matches(WINDOWS_SETUP)
            || (!dir.join("repair").is_file() && matches("brazap-windows-x86_64.exe"))
    } else {
        asset_name(install).as_deref().is_some_and(matches)
    };
    ensure!(valid, "Staged update is for another kind of installation");
    ensure!(
        hash_file(&staged.path)? == staged.sha256,
        "Staged update failed its SHA-256 check"
    );
    Ok(staged)
}

/// Downloaded installers pile up in the cache, roughly 100 MiB per release.
/// Keep only the verified update that is still waiting to be installed.
fn prune_downloads(folder: &Path, keep: Option<&std::ffi::OsStr>) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let text = name.to_string_lossy();
        // Staged downloads are named `<version>-brazap-<platform>[.<kind>]`.
        if (text.contains("-brazap-") || text.ends_with(".partial")) && Some(&*name) != keep {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

pub(crate) fn restored(config: &Config, channel: UpdateChannel) -> UpdateState {
    let folder = config.cache_dir().join("updates");
    let current = if config.server && !server::managed() {
        return UpdateState::idle(channel);
    } else {
        staged(config, &Install::detect(), channel)
    };
    prune_downloads(
        &folder,
        current
            .as_ref()
            .ok()
            .and_then(|staged| staged.path.file_name()),
    );
    match current {
        Ok(staged) => UpdateState {
            status: "ready".into(),
            release_url: Some(format!(
                "https://github.com/{REPO}/releases/tag/v{}",
                staged.version
            )),
            latest: Some(staged.version),
            downloaded: true,
            ..UpdateState::idle(channel)
        },
        Err(_) => UpdateState::idle(channel),
    }
}

fn latest_release(
    cache: &mut ReleaseCache,
    a: &ureq::Agent,
    channel: UpdateChannel,
    platform: &str,
    asset: &str,
) -> Result<Option<(semver::Version, Release)>> {
    let url = format!("https://api.github.com/repos/{REPO}/releases");
    let eligible = |release: &Release| {
        let version = semver::Version::parse(release.tag_name.strip_prefix('v')?).ok()?;
        (!release.draft
            && release.prerelease == (channel == UpdateChannel::Dev)
            && channel.accepts(&version)
            && release.uploaded(asset).is_some()
            && release.manifest(platform).is_some())
        .then(|| (version, release.clone()))
    };
    if channel == UpdateChannel::Main {
        let latest = cache.fetch(a, &format!("{url}/latest"), |body| {
            serde_json::from_str(body).map(|release| vec![release])
        })?;
        let Some(latest) = latest else {
            return Ok(None);
        };
        if let Some(ready) = latest.iter().find_map(eligible) {
            return Ok(Some(ready));
        }
        // Another platform may have shipped first. Look for the previous
        // complete release for this installation, just like the dev channel.
    }
    // GitHub sorts the list by creation date, which can differ from SemVer order.
    let mut latest = None;
    for page in 1.. {
        let url = format!("{url}?per_page=100&page={page}");
        let Some(releases) = cache.fetch(a, &url, |body| serde_json::from_str(body))? else {
            break;
        };
        let last = releases.len() < 100;
        for (version, release) in releases.iter().filter_map(eligible) {
            if latest
                .as_ref()
                .is_none_or(|(current, _)| &version > current)
            {
                latest = Some((version, release));
            }
        }
        if last {
            break;
        }
    }
    Ok(latest)
}

fn check(
    config: &Config,
    cache: &Mutex<ReleaseCache>,
    channel: UpdateChannel,
    download: bool,
    mut progress: impl FnMut(UpdateState),
) -> Result<UpdateState> {
    // Once an update is ready, keep it available offline while on its channel.
    let cached = restored(config, channel);
    if cached.ready_for(env!("CARGO_PKG_VERSION")) {
        return Ok(cached);
    }
    let a = agent();
    let Some(platform) = release_platform() else {
        return Ok(UpdateState::idle(channel));
    };
    let automatic = update_asset(config, &Install::detect());
    let asset = automatic.clone().unwrap_or_else(|| {
        let suffix = match platform {
            "windows-x86_64" => "-setup.exe",
            "macos-aarch64" => ".dmg",
            _ => ".deb",
        };
        format!("brazap-{platform}{suffix}")
    });
    let latest = latest_release(
        &mut cache.lock().unwrap_or_else(|e| e.into_inner()),
        &a,
        channel,
        platform,
        &asset,
    )?;
    let Some((version, release)) = latest else {
        return Ok(UpdateState {
            status: "unpublished".into(),
            ..UpdateState::idle(channel)
        });
    };
    let current = semver::Version::parse(env!("CARGO_PKG_VERSION"))?;
    let mut state = UpdateState {
        status: "up_to_date".into(),
        latest: Some(version.to_string()),
        release_url: Some(release.html_url.clone()),
        notes: release.body.clone(),
        ..UpdateState::idle(channel)
    };
    if version <= current {
        return Ok(state);
    }
    let binary = release
        .uploaded(&asset)
        .context("Missing release download")?;
    let sums = release
        .manifest(platform)
        .context("Missing release checksums")?;
    checked_url(&binary.browser_download_url)?;
    checked_url(&sums.browser_download_url)?;
    let sums = a
        .get(&sums.browser_download_url)
        .header("User-Agent", "Brazap-updater")
        .call()?
        .body_mut()
        .read_to_string()?;
    let checksum = |file: &str| -> Result<String> {
        let hash = sums
            .lines()
            .find_map(|line| {
                let mut p = line.split_whitespace();
                let digest = p.next()?;
                let name = p.next()?.trim_start_matches('*');
                (name == file).then(|| digest.to_lowercase())
            })
            .with_context(|| format!("No checksum for {file}"))?;
        ensure!(
            hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()),
            "Invalid release checksum"
        );
        Ok(hash)
    };
    let expected = checksum(&asset)?;
    let installed_sha256 = (asset == WINDOWS_SETUP)
        .then(|| checksum("brazap-windows-x86_64.exe"))
        .transpose()?;
    state.status = "available".into();
    if automatic.is_none() || (config.server && !server::managed()) {
        state.manual = true;
        return Ok(state);
    }
    if !download {
        return Ok(state);
    }
    state.status = "downloading".into();
    progress(state.clone());
    let folder = config.cache_dir().join("updates");
    std::fs::create_dir_all(&folder)?;
    let target = folder.join(format!("{version}-{asset}"));
    if !target.exists() || hash_file(&target)? != expected {
        let partial = folder.join(format!("{version}-{asset}.partial"));
        let outcome = (|| -> Result<()> {
            let mut response = a
                .get(&binary.browser_download_url)
                .header("User-Agent", "Brazap-updater")
                .call()?;
            let mut input = response.body_mut().as_reader().take(256 * 1024 * 1024 + 1);
            let mut output = std::fs::File::create(&partial)?;
            let mut hash = Sha256::new();
            let mut total = 0;
            let mut buf = [0u8; 65536];
            loop {
                let n = input.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                total += n;
                ensure!(total <= 256 * 1024 * 1024, "Update exceeds download limit");
                output.write_all(&buf[..n])?;
                hash.update(&buf[..n]);
            }
            output.sync_all()?;
            ensure!(
                format!("{:x}", hash.finalize()) == expected,
                "Downloaded update failed its SHA-256 check"
            );
            if target.exists() {
                std::fs::remove_file(&target)?;
            }
            std::fs::rename(&partial, &target)?;
            Ok(())
        })();
        if outcome.is_err() {
            let _ = std::fs::remove_file(&partial);
        }
        outcome?;
    }
    let target_name = target.file_name().map(std::ffi::OsStr::to_os_string);
    std::fs::write(
        folder.join("staged.json"),
        serde_json::to_vec(&Staged {
            version: version.to_string(),
            path: target,
            sha256: expected,
            installed_sha256,
        })?,
    )?;
    prune_downloads(&folder, target_name.as_deref());
    state.status = "ready".into();
    state.downloaded = true;
    Ok(state)
}

impl Service {
    pub(crate) fn initial_update_state(&self, channel: UpdateChannel) -> UpdateState {
        if self.config.demo && std::env::var("BRAZAP_DEMO_UPDATE").as_deref() != Ok("check") {
            crate::demo::updates(channel)
        } else {
            UpdateState::idle(channel)
        }
    }

    pub(crate) fn spawn_update_checker(self: &std::sync::Arc<Self>) {
        let service = std::sync::Arc::downgrade(self);
        let channel_changed = self.update_channel_changed.clone();
        tokio::spawn(async move {
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(15)) => {},
                _ = channel_changed.notified() => {},
            }
            loop {
                let Some(service) = service.upgrade() else {
                    break;
                };
                if service.stopping.load(std::sync::atomic::Ordering::Relaxed) {
                    break;
                }
                // A verified staged update stays until install, which hashes it
                // again; re-hashing ~100 MB every five minutes only costs disk.
                let staged = {
                    let state = service.updates.read().await;
                    state.status == "ready" && state.downloaded
                };
                if !staged && let Err(error) = service.check_updates(true, true).await {
                    log::debug!("Background update check: {error:#}");
                }
                drop(service);
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(5 * 60)) => {},
                    _ = channel_changed.notified() => {},
                }
            }
        });
    }

    pub async fn check_updates(&self, download: bool, background: bool) -> Result<UpdateState> {
        if self.config.demo && std::env::var("BRAZAP_DEMO_UPDATE").as_deref() != Ok("check") {
            return Ok(self.updates.read().await.clone());
        }
        let _guard = self.update_lock.lock().await;
        let channel = {
            let settings = self.settings.read().await;
            let mut state = self.updates.write().await;
            if state.channel == settings.update_channel
                && state.ready_for(env!("CARGO_PKG_VERSION"))
            {
                return Ok(state.clone());
            }
            if !background {
                state.status = "checking".into();
                self.changed();
            }
            settings.update_channel
        };
        let config = self.config.clone();
        let cache = self.release_cache.clone();
        let (send, mut receive) = tokio::sync::mpsc::unbounded_channel();
        let mut job = tokio::task::spawn_blocking(move || {
            check(&config, &cache, channel, download, |state| {
                let _ = send.send(state);
            })
        });
        let result = loop {
            tokio::select! {
                result = &mut job => break result.context("Update worker failed").and_then(|result| result),
                Some(state) = receive.recv() => {
                    let settings = self.settings.read().await;
                    if settings.update_channel == channel {
                        *self.updates.write().await = state;
                        self.changed();
                    }
                }
            }
        };
        let settings = self.settings.read().await;
        if settings.update_channel != channel {
            // A check can finish after a channel change. Its result does not
            // belong in the new channel's sidebar.
            return Ok(self.updates.read().await.clone());
        }
        let mut published = self.updates.write().await;
        let state = match &result {
            Ok(state) => state.clone(),
            Err(e) => UpdateState {
                status: "error".into(),
                downloaded: false,
                error: Some(e.to_string()),
                ..published.clone()
            },
        };
        // A final state always differs from "checking" and "downloading", so
        // only a check that found nothing new stays silent.
        if *published != state {
            *published = state;
            self.changed();
        }
        result
    }
}

/// Whether installing an update asks for a password first, which blocks [`install`]
/// until the user answers.
#[cfg(feature = "desktop")]
pub(crate) fn asks_password() -> bool {
    package::installed()
}

/// What [`install`] did with the staged update.
#[derive(Debug, PartialEq)]
pub enum Installing {
    /// This app must exit; the new version opens when it does.
    Restarting,
    /// The user closed the password prompt.
    Dismissed,
    /// Brazap could not ask for a password. The user can run this command.
    Command(String),
}

/// Stage a separate process to replace the installation only after this UI exits.
/// `prompt` explains the password when a terminal has to ask for it.
pub fn install(
    config: &Config,
    channel: UpdateChannel,
    expected: Option<&str>,
    prompt: &str,
) -> Result<Installing> {
    let install = Install::detect();
    let staged = staged(config, &install, channel)?;
    ensure!(
        expected.is_none_or(|version| version == staged.version),
        "Desktop update changed"
    );
    if matches!(install, Install::Package) {
        match package::install(&staged.path, &staged.sha256, prompt)? {
            package::Outcome::Installed => {}
            package::Outcome::Dismissed => return Ok(Installing::Dismissed),
            package::Outcome::Command(command) => return Ok(Installing::Command(command)),
        }
    }
    install_staged(config, staged, install)?;
    Ok(Installing::Restarting)
}

#[cfg(feature = "desktop")]
pub(crate) fn activate_after_install(config: &Config) -> bool {
    if std::env::args_os()
        .any(|arg| arg == "--after-update" || arg.to_string_lossy().starts_with("--after-install="))
    {
        return true;
    }
    // Older updaters pass the data directory but no restart flag. The first
    // launch still has the matching download, pruned by restored() at startup.
    if !std::env::args_os().any(|arg| arg == "--data-dir") {
        return false;
    }
    let folder = config.cache_dir().join("updates");
    std::fs::read(folder.join("staged.json"))
        .ok()
        .and_then(|data| serde_json::from_slice::<Staged>(&data).ok())
        .is_some_and(|staged| {
            staged.version == env!("CARGO_PKG_VERSION")
                && staged
                    .path
                    .file_name()
                    .is_some_and(|name| folder.join(name).is_file())
        })
}

/// A fresh desktop launch applies an already verified update before mounting UI.
/// CLI/MCP invocations and launches attached to a running service do not apply it.
pub fn install_pending(config: &Config) -> Result<bool> {
    if cfg!(windows) && std::env::args_os().any(|a| a == "--update-failed") {
        // The helper restored the previous desktop. Allow a normal startup
        // before offering another attempt, even when the installer is cached.
        return Ok(false);
    }
    if !config.cache_dir().join("updates/staged.json").is_file() {
        return Ok(false);
    }
    let channel = if config.connect.is_some() {
        let cached = crate::settings::DesktopSettings::load(config)?
            .context("Missing last server channel")?
            .channel;
        // Check for a channel switch during our absence, but leave the
        // verified installation usable on a genuinely offline launch.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(4), async {
                let remote = crate::ipc::Remote::load(config)?;
                let info = remote
                    .request("brazap/server", serde_json::json!({}))
                    .await?;
                Ok::<_, anyhow::Error>(serde_json::from_value::<UpdateChannel>(
                    info["channel"].clone(),
                )?)
            })
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or(cached)
        })
    } else if !config.database().is_file() {
        return Ok(false);
    } else {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(async {
                let archive = crate::storage::Archive::open(&config.database()).await?;
                Ok::<_, anyhow::Error>(archive.app_settings().await?.update_channel)
            })?
    };
    let install = Install::detect();
    if matches!(install, Install::Package) {
        // Never greet the user with a password prompt. The sidebar offers the update.
        return Ok(false);
    }
    let Ok(staged) = staged(config, &install, channel) else {
        return Ok(false);
    };
    install_staged(config, staged, install)?;
    Ok(true)
}

fn install_staged(config: &Config, staged: Staged, install: Install) -> Result<()> {
    let source = staged.path;
    // A remote data_dir already includes clients/<hash>. Rebuild the
    // original route once, preserving explicit --connect and --local modes.
    let root = if config.connect.is_some() {
        config
            .desktop_route
            .parent()
            .context("Missing profile root")?
    } else {
        &config.data_dir
    };
    let mut args = vec![Path::new("--data-dir"), root, Path::new("--after-update")];
    if config.demo {
        args.push(Path::new("--demo"));
    }
    if let Some(host) = &config.connect {
        args.extend([Path::new("--connect"), Path::new(host)]);
    } else {
        args.push(Path::new("--local"));
    }
    let pid = std::process::id();
    let mut command;
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        let target = std::env::current_exe()?;
        let setup = source.file_name().is_some_and(|name| {
            name == std::ffi::OsStr::new(&format!("{}-{WINDOWS_SETUP}", staged.version))
        });
        ensure!(
            windows_repair(config) || matches!(install, Install::Executable(_)),
            "Unexpected installation"
        );
        let system = std::env::var_os("SystemRoot").context("Missing Windows directory")?;
        command = std::process::Command::new(
            PathBuf::from(system).join(r"System32\WindowsPowerShell\v1.0\powershell.exe"),
        );
        // Keep all paths and the server address out of the script source.
        command
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                include_str!("updates/install.ps1"),
            ])
            .env("BRAZAP_UPDATE_PARENT", pid.to_string())
            .env("BRAZAP_UPDATE_SOURCE", &source)
            .env("BRAZAP_UPDATE_TARGET", target)
            .env("BRAZAP_UPDATE_VERSION", &staged.version)
            .env("BRAZAP_UPDATE_HASH", &staged.sha256)
            .env(
                "BRAZAP_UPDATE_INSTALLED_HASH",
                staged.installed_sha256.as_deref().unwrap_or_default(),
            )
            .env("BRAZAP_UPDATE_SETUP", if setup { "1" } else { "0" })
            .env("BRAZAP_UPDATE_ARGS", serde_json::to_string(&args)?)
            .env("BRAZAP_UPDATE_LOG", config.logs_dir().join("update.log"))
            .creation_flags(0x08000000);
    }
    #[cfg(not(target_os = "windows"))]
    {
        let q = |p: &Path| format!("'{}'", p.to_string_lossy().replace('\'', "'\\''"));
        let data_arg = args.iter().map(|arg| q(arg)).collect::<Vec<_>>().join(" ");
        let wait = format!("while kill -0 {pid} 2>/dev/null; do sleep 1; done");
        let script = match install {
            // An AppImage is a single executable file, replaced like a bare binary.
            Install::Executable(target) | Install::AppImage(target) => {
                let mut next = target.clone().into_os_string();
                next.push(".update");
                let next = PathBuf::from(next);
                format!(
                    "{wait}; cp {} {} && chmod 755 {} && mv {} {} && exec {} {}",
                    q(&source),
                    q(&next),
                    q(&next),
                    q(&next),
                    q(&target),
                    q(&target),
                    data_arg
                )
            }
            // Swap the whole bundle: extract beside it (same volume, so moves are atomic
            // renames), move the old bundle aside, and put it back if the swap fails.
            // A failed swap also drops the download, so relaunching the old bundle does
            // not retry it on every launch.
            Install::Bundle(bundle) => {
                let parent = bundle.parent().context("App bundle has no parent folder")?;
                format!(
                    "{wait}; ok=; work=$(mktemp -d {parent}/.brazap-update.XXXXXX) || work=; \
                     if [ -n \"$work\" ] && ditto -x -k {source} \"$work\" && [ -x \"$work/Brazap.app/Contents/MacOS/brazap\" ] && mv {bundle} \"$work/previous.app\"; then \
                       if mv \"$work/Brazap.app\" {bundle}; then ok=1; rm -rf \"$work\"; else mv \"$work/previous.app\" {bundle} && rm -rf \"$work\"; fi; \
                     elif [ -n \"$work\" ] && [ -e {bundle} ]; then rm -rf \"$work\"; fi; \
                     [ -n \"$ok\" ] || rm -f {source}; \
                     exec open -n {bundle} --args {data}",
                    parent = q(parent),
                    source = q(&source),
                    bundle = q(&bundle),
                    data = data_arg
                )
            }
            // The new package is already in place.
            Install::Package => {
                format!("{wait}; exec {} {data_arg}", q(Path::new(package::BINARY)))
            }
            Install::External => anyhow::bail!("This installation is updated outside Brazap"),
        };
        command = std::process::Command::new("sh");
        command.args(["-c", &script]);
    }
    let _installer = command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .context("Start update installer")?;
    #[cfg(all(windows, feature = "desktop"))]
    crate::windows_integration::allow_activation(_installer.id());
    Ok(())
}
