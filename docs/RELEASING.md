# Releases and updates

Release binaries and update metadata live in the public
[0rdep/brazap repository](https://github.com/0rdep/brazap/releases).

## Publish a release

1. Update `[package].version` in `Cargo.toml` and refresh `Cargo.lock` with
   `./scripts/cargo check`, then verify the locked build.
2. Write user-facing release notes in `docs/releases/v<version>.md`, starting from
   `docs/releases/unreleased.md`, and reset that file afterwards.
3. Complete formatting, compilation and manual checks. Commit and push to `main`.
4. Tag that commit with the exact package version:

   ```sh
   git tag -a v0.1.0 -m "Brazap v0.1.0"
   git push origin v0.1.0
   ```

The [Release workflow](../.github/workflows/release.yml) builds Windows x64,
Linux x64 and macOS ARM64, then packages each build with the scripts
below. Each [platform workflow](../.github/workflows/release-platform.yml)
runs its own publisher on Ubuntu after packaging. The first successful platform
opens the release. Other platforms join the same tag as they finish. Only the
publish jobs queue behind each other. A slow or failed build leaves the other
platforms available. Re-run failed jobs on the same commit to finish a release.
The repository must allow adding assets to published releases.
A tag/package mismatch fails before building. Pre-release tags produce GitHub
pre-releases and do not replace the latest stable release.

Pushing dependency, patch, script or workflow changes to `main` runs the same
builds without publishing, which saves the Rust dependency cache. A tag can only
restore caches saved by `main` (or by that same tag), so release builds reuse the
cache from the previous `main` build instead of compiling every dependency again.

## Incremental dev previews

Bump the dev version and lockfile, add matching release notes and push to
`dev`. Run the Release workflow on that branch. Omit the input for a build
only, or set the exact dev tag to start publishing as builds finish:

```sh
gh workflow run release.yml --ref dev
gh workflow run release.yml --ref dev -f dev_tag=v0.1.37-dev.3
```

Choose one command per run. If the macOS 15 queue is backed up, pass
`-f dev_macos=macos-26` to select the other Apple Silicon pool for a dev run.
It has its own caches and the first build may be slow. Use the same runner for
the build and release when comparing timings.
To warm a subset after changing dependencies, use the build-only input
`-f dev_platform=linux`, `windows`, `linux-windows` or `macos`. A tag always
builds all three platforms. The publishing job creates the tag at the run's
commit with the workflow token. Avoid pushing a second tag manually.
Each platform caches dependencies separately from the application incremental
directory. Only dependency changes refresh the large cache. A version bump
alone reuses it. On disposable runners `scripts/dev-cache.py` prunes stale
library hashes using Cargo's artifact list. Dev builds use 16 application
codegen units, optimization level 1 for Brazap, and no cross-crate LTO.
Dependencies retain release optimization. Stable tags keep the release profile.
The `timings-*` artifacts contain Cargo’s compilation timelines and are excluded
from published assets. For broad dependency upgrades, run a build on the updated
lockfile before cutting a preview and report that preparation time separately.
Compare the Build step, cache restore/save durations and total elapsed time
between runs. The first run populates the cache and eviction can cause misses.

GitHub evicts the least recently used caches above 10 GB per repository. After
each build on `dev` or `main`, `scripts/prune-caches.py` deletes that branch's
superseded caches for the platform. Otherwise dev caches push out the compiler
cache that stable builds restore from `main`. List what it would delete with:

```sh
GH_REPO=0rdep/brazap GITHUB_REF=refs/heads/dev RUNNER_IMAGE=ubuntu-24.04 \
  python3 scripts/prune-caches.py --dry-run
```

GitHub also cancels jobs that no runner accepts within 15 minutes, mostly on
macOS. `retry-unassigned.yml` re-runs those, up to three times, and leaves every
other failure alone. It only takes effect once it is on `main`.

### Optional Cloudflare R2 compiler cache

For a private bucket dedicated to trusted builds, set repository variables
`SCCACHE_R2_ENDPOINT` (https://ACCOUNT_ID.r2.cloudflarestorage.com) and
`SCCACHE_R2_BUCKET`. Store bucket-scoped object read/write credentials as
Actions secrets `SCCACHE_R2_ACCESS_KEY_ID` and `SCCACHE_R2_SECRET_ACCESS_KEY`.
Use a lifecycle rule to expire old objects. With all four values present
sccache shares compiler outputs via R2. The incremental target directory
stays in Actions cache. Omit the variables to use local sccache storage.

The workflow does not run automated tests. Checksums
establish download integrity against the release, not an independent publisher
signature.

## Packaging

| Script | Produces | Needs |
| --- | --- | --- |
| `scripts/package-windows <brazap.exe> <dir>` | Inno Setup installer from [`packaging/windows/brazap.iss`](../packaging/windows/brazap.iss) | Git Bash, Python 3, Inno Setup 6.6+ (CI installs 6.7.1 with Chocolatey) |
| `scripts/package-macos <binary> <aarch64\|x86_64> <dir>` | `Brazap.app` as a DMG and a `ditto` update archive | macOS (`iconutil`, `codesign`, `hdiutil`), Python 3.11+ with `venv` and `pip` |
| `scripts/package-linux <binary> <dir>` | `.deb` and AppImage | Python 3, `objdump`, `dpkg-deb`, `curl` |

All icons are generated from `assets/logo.png` by
[`packaging/icons.py`](../packaging/icons.py), using the same square crop as the
Windows executable icon in `build.rs`. The macOS `Info.plist` template is
`assets/macos/Info.plist`; `build.rs` also embeds it in the macOS executable.
The Linux scripts download pinned `appimagetool` and AppImage runtime releases
and verify their SHA-256 digests. The `.deb` dependencies come from the binary's
linked libraries plus the graphics libraries Rune opens at startup; the script
stops if it finds a library it has no Debian package for.

The Windows installer is per user (`%LOCALAPPDATA%\Programs\Brazap`, no
administrator rights). Its Start menu shortcut is the same file, AppUserModelID
(`Brazap.Desktop`) and toast activator that the app maintains for notifications.
Setup closes applications holding the target executable. If **Launch Brazap**
is checked, the installed executable also asks Windows to close any remaining
desktop holding this profile's `desktop.lock`, then takes the lease before
opening its window. This covers tray copies running from a different folder.
Silent installs leave relaunching to the update helper. Normal shortcuts still
activate the existing window. Uninstalling removes the program and the
registrations that point to it, but never the profile data directory. Keep
`AppId` in `brazap.iss` unchanged; `src/updates.rs` uses it to keep the version
shown in Installed apps current after in-app updates.

### macOS installer artwork

The packaging script installs the hash-pinned wheels in
`packaging/macos/requirements.txt` in a temporary virtual environment.
`packaging/macos/dmg.py` places the app and the Applications shortcut on either
side of the arrow. The Finder window is 660 × 380 points. No logged-in Finder
session or Automation permission is needed to write the layout.

When changing the SVGs, export `packaging/macos/installer.svg` to
`installer.png` (660 × 380) and `installer@2x.png` (1320 × 760) in the same
directory. Export `assets/macos/TrayTemplate.svg` to the adjacent 40 × 40 PNG
with transparency. Keep the B cut out so the system can tint the icon.
The PNGs are checked in so building Brazap needs no SVG renderer.

### macOS signing and notarization

Without signing secrets, the app is signed ad hoc. macOS then blocks the first
launch of a downloaded copy until the user chooses **Open Anyway** in System
Settings → Privacy & Security (or removes the quarantine attribute), and asks
for camera and microphone permission again after each update. To sign with a
Developer ID and the hardened runtime, add these repository secrets:

| Secret | Value |
| --- | --- |
| `APPLE_CERTIFICATE_P12_BASE64` | Base64 of the exported Developer ID Application certificate and key (`.p12`) |
| `APPLE_CERTIFICATE_PASSWORD` | The `.p12` export password |
| `APPLE_SIGNING_IDENTITY` | For example `Developer ID Application: Name (TEAMID)` |
| `APPLE_ID`, `APPLE_TEAM_ID`, `APPLE_APP_PASSWORD` | Apple ID, team ID and an app-specific password for `notarytool` |

The first three enable signing on every build. With all six, release tags also
notarize and staple both the app and the DMG, which removes the Gatekeeper
prompt. Hardened-runtime entitlements are in
[`packaging/macos/brazap.entitlements`](../packaging/macos/brazap.entitlements)
(camera and microphone only; the app is not sandboxed). Windows builds are not
code signed, so SmartScreen may warn about the installer until it has a
reputation or a signing certificate is added.

## Asset contract

Keep these names aligned with `src/updates.rs`:

| Target | For new installs | Updates an installed copy |
| --- | --- | --- |
| `x86_64-pc-windows-msvc` | `brazap-windows-x86_64-setup.exe` | `brazap-windows-x86_64.exe` (installer copy and standalone) |
| `x86_64-unknown-linux-gnu` | `brazap-linux-x86_64.deb`, `brazap-linux-x86_64.AppImage` | `brazap-linux-x86_64.deb` (Debian package), `brazap-linux-x86_64.AppImage` (AppImage), `brazap-linux-x86_64` (standalone) |
| `aarch64-apple-darwin` | `brazap-macos-aarch64.dmg` | `brazap-macos-aarch64.app.zip` (app), `brazap-macos-aarch64` (standalone) |

Releases up to v0.1.21 only know the standalone executable names, so keep
publishing them. [The publisher](../scripts/publish-platform.py) verifies
GitHub's SHA-256 digests against the local packages. It uploads
`checksums-<platform>.sha256` last for each platform. Clients wait for this
file and the correct package for their installation. The publisher rebuilds
`checksums.sha256` from all completed platforms for older clients. Both use
standard `sha256sum` format. Only the combined index changes. Never replace
a published binary or platform manifest. Publish a new version for corrections.

## Update behavior

The app checks GitHub Releases for its stable or dev channel, compares semantic versions and
selects its platform's asset. It accepts download links only from this repository's
GitHub release path. The downloaded binary must match its SHA-256 entry before
it is marked ready. Downloads are staged in the profile's cache directory.

Updates check and download in the background shortly after startup and every
five minutes. Choose **Restart and update** above Settings in the sidebar to
install immediately. The helper waits for the app to exit, replaces the
installation and restarts with the same data directory. If a verified download is
already staged, the next fresh desktop launch applies it before opening the
window. Opening an already running/tray app does not restart it.

The app picks its download from how it is installed:

- **Windows** (setup or standalone) normally replaces `brazap.exe` atomically,
  retries temporary file locks and keeps `*.exe.previous` for recovery. When the
  folder is unwritable or replacement has already failed, the next check stages
  the verified setup executable for a per-user installation. After the user
  chooses to restart or launches again, the installer runs without elevation
  under `%LOCALAPPDATA%\Programs`. It prefers the registered Brazap or
  Brazap-User directory when writable and verifies the installed executable
  against the release manifest before reopening the same profile. A pinned
  shortcut can still point at the original installation after a move.
  The helper logs failures to `logs/update.log` and restarts the old app once
  without applying the pending update again.
- **macOS app** (`*.app/Contents/MacOS/brazap`): extracts the `.app.zip` beside
  the bundle, swaps the whole bundle and reopens it with `open`. A failed swap
  restores the old bundle and discards the download.
- **AppImage** (`APPIMAGE` set by the AppImage runtime): replaces the AppImage file.
- **Standalone executable** on macOS or Linux: replaces the executable.
- **Debian package** (`/usr/bin/brazap` with `/usr/lib/brazap/install-update`):
  downloads the `.deb`. After the click, `pkexec` runs that helper, which copies the
  package, checks its SHA-256 and calls `apt-get`. Without a polkit agent Brazap opens
  a terminal with `sudo`, and without a terminal it copies the command. The app stays
  open until the package is installed. A staged package is never applied at launch,
  which would greet the user with a password prompt.
- **Package-managed or read-only** (another package's `/usr/bin/brazap`, or any
  directory the user cannot write, such as an app macOS runs from a translocated
  copy): nothing is downloaded. The sidebar shows **Download update**, which opens
  the release page.

### Repair an older Windows dev installation

If an older dev build offers only **Download update**, exit Brazap from the
tray and run [repair-windows-dev.ps1](../scripts/repair-windows-dev.ps1) in
PowerShell as your regular Windows user. It checks both per-user locations
against the newest Windows dev release's SHA-256 manifest. If a copy matches,
it opens that executable directly. Otherwise it verifies the installer and the
installed executable. If an old pinned shortcut opened a previous build, unpin
it and pin the verified copy that the script opened. The script leaves the
data directory intact.

## Manually verify an update

Use a disposable profile and a copied executable, without account credentials:

1. Start an older build with `--demo --data-dir` pointing to the disposable profile.
   For builds with the background updater, use `BRAZAP_DEMO_UPDATE=check` to enable
   real release checks without creating a WhatsApp client. Repeat for each
   installation type you changed (installer copy, app bundle, AppImage).
   `BRAZAP_DEMO_UPDATE=manual` previews the package-managed prompt without a check.
2. Wait for the update prompt above Settings. Older releases with the legacy
   update page require checking through Settings → Updates instead.
3. Confirm the automatically downloaded binary matches the release checksum.
4. Choose Restart and update (Restart and install on legacy releases). Confirm the old process exits, the new version
   starts, and the selected data directory is unchanged.
5. Confirm About reports the new installed version and the update prompt is gone.

Never use a live account or modify a published release just to simulate an update.
