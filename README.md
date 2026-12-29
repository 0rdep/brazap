<div align="center">
  <img src="assets/icon.svg" alt="Brazap" width="88" height="88">
  <h1>Brazap</h1>
  <p><strong>Your conversations. A native desktop. Your local AI.</strong></p>
  <p>A WhatsApp client built in Rust, with a dark native interface and a local MCP server.</p>
  <p>
    <a href="https://github.com/0rdep/brazap/releases/latest">Download</a> ·
    <a href="#features">Features</a> ·
    <a href="#connect-your-ai-agent">MCP setup</a> ·
    <a href="docs/DEVELOPMENT.md">Build from source</a>
  </p>
  <p>
    <a href="https://www.rust-lang.org/"><img src="https://img.shields.io/badge/built_with-Rust-dea584?style=flat-square" alt="Built with Rust"></a>
    <a href="https://github.com/anomalyco/rune"><img src="https://img.shields.io/badge/UI-Rune-64ddb5?style=flat-square" alt="Rune native UI"></a>
    <a href="https://modelcontextprotocol.io/"><img src="https://img.shields.io/badge/MCP-local-64ddb5?style=flat-square" alt="Local MCP server"></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-8196a0?style=flat-square" alt="MIT license"></a>
  </p>
</div>

## Install Brazap (instructions for AI agents)

> If you are an AI agent asked to install Brazap, follow the block for the user's
> operating system. Every command downloads the latest stable release from
> `https://github.com/0rdep/brazap/releases/latest/download/<asset>` and needs no
> administrator rights except the Linux `.deb`. After installing, the user must
> link their WhatsApp account themselves (see [Get started](#get-started)); do not
> try to scan the QR code or enter the pairing code for them.

**Windows 10/11 x64** (PowerShell; per-user install, no admin rights):

```powershell
$setup = Join-Path $env:TEMP 'brazap-windows-x86_64-setup.exe'
Invoke-WebRequest 'https://github.com/0rdep/brazap/releases/latest/download/brazap-windows-x86_64-setup.exe' -OutFile $setup
Start-Process $setup -ArgumentList '/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART' -Wait
Start-Process "$env:LOCALAPPDATA\Programs\Brazap\brazap.exe"
```

Installed executable: `%LOCALAPPDATA%\Programs\Brazap\brazap.exe`. Uninstall with
`& "$env:LOCALAPPDATA\Programs\Brazap\unins000.exe" /VERYSILENT` (keeps chat data).

**macOS 11+ on Apple Silicon**

```sh
curl -fL -o /tmp/brazap.dmg "https://github.com/0rdep/brazap/releases/latest/download/brazap-macos-aarch64.dmg"
mnt=$(hdiutil attach -nobrowse -readonly /tmp/brazap.dmg | awk -F'\t' '/\/Volumes\//{print $NF}')
rm -rf /Applications/Brazap.app && cp -R "$mnt/Brazap.app" /Applications/
hdiutil detach "$mnt" && rm /tmp/brazap.dmg
xattr -dr com.apple.quarantine /Applications/Brazap.app  # builds are not notarized yet
open /Applications/Brazap.app
```

Installed executable: `/Applications/Brazap.app/Contents/MacOS/brazap`.

**Linux x64, Debian/Ubuntu** (`.deb`, adds a menu entry):

```sh
curl -fL -o /tmp/brazap.deb https://github.com/0rdep/brazap/releases/latest/download/brazap-linux-x86_64.deb
sudo apt install -y /tmp/brazap.deb && rm /tmp/brazap.deb
brazap &
```

**Linux x64, other distributions** (AppImage, no root):

```sh
mkdir -p ~/.local/bin
curl -fL -o ~/.local/bin/brazap https://github.com/0rdep/brazap/releases/latest/download/brazap-linux-x86_64.AppImage
chmod +x ~/.local/bin/brazap
~/.local/bin/brazap &
```

The AppImage adds its menu entry and icon to `~/.local/share` when it starts. It
leaves a `brazap.desktop` you created yourself unchanged.

Linux needs a graphical session and a Vulkan driver. To verify a download, compare
its SHA-256 with the matching line in
`https://github.com/0rdep/brazap/releases/latest/download/checksums.sha256`.

**Optional: connect Brazap to the agent over MCP.** The MCP server is off by
default. After the user has linked their account, ask them to turn on
**Settings → MCP → Enable MCP server** (or start a windowless service with
`BRAZAP_MCP=1 <executable> --headless`), then add the HTTP endpoint to the
agent and approve its access in the Brazap window. Details are in
[Connect your AI agent](#connect-your-ai-agent). Brazap's tools send real
WhatsApp messages, so confirm with the user before sending anything.

![Brazap conversation view](docs/screenshots/conversations.png)

<p align="center"><sub>Actual app screenshots with fictional conversations. No personal messages or account details.</sub></p>

## Features

| | What you can do |
| --- | --- |
| **Native desktop** | Dark surfaces, smooth transitions, a resizable sidebar and a compact navigation rail. Built with [Rune](https://github.com/anomalyco/rune). |
| **Conversations** | Separate screens for private chats, groups, communities (with each community's groups and announcements), channels and broadcast lists. WhatsApp text formatting (bold, italic, strikethrough, monospace, code and quotes), styled as you type, `@` mentions of group members or `@all`, photo and video albums, stickers with sound, quoted replies, tagged people with clickable profiles in groups, emoji reactions, editing your recent texts and captions, multi-message forwarding, delivery/read indicators and day separators. The chat header shows when a contact is online, typing or was last seen, and a business contact's details show its description, category, address, opening hours, email, websites and catalog. |
| **Links** | Click URLs to open your default browser. Preview cards show titles, descriptions and thumbnails supplied with WhatsApp messages. |
| **Status** | A dedicated Status tab with a story viewer, private text and emoji replies, automatic progression, pause and previous/next controls. Unread statuses add a clickable ring to chat avatars. The Status pane includes updates received live and during history sync. Updates disappear from the list, feed and viewer after 24 hours. Archived media follows the storage retention settings. Viewed state is stored locally. |
| **Media** | Inline image previews, video playback, voice recording with pause, resume, local preview, waveform and timer, voice-note playback speed, clipboard image/file pasting with previews and emoji captions, files and animated WebP stickers. Right-click messages to copy text, images, or audio/video files. |
| **Calls** | One-to-one voice and video calls, incoming-call controls, microphone mute, camera toggle and a floating call panel. Choose and test the microphone, speaker and camera for each computer, and see live audio levels during a call. [Calling details](docs/CALLING.md). |
| **Find anything** | Search chat names, phone numbers, filenames and message contents within the current screen's kind of conversation. Jump directly to a matching message. |
| **Make it yours** | Right-click chats to pin, mute, archive, mark read/unread or delete, with changes synced to WhatsApp. Pinned and muted chats have sidebar indicators. Choose fonts, text size and English, Brazilian Portuguese or Spanish. |
| **Voice transcription** | Enable automatic transcription in Settings → Transcription. It starts off on new profiles and keeps your choice across upgrades. The first request downloads Parakeet TDT v3 (740 MB, 25 European languages). Processing runs on this computer in local mode or on your Brazap server in remote mode. Use **Transcribe again** on an existing transcript at any time. |
| **Local archive** | SQLite stores session state, messages, contacts and original attachment bytes. Browse saved conversations offline. |
| **Storage control** | Keep downloaded photos, videos, stickers and audio for as long as you choose (Settings → Storage). Files are not kept: you choose where to save each one, and it downloads straight there. Send files of any size WhatsApp accepts. Messages and their original data are always kept, and removed media is downloaded again when opened. The database is compacted losslessly and trimmed automatically. |
| **Your AI tools** | Optionally let local MCP clients search conversations, read messages, send replies, edit, react, forward and share attachments through the same app session. Off by default. |
| **Privacy controls** | Control read receipts, typing indicators, notifications and supported WhatsApp privacy settings. Optionally retain content when a sender deletes a message. |
| **Desktop notifications** | Native alerts on Windows, Linux and macOS, including remote desktops. Choose a sound or keep alerts silent for direct messages, groups, channels, voice calls and video calls on each computer. Override those sounds for individual contacts, groups and channels in chat details. |
| **Updates** | Checks GitHub Releases automatically every five minutes, verifies downloads, and shows **Restart and update** above Settings. A pending update also installs on the next full app launch. |

Audio messages continue automatically to the next audio message in the same conversation, including messages outside the currently loaded page.

Brazap uses [whatsapp-rust](https://github.com/oxidezap/whatsapp-rust) for the WhatsApp connection. It is an independent project and is not affiliated with WhatsApp or Meta.

## Try it without a WhatsApp account

Run `brazap --demo` to explore the real UI with fictional conversations, images,
voice notes and stickers stored in a separate SQLite profile. You can send local
messages, reply, react, forward, search and change settings. No WhatsApp connection
is created. For a clean development fixture, use
`brazap --demo --data-dir /path/to/empty/demo-profile`.

The same demo profile works with `--headless` and HTTP clients (after enabling MCP, see
below), making it suitable for manual checks and future UI/E2E automation. Pairing and account operations still
need a real account to verify.

## A closer look

<table>
  <tr>
    <td><img src="docs/screenshots/emoji.png" alt="Searchable color emoji picker"><br><strong>A little more expression</strong><br>Searchable emoji, reactions and your WhatsApp sticker collection.</td>
    <td><img src="docs/screenshots/mcp.png" alt="MCP settings and available tools"><br><strong>Built for local agents</strong><br>Copy the MCP configuration and see exactly which tools are available.</td>
  </tr>
</table>

## Get started

1. Download the installer for your platform from [Releases](https://github.com/0rdep/brazap/releases) (see the table below) and install Brazap.
2. Open Brazap and link it from **WhatsApp → Linked devices** on your phone.
3. Scan the QR code, or choose phone-number linking and enter the generated code on your phone.

Your session is restored on the next launch. The app supports a single desktop window per data directory; opening it again brings the existing window forward.

| Platform | Download | Status |
| --- | --- | --- |
| Windows x64 | `brazap-windows-x86_64-setup.exe` | Main development and manually verified platform. |
| macOS Apple Silicon | `brazap-macos-aarch64.dmg` | Preview build. |
| macOS Intel | [Build from source](docs/DEVELOPMENT.md#macos-intel) | Manual updates. |
| Linux x64 (Debian, Ubuntu) | `brazap-linux-x86_64.deb` | Preview build; requires a graphical session and Vulkan driver. |
| Linux x64 (other distributions) | `brazap-linux-x86_64.AppImage` | Preview build; requires a graphical session and Vulkan driver. |

- **Windows:** run the setup. It installs Brazap for your user only (no administrator rights), adds it to the Start menu and can start it when it finishes. Uninstalling from Settings → Apps keeps your linked session and chat history.
- **macOS:** open the disk image and drag **Brazap** to **Applications**. Release builds are not yet signed with an Apple Developer ID, so macOS blocks the first launch: open Brazap once, then choose **System Settings → Privacy & Security → Open Anyway** and confirm. Alternatively, run `xattr -dr com.apple.quarantine /Applications/Brazap.app` in Terminal. This step goes away once releases are notarized.
- **Linux:** install the package with `sudo apt install ./brazap-linux-x86_64.deb`, which adds Brazap to your applications menu. Or make the AppImage executable with `chmod +x brazap-linux-x86_64.AppImage` and run it; it needs no installation.

With the system tray active, closing the window keeps Brazap running. On macOS, click the menu bar icon and choose **Open Brazap** or **Quit Brazap**. On Windows and Linux, click the tray icon to reopen or use its menu to quit. Linux needs a StatusNotifier host to display the icon. If the desktop hides it, launch Brazap again to restore the window.

The Windows setup, the macOS app and the AppImage update themselves (see **Updates** above). The `.deb` (from v0.1.39-dev.3) downloads updates too, but installing one asks for your password, in a system dialog or, without a polkit agent, in a terminal. Update older `.deb` installs once by installing the newer package. Standalone executables (`brazap-windows-x86_64.exe`, `brazap-linux-x86_64`, `brazap-macos-aarch64`) are still published for existing installations and scripted setups.

This is an early desktop release. Windows and Linux downloads are unsigned; `checksums.sha256` lists the SHA-256 digest of every download. Voice/video playback and OS integration vary by platform. One-to-one voice and video calls are supported; see [calling details](docs/CALLING.md).

For faster sticker conversion and support for more video formats, install [FFmpeg](https://ffmpeg.org/download.html). Brazap looks beside its executable and on `PATH` (including Homebrew's usual install directories on macOS). Conversion runs locally, uses at most the first ten seconds, crops stable paired black bars, and can also start from a video sent as a document. The built-in decoder can still convert H.264 MP4s without FFmpeg.

## Run on a VPS

**Local is the default.** Choose **Connect to server** on the linking screen
or **Settings → Connection mode** in the app. Enter the server hostname,
apply and restart. The desktop remembers your choice. `brazap --local`
opens the local profile even if the saved server is offline.

On Linux with systemd and Python 3.9+, run `brazap --install-service` for
guided setup or `brazap --install-service --headless --dry-run` for JSON
discovery. See the [agent installation guide](docs/AGENT-INSTALL.md).

Deployment guides: [Docker Compose](docs/DOCKER.md) ·
[systemd](docs/SYSTEMD.md) · [TLS, Tailscale and pairing](docs/SERVER.md).

Use `brazap --server --sync-port 3790` behind a TLS proxy, then run
`brazap --connect wss://brazap.example.org` on your desktop. Verify the
request code and approve it on a linked computer or run `brazap --approve CODE`
on the server. Invitations remain available in **Settings → Sync devices**.
For SSH, use `brazap --connect my-vps` over SSH. The server stays online when you close
the desktop. See [server setup](docs/SERVER.md) for private DNS, Tailscale,
public HTTPS, OAuth, systemd and migration.

## Connect your AI agent

**Using a remote desktop connection?** The MCP switch controls the server.
On another computer, `127.0.0.1` points to that computer. Follow the
[remote MCP guide](docs/SERVER.md#3-mcp-on-another-machine) to choose
Tailscale, LAN, public HTTPS or SSH before copying the endpoint.

The MCP server is **off by default**, including for existing installations. Nothing MCP-related runs until you enable it:

- In the app, open **Settings → MCP** and turn on **Enable MCP server**. The change applies immediately, without a restart, and is saved in the profile.
- Without a window, start the service with `BRAZAP_MCP=1 brazap --headless`. `BRAZAP_MCP=1` (or `true`/`on`) and `BRAZAP_MCP=0` (or `false`/`off`) override the saved setting for the process that runs the app or headless service; unset follows the setting.

Keep Brazap running and add **`http://127.0.0.1:3789/mcp`** to a client that supports Streamable HTTP and OAuth. If you previously configured a command with `--mcp`, replace it with the URL. For example, in OpenCode:

```sh
opencode mcp add brazap --global --url http://127.0.0.1:3789/mcp
```

Start the client's authorization flow (in OpenCode, open `/mcps`, select **brazap** and sign in). Open the Brazap window for the same profile and approve or deny the request. Read access is the default; explicitly enable **Allow actions** to grant operations such as sending or deleting messages, saving files, or changing WhatsApp settings. **Settings → MCP** lists authorized clients, indicates which have an active session, and lets you revoke access. Leave the authorization page open until it redirects back to the client.

With Brazap on Windows and the agent in WSL2, the same URL works with **mirrored networking** (`wslinfo --networking-mode`). In WSL2's default NAT mode, `127.0.0.1` inside Linux refers to Linux. Use mirrored networking rather than exposing the WhatsApp endpoint to your LAN.

Attachment paths refer to the computer running Brazap. For example, if Brazap runs on Windows, pass `C:\Users\...\photo.jpg` rather than `/mnt/c/Users/.../photo.jpg`; `wslpath -w` converts a WSL path.

| Read and discover | Send and act |
| --- | --- |
| `get_status`, `list_chats`, `group_members`, `business_profile` | `reconnect`, `open_chat`, `chat_action`, `mark_read`, `mark_unread`, `delete_chat` |
| `search`, `read_messages`, `message_window`, `newer_messages`, `chat_media` | `older_messages`, `send_message`, `edit_message`, `react_message`, `press_message_button`, `forward_messages`, `delete_messages` |
| `get_privacy`, `sticker_catalog`, `next_audio` | `set_privacy`, `set_typing`, `sync_stickers`, `favorite_sticker`, `create_sticker`, `remove_sticker`, `transcribe_audio` |
| `list_statuses` | `view_status`, `reply_status` |
| `list_calls`, `get_current_call` | `start_call`, `answer_call`, `end_call`, `dismiss_call`, `mute_call`, `camera_call` |
| | `send_sticker`, `send_voice`, `send_attachment`, `send_album`, `save_attachment`, `save_profile_image`, `save_sticker_sound`, `save_gif` |

`delete_messages` takes the conversation JID, one to 50 message targets (`timestamp`, `id` and `sender` from `read_messages`), and an explicit scope. Use `"scope": "me"` to remove the messages for your account and linked devices, or `"scope": "everyone"` to revoke eligible messages you sent. Check the returned `deleted` and `failed` lists before retrying.

`send_album` sends 2 to 100 photos and videos as one album, like the desktop does when you attach several. WhatsApp has no caption for an album itself: each item may carry its own, and the album's caption usually goes on the first.

`send_attachment` (images and videos) and `send_voice` accept `view_once: true` to send view-once media. Brazap keeps no copy of it: messages show `kind: "view_once"` without media, and saving or forwarding them is refused. Received view-once media opens only on your phone, as in WhatsApp's other linked devices.

The HTTP endpoint shares the desktop's SQLite archive and WhatsApp session. The desktop uses a separate authenticated IPC channel that stays available when MCP is off. Use chat identifiers returned by `list_chats`; sending tools deliver real WhatsApp messages.

### React to incoming messages

With an MCP Events client such as OpenCode, use **`message.received`** as an
automation trigger. Its `chat` argument is the conversation JID from
`list_chats`. Events include the message ID, chat, sender and timestamp. Call
`read_messages` for the message content. The `actions` array on an interactive
message lists its choices; `press_message_button` sends a quick reply or
traditional list selection using the zero-based position in that array. That
tool requires action permission.

Brazap delivers events by push on the same local HTTP endpoint using MCP
`2026-07-28`. After a reconnect the client can resume with its saved cursor,
subject to its replay limit and Brazap's 24-hour retention. A new subscription
begins with new arrivals. Archived history, offline WhatsApp replays, your own
messages, and locked chats do not trigger the automation.

## Your data stays on this desktop

- Session credentials, contacts, chat history and retained attachment bytes are stored in SQLite in the platform's application-data directory.
- The local database is **not encrypted at rest**. Protect it and any backups as you would your messages and account credentials.
- Locked chats are excluded from browsing, search, notifications, media downloads and automatic history requests. Previously archived bytes remain stored.
- After initial sync, pinned chats and the ten most recent eligible chats receive a one-time request for older history. Coverage and completed pages persist across restarts. Further requests happen as you load older history.
- WhatsApp controls how much history it supplies; Brazap cannot guarantee a complete archive of everything on your phone.
- **Settings → Diagnostics** shows storage usage, cache controls, log folders and memory diagnostics. Clearing the derived cache preserves saved messages and original attachments.

Set `BRAZAP_DATA_DIR` or pass `--data-dir /path/to/data` to use a separate profile. The desktop and MCP processes must use the same directory.

## Build and contribute

```sh
git clone https://github.com/0rdep/brazap.git
cd brazap
./scripts/cargo run
```

Requires Rust 1.99.1+, Git, Bash and the platform dependencies listed in the [development guide](docs/DEVELOPMENT.md). Use `./scripts/cargo` to apply the pinned [Rune patch](patches/README.md) reproducibly.

See [AGENTS.md](AGENTS.md) for project conventions, [localization](locales/README.md) for translations and the [release guide](docs/RELEASING.md) for publishing. Validation currently uses formatting, compilation and manual checks; do not add automated tests unless explicitly requested.

## Credits

Made with [Rune](https://github.com/anomalyco/rune), [whatsapp-rust](https://github.com/oxidezap/whatsapp-rust), SQLite and [Twemoji](https://github.com/jdecked/twemoji). Developed with [T3 Code](https://t3.codes).

[MIT license](LICENSE) · [Third-party notices](THIRD_PARTY_NOTICES.md)
