# Rune build patch

`rune.rev` identifies the exact upstream `dev` commit in `Cargo.toml`.
`rune.patch` carries the few Brazap fixes upstream Rune does not have yet.
Everything else Brazap once patched is now upstream and is used through Rune's
own API:

- GPU memory: `App::gpu_memory_policy(GpuMemoryPolicy::Manual { .. })` with
  bounded 4–8 MiB suballocation blocks (`src/ui/mod.rs`), as the patch used to
  hard-code. They keep the GPU memory a mostly idle chat window reserves small;
  buffers and textures still grow with their content.
- The maximized main window: `App::maximized(true)`. Rune remembers window
  placement when a window is recreated, including after hiding to the tray.
- Bundled emoji: `App::emoji_family("Brazap Emoji")` prefers the registered
  Twemoji font while keeping system fallback for missing glyphs.
- Windows committed text for printable keys (dead keys, AltGr), Ctrl vs Command
  word and line navigation, Unicode word boundaries around pills and secure
  fields, single-line placeholder clipping, the first-frame DWM cloak, and DXGI
  adapter selection.

## What the patch still changes

- **X11 desktop switches** (`vendor/winit`). Report occlusion on a real
  unmap of the client window. Some window managers unmap only their frame,
  so on `_NET_CURRENT_DESKTOP` changes also check for mapped clients with
  an unmapped ancestor. Keep using `VisibilityNotify` to resume drawing so
  a window that returns fully covered stays idle. Recheck both paths when
  upgrading to Rune's own X11 backend.

- **Naga build inputs** (`vendor/naga/build.rs`). The script generates cfg
  aliases from Cargo features and the target. Its only file input is itself.
  Explicitly track that input so restoring a source tree on Linux does not
  rerun the build script and invalidate the GPU stack. Cargo still tracks the
  crate's Rust sources, features, target and build dependencies.

- **Ctrl+Up/Down by paragraph** (`rune-edit`: `TextEdit::paragraph_edge`). On
  Windows and Linux, Ctrl+Up/Down moves (Shift: selects) to the previous/next
  paragraph start, as Windows text editors do. Upstream moves by visual line.
  macOS is unchanged.
- **Narrow no-break space ends a word** (`rune-text`: `segmenter::splits`).
  Unicode word rules join letters and digits across U+202F (common in pasted
  times such as `10:30 AM`), so Ctrl+Arrow, Ctrl+Backspace and double-click
  would treat both sides as one word. It is whitespace, so it ends one.
- **Glyph masks when reopening on the CPU** (`rune`: `Host::open_on_cpu`).
  On Windows, glyph masks filled by a released GPU are queued again before
  the first CPU frame, so reopening from the tray has the text it needs.
- **Late notification servers** (`rune-notify`: `linux.rs`). Upstream probes
  D-Bus once and keeps a failure until the app restarts. Probe again on the next
  notification, so a server started after Brazap (common on Hyprland and other
  minimal desktops) is found. Removing a notification never probes.

No reference checkout or unrecorded build-source edits are used.

## Rune's own crate patches

Rune vendors patched copies of some crates.io dependencies (wgpu-hal, naga,
winit, sctk-adwaita, parley_engine and the AccessKit adapters) through
`[patch.crates-io]` in its root `Cargo.toml`. Cargo does not inherit a
dependency's patches, so `.cargo/config.toml` repeats that table, pointing at
the vendored crates in the same prepared checkout. `scripts/prepare-rune`
fails if the crate list differs from Rune's at the pinned revision.

Rune's `accessibility` feature is enabled explicitly (Brazap disables Rune's
default features): the labels Brazap already gives its controls reach Narrator,
NVDA and other screen readers. Rune builds no accessibility tree until an
assistive client asks for one.

`x11` and `wayland-csd-frame` are also explicit: they preserve X11 support
and Wayland window borders when Rune's default features are disabled.

## Building

Run `./scripts/prepare-rune` once before using plain Cargo, or use
`./scripts/cargo` / `./scripts/build-windows`, which prepare the source automatically.
The script fetches that commit into the ignored `.build-deps/rune` checkout,
verifies and applies the patch, and records the exact resulting diff. Subsequent
runs reuse it. Unexpected local edits are preserved and cause a clear error.
`.cargo/config.toml` directs Cargo to these patched packages. Upstream reference
checkouts under `.references` remain read-only and are never build dependencies.

When updating Rune, update the manifest pins and `rune.rev` together, compare
`[patch.crates-io]` with Rune's root `Cargo.toml`, drop patch hunks upstream now
covers and review the rest against the new source. Then build and manually
check the Windows UI, image/video/voice playback, and renderer allocations. Do
not add tests unless explicitly requested, as required by `AGENTS.md`.

## whatsapp-rust build patch

For remote 1:1 calls the patch forwards `ClientBuilder`'s media backend
injection through `BotBuilder` and exposes the existing `build_engine` so
the desktop can use the same codec setup without a second WhatsApp client.

`whatsapp-rust.patch` exposes an awaited callback for a full app-state
snapshot recovered from the primary phone. Brazap uses it to commit recovered
chat locks before declaring their state ready and resuming MCP event delivery.
It converts the video orientation received through signaling to the one used in
RTP (`set_peer_video_orientation`): WhatsApp counts quarter turns in opposite
directions there, so portrait video would otherwise be shown upside down.
Upstream documents both conventions in `VideoOrientation`; drop the hunk when
the pinned revision includes that conversion.
Reception reports for the peer's video are also sent while our own camera is off
(a reduced backport of upstream `61aefd3`): without them the phone cannot tell
that its video arrives and lowers it.
It also backports upstream's audio-sticker classification so the encrypted
message is sent with the sticker media type.
The pinned descriptor also retains `StickerAction.audio` (field 14 from
Baileys `3d3ee45`), so synced favorites can keep the separate audio reference.
`scripts/cargo` prepares the revision pinned in `Cargo.toml` in
`.build-deps/whatsapp-rust`; the upstream reference checkout is untouched.
