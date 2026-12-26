# Brazap on a server

One owner, one WhatsApp profile, multiple trusted computers. The normal
`brazap` command starts locally by default. Choose WSS over private or public DNS,
or use SSH without setting up a TLS proxy.

```text
Owner desktop  ── WSS /v1/sync or SSH ─────── authenticated local IPC ─┐
                                                                     ├─ Service ─ WhatsApp
MCP agent      ── HTTPS or SSH ────── 127.0.0.1:3789/mcp + OAuth ────┘     └─ SQLite
```

## 1. VPS (Linux)

Choose **one** installation method: [Docker Compose](DOCKER.md) or
[systemd](SYSTEMD.md). Both guides include startup, backups and upgrades.
Skip to [desktop setup](#2-desktop-over-wss-private-or-public-dns) if installed.

Use a dedicated, unprivileged account for the service and owner SSH login.
The VPS is a linked WhatsApp device: it holds session keys, chat history,
retained media and transcripts. Choose a trusted host and encrypted storage.
Use the same Brazap revision on both machines.

With the [build prerequisites](DEVELOPMENT.md) and the pinned Rust toolchain,
run from this source tree:

```sh
./scripts/cargo build --locked --release --no-default-features --features media,transcription
sudo install -m755 target/release/brazap /usr/local/bin/brazap
```

`media` includes sticker conversion without Rune, camera or audio devices.
Omit `,transcription` to skip the speech engine on a small server. FFmpeg
on the server is optional. Install the user service **as the service user**:

```sh
install -Dm644 packaging/linux/brazap-server.service ~/.config/systemd/user/brazap-server.service
sudo loginctl enable-linger "$USER"
systemctl --user daemon-reload
systemctl --user enable --now brazap-server
systemctl --user status brazap-server
journalctl --user -u brazap-server -n 50
```

An administrator can run `loginctl enable-linger USER` for an account without
sudo. Linger starts the user service at boot and keeps it running after logout.
Use the same default profile for the systemd unit and noninteractive SSH login.
If you override `BRAZAP_DATA_DIR`, both must use the same **absolute** private
directory. A `--data-dir` on the desktop only selects local client data.
The unit follows the saved MCP setting (off initially).

To try fictional data first, run `brazap --server --demo` in the foreground
instead of starting the unit, and add `--demo` to the desktop commands.
It uses a separate demo subdirectory. Stop it before starting the real unit.

## 2. Desktop over WSS (private or public DNS)

For the basic systemd unit only, run `systemctl --user edit brazap-server` and add
the following if not already configured. Docker Compose enables port 3790 by default.

```ini
[Service]
ExecStart=
ExecStart=/usr/local/bin/brazap --server --sync-port 3790
```

Restart with `systemctl --user restart brazap-server`. Port 3790 is a plaintext
WebSocket **loopback** target for the reverse proxy only. Use a trusted proxy
on the same host; TLS terminates there and it can see device credentials.
Do not log request bodies or authorization headers.

- **Tailscale:** enable MagicDNS and HTTPS for the tailnet. Run
  `tailscale serve --bg http://127.0.0.1:3790` and use the exact hostname
  printed by `tailscale serve status`, e.g. `brazap.example.ts.net`. Use
  tailnet grants to limit access. Do not enable Funnel for a private service.
- **Public DNS:** point `brazap.example.org` at the VPS and configure Caddy
  as below. Only the TLS proxy is reachable from the Internet. Limit upgrade
  rates, concurrent connections and OAuth registrations at the network edge.
  Preserve the original Host, allow WebSocket upgrades, disable buffering of
  event streams and use idle timeouts over 60 seconds. Remove the second
  `handle` block if using only desktop sync.

```caddyfile
brazap.example.org {
    handle /v1/sync {
        reverse_proxy 127.0.0.1:3790
    }
    handle {
        reverse_proxy 127.0.0.1:3789
    }
}
```

For custom private DNS use a matching TLS certificate. To trust an internal CA,
set `BRAZAP_SYNC_CA` on the desktop to a PEM file containing its root certificate.
Plain `ws://`, untrusted certificates and mismatched DNS names are rejected.

### First device and subsequent devices

The desktop starts in **Local** mode. Click **Connect to server** on the
linking screen or **Settings → Connection mode → Remote server**, enter
the hostname (e.g. `brazap.example.ts.net`) and click **Apply and restart**.
The hostname is interpreted as WSS. The choice belongs to this computer,
not to the WhatsApp account. Switching modes does not copy or unlink a profile.
Choose **Local** to switch back. The connection selector also works on the
offline screen. `brazap --local` and `brazap --connect HOST` override the
saved choice for one launch; plain CLI host aliases use SSH, `wss://` uses TLS.
The demo selection is stored separately. Server and administration commands
ignore the saved selection.

1. Open `brazap --connect wss://brazap.example.org` on the new desktop.
   The first connection requests access automatically. Use **Request access**
   to try again. Keep the window open and compare the ten characters on both
   screens. A linked desktop can approve or deny the prompt from any page.
   Only approve a connection you initiated. The hostname is supplied by the
   other computer and does not prove its identity.
2. For the first desktop, or if no linked computer is online, compare the
   pending request in `brazap --devices` on the server with the new desktop.
   As the service user run `brazap --approve CODE` with the ten characters
   together. The short code expires in two minutes or on disconnect. The
   first decision applies across clients. WhatsApp linking is a separate step.
3. You can also use `brazap --invite` on the server or **Settings → Sync devices
   → Generate invitation** on a linked computer. Cancel a pending request on
   the new desktop, choose **Use an invitation** and paste the code. It works
   once for five minutes. Creating another invitation or restarting the
   service invalidates it. Use this method with older servers.
4. Reuse the same server address and client profile. The device keeps its
   key in `sync.key`. The server stores fingerprints and display names in
   SQLite. **Each device has full owner access**, including authorizing other
   devices. Revoke a lost computer from another desktop or the VPS. Revocation
   closes active WSS connections and cancels pending invitations; it cannot
   erase previously downloaded content or undo operations already submitted.
   SSH owner access must be revoked separately through sshd.

**Settings → Sync devices** lists computers by hostname. Duplicate names get
a random suffix. A previously linked computer gets a name when it next
connects with a current client. The CLI still supports pre-approval via the
full fingerprint returned by `--device-code`. Revocation always uses the full
fingerprint. Use a trusted channel to compare it before granting access.

CLI equivalents (add `--demo` to **every** command for a demo profile):

```sh
# Trusted desktop; omit --connect on the VPS
brazap --connect wss://brazap.example.org --invite
brazap --connect wss://brazap.example.org --devices
brazap --connect wss://brazap.example.org --approve DEVICE_CODE
brazap --connect wss://brazap.example.org --revoke DEVICE_CODE
# New desktop: show the public device code OR read an invitation from stdin
brazap --connect wss://brazap.example.org --device-code
brazap --connect wss://brazap.example.org --pair
```

### Alternative: desktop over SSH

Configure an SSH alias in `~/.ssh/config` on the owner's computer:

```sshconfig
Host brazap-vps
    HostName vps.example.org
    User brazap
    IdentityFile ~/.ssh/brazap_owner
    IdentitiesOnly yes
```

Verify the server host key on first login. Load your key in the SSH agent if it
has a passphrase. Noninteractive shells must find `brazap` and print no banners
to stdout. Check the connection before opening the desktop:

```sh
ssh brazap-vps brazap --version
brazap --connect brazap-vps --diagnostics
brazap --connect brazap-vps
```

Scan the QR in the window using **WhatsApp → Linked devices**, or use phone
linking. Closing the desktop leaves the server running.

### Working offline

Upgrade the server and each desktop to dev.7 or later, then connect once.
The desktop keeps the chat list and a recent message page for up to 48
opened conversations in `desktop-outbox.sqlite` in the client profile.
The offline cache excludes view-once messages and downloaded media. Protect
the local profile as you would chat history. Changes to chat locks or device
access made elsewhere can only take effect on a disconnected desktop once
it reconnects.

The desktop queues text, stickers, voice notes, attachments, edits and reactions
in SQLite. Edit or cancel a pending text before its first attempt. The latest
unsent reaction or edit to the same message replaces earlier unsent changes.
Keep documents and large media at their original paths until sent. Brazap checks
their content before retrying. Smaller non-document uploads are held as BLOBs
until the operation finishes. View-once sends require a live connection.

On reconnection, each chat resumes in order. A server-side record ties retries
to the same operation and account. An acknowledged operation can be confirmed
again after a lost reply. If an interrupted send cannot be confirmed and is
marked failed, check the chat before retrying manually. Logging out or switching
accounts discards the previous queue. The desktop never creates a second
WhatsApp session.

## 3. MCP on another machine

**Settings → MCP** controls the process that owns the WhatsApp session.
With a remote desktop, this is the server. Desktop pairing gives the desktop
access to sync. Each agent still needs its own OAuth grant. Enable MCP in
Settings when ready. The service binds to `127.0.0.1:3789` by default.

| Where the agent runs | How to connect |
| --- | --- |
| On the server | Use `http://127.0.0.1:3789/mcp` with the default origin. |
| Another Tailscale device | Use a separate private HTTPS port as below. |
| Local network | Use internal DNS and a trusted HTTPS proxy restricted to the LAN. |
| Public network | Use the HTTPS proxy below with a public hostname and certificate. |
| Another computer with SSH | Use the SSH tunnel below with the default origin. |

### Tailscale for MCP

On a [systemd user installation](SYSTEMD.md#acesso-ao-mcp), run
`./scripts/mcp-access tailscale` from the repository on the server.
It sets the OAuth origin in a systemd drop-in, restarts the unit when
needed and configures Tailscale Serve. Use the printed URL in the agent.
Run `./scripts/mcp-access local` to undo this configuration.

For a manual install or Docker, enable MagicDNS and HTTPS, then on the host
check that 9443 is free and create a separate route for MCP and OAuth.

```sh
tailscale serve status
tailscale serve --bg --https=9443 http://127.0.0.1:3789
```

Use the exact HTTPS origin printed by Serve, including the port, without
`/mcp`. For example, set the following in the server process environment
or the [Compose .env file](DOCKER.md#3-mcp-opcional).

```sh
BRAZAP_MCP_ORIGIN=https://my-server.example.ts.net:9443
```

Restart the existing server with that variable exported or run
`docker compose up -d` for Compose. Keep the sync proxy on its own port.
Allow the agent's device to reach TCP 9443 in the tailnet policy.

### Verify the address

Reopen **Settings → MCP**. With MCP enabled, run these commands from the
agent's machine, replacing the example origin with yours.

```sh
origin=https://my-server.example.ts.net:9443
curl -fsS "$origin/.well-known/oauth-protected-resource"
curl -fsS "$origin/.well-known/oauth-authorization-server"
```

Check that `resource` is the full HTTPS URL ending in `/mcp` and `issuer`
matches the origin. A loopback URL means the server still uses the default
origin. For HTTP 421, check the proxy's Host header including the port.
For HTTP 502, check that MCP is enabled and the proxy reaches the listener.
After changing origins, authorize the agent again.

### HTTPS with OAuth

To use MCP directly over DNS, route `/mcp`, `/oauth/*` and `/.well-known/*`
to the MCP listener using a trusted TLS proxy, e.g. the Caddyfile above.
Add `Environment=BRAZAP_MCP_ORIGIN=https://brazap.example.org` to the
server unit under `[Service]`, restart and enable MCP in Settings.
For a private tailnet, run the proxy only on the tailnet interface with a
matching certificate, or use the SSH tunnel below. The single-target Tailscale
Serve example above only routes desktop sync.

Use `https://brazap.example.org/mcp` in the agent. The configured origin fixes
the Host, OAuth issuer and token resource. Moving to a different origin requires
reauthorization. OAuth callbacks currently require a loopback URI on the agent's
computer. Use a client with PKCE S256 and a browser there. Compare the approval
code in the browser with the request in Brazap before granting read or actions.
Agents never need a desktop invitation. Leave the origin unset for SSH access.

### SSH tunnel (default MCP origin)

Enable **Settings → MCP** in the connected desktop. An agent on the VPS can
use `http://127.0.0.1:3789/mcp` directly. For any other machine, run the
following there, independently of the desktop:

```sh
ssh -NT -a -x -o ExitOnForwardFailure=yes -o ServerAliveInterval=20 \
  -o ServerAliveCountMax=3 -L 127.0.0.1:3789:127.0.0.1:3789 brazap-mcp
```

Configure `brazap-mcp` as a separate SSH alias with a **forward-only** key.
For example, on the VPS add this line to the dedicated tunnel user's
`~/.ssh/authorized_keys`, replacing the key material:

```text
restrict,port-forwarding,permitopen="127.0.0.1:3789",command="/bin/false" ssh-ed25519 AAAA... agent
```

For a dedicated tunnel user also set `AllowTcpForwarding local` and
`AllowStreamLocalForwarding no` in its `Match User` block in sshd_config.
Do not give agents the owner's SSH login: that grants desktop administration
including pairing, approval and logout. Verify the host key before unattended
use. A Linux agent can install `packaging/linux/brazap-mcp-tunnel.service`
as a user unit using the same steps as above (substitute `brazap-mcp-tunnel`
for `brazap-server`). The key must be available to the user service at boot.

Configure Streamable HTTP + OAuth with **`http://127.0.0.1:3789/mcp`**.
Keep the same port for OAuth discovery, issuer and resource validation.
Run the browser and client where the loopback tunnel is available. A local
Brazap MCP listener cannot share that port. To use a different port, set
`Environment=BRAZAP_MCP_PORT=13789` under `[Service]` on the VPS, reload
systemd and restart Brazap. Replace 3789 throughout the tunnel command,
SSH key restrictions, tunnel unit and MCP URL. Approve the new client in the
owner's desktop. Read and actions are separate grants. Once authorized, an
agent with token refresh can operate while the desktop is closed. Expired or
revoked credentials require authorization again. A cloud agent that cannot
reach this loopback URL needs a tunnel-capable host or connector.

## Updates and settings

The server owns the channel in **Settings → About**. Changing it affects all
linked desktops. A new preview profile starts on `dev`. Saved choices survive
upgrades. Brazap only offers newer versions on the chosen channel.

| Scope | Stored preferences |
| --- | --- |
| Shared server profile in SQLite | Channel, privacy, media retention, automatic transcription, MCP |
| Each remote desktop in `clients/<server-hash>/desktop-settings.json` | Language, font, density and notifications. The last observed channel is cached for offline installation. |
| Local mode | The local profile keeps its own settings in SQLite. |

New profiles have automatic transcription off. A saved on or off value survives
updates. The first transcription downloads Parakeet TDT v3 (740 MB) to the
server. Old Whisper transcripts remain readable and searchable. **Transcribe
again** replaces only the requested transcript, even when automatic transcription
is off. Update the server for these changes to take effect in remote mode.

Each desktop keeps its own appearance and notification preferences. Use
**Settings → Notifications** to change previews and choose separate sounds for
direct messages, groups, channels, voice calls and video calls. **Silent** keeps
visual alerts for that category. Community groups use the group sound.
Click the chat name and use **Sounds on this device** to override the message
tone for a contact, group or channel. Contacts also have separate voice and
video ringtones. **Default** follows the current category sound. The global
sound switch and muted chats still take precedence.
Custom tones use the computer's audio output and
can play during Do Not Disturb. Choose the system sound to use OS audio policy.
On macOS, run the installed app bundle and allow notifications. Linux requires
a desktop notification service.

Update the server and each desktop for remote message alerts. The server
relays fresh events over the existing authenticated connection. Each running
desktop, including one minimized or in the tray, posts its own notifications.
Only the desktop showing that conversation in the foreground suppresses the
live message alert. Muted and locked chats stay silent. The server skips
history and offline replays and checks synchronized reads for delayed alerts.
WhatsApp does not provide a reliable signal for whether the phone app is in
the foreground. An open phone app alone does not mute the desktops.

Answering or declining a call elsewhere clears the ringing prompt when
the event arrives. Unanswered calls stop ringing after at most 60 seconds.

Install dev.5 or newer on the server first. Remote clients through dev.4 can
use **Download update** in the sidebar to install their own package once.
Newer desktops check the channel when connecting, after a server restart and
every five minutes until a verified installer is staged. Each downloads its
own platform's asset from GitHub. A running desktop waits for the user or
applies the staged update on its next fresh launch.

When both devices have verified the same release, **Update both** requests
the server restart once. The desktop waits up to two minutes for an authenticated
sync from a new server instance running that version on the same channel. Only
then does it recheck its staged package and restart. If confirmation fails, the
desktop stays open. **Update server** works when only the server is ready.
Restarting the server briefly disconnects all clients. The server must run as the
main process of the Linux user unit `brazap-server.service` with
`Restart=always` and a writable standalone installation. The new binary is
checked with `--version` before replacement. It is the standard Linux release,
so a minimal headless host must also provide its shared libraries. Package
managers, read-only installations and other supervisors require a manual
upgrade. Keep a backup before changing versions.

### Recover a remote connection

During startup the desktop retries network failures after 1, 2, 4, 8 and then
15 seconds between attempts. **Try again** skips the wait. **Connection mode**
lets you correct the saved address or explicitly switch profiles. If the
server uses Tailscale, check that both devices are connected to the same
tailnet. Leave the existing device key in place. A temporary outage needs
no new invitation. If the connection drops while using the app, the current
conversation stays visible while Brazap reconnects.

When the server answers again, the desktop can retry the sync and queued
messages immediately, at most once every 15 seconds. A slow sync can take up to
five minutes. The desktop waits up to 18 seconds for a reply, then allows 18
seconds between reads of a compressed list. It opens the saved list offline
only if the initial sync fails. That list can be out of date.

On very slow links, update both ends. The desktop sees progress only when
it receives a complete WebSocket message. The server now limits each reply
message to 32 KiB. An older server can send 64 KiB at once, which takes
about 22 seconds at 24 kbit/s. An older desktop gives the entire sync only
18 seconds.

## Operations and migration

- Fresh pairing creates a new archive; WhatsApp history sync may be incomplete.
  To keep an existing archive, **stop** the original desktop and service first,
  back up the profile, and transfer `brazap.db` and any matching `-wal` and
  `-shm` files together over SSH into the stopped server's private directory
  (normally `~/.local/share/brazap` on Linux). Retain the original as an
  offline backup. Do not run two copies of the linked session. Never copy
  `instance.json`, locks, staged updates or logs. Review saved MCP grants
  and settings on migration; `BRAZAP_MCP=0` overrides them while auditing.
- Stop the user service before a filesystem backup, restore or manual upgrade.
  For a manual upgrade replace the executable and restart the service.
  Keep free space for SQLite, verified installers,
  the model, and temporary transfers. Check **Settings → Storage**.
- If a tunnel fails, check `systemctl --user status`, then SSH diagnostics.
  `curl -i http://127.0.0.1:3789/mcp` without a token should not return chat
  data. Do not expose IPC, `instance.json` or the OAuth listener publicly.

## Architecture review

| Boundary | Decision |
| --- | --- |
| Session and persistence | `Service::open/run` and `Archive::open` remain the only owners. `service.lock` excludes a second server. The SDK backend, durability hooks, outbox and locked-chat checks stay on the VPS. |
| Desktop RPC | `ipc::Remote` selects local IPC or a bounded pool of SSH or WSS channels. Protocol version 2 checks server and demo identity. The local IPC token stays on the VPS. |
| Sync | A revision subscription coalesces bursts for 65 ms and renews after 25 s. A 10 s heartbeat skips unchanged archive reads, with a 60 s reconciliation. The dedicated sync channel sends changed fields and reuses list rows by index (or runs of indices, when the desktop asks for them), compressing frames ≥1 KiB. Reconnection starts a fresh baseline. Actual changes still rebuild a snapshot on the VPS. |
| Files | The desktop sends a basename and streams file bytes independently of JSON frames. Private temporary staging is removed on completion; downloads replace the chosen local file only after all bytes arrive. MCP tools accepting filesystem paths are unavailable in server mode. |
| Permissions | Desktop owner RPC is separate from the OAuth MCP surface. A tunnel gives network reachability, not a grant. MCP discovery and calls use the same scoped tool filter. |
| Desktop hardware | Playback, recording and file pickers stay local. [Direct 1:1 calls](CALLING.md#remote-desktop-preview) use the answering computer's microphone, speaker and optional camera. Each desktop posts [its own notifications](#updates-and-settings). |

Focus and read leases expire per connection after 25 seconds. The WhatsApp
account still shares a single contact presence subscription and activation
target. This is not a multi-user deployment.

## Rollout checklist

1. **Rehearse with `--demo`.** Check that diagnostics reports the server PID,
   the desktop displays fictional chats, and the client profile contains no
   `brazap.db`. Restart the service and confirm the history is still there.
2. **Cut over once.** Stop the local owner, preserve an offline backup, then
   migrate or pair as described above. Verify recent and older messages,
   saved stickers and locked-chat visibility before enabling agents.
3. **Enable unattended access.** Start with a read-only grant. Close the
   desktop and check `get_status` from the agent, then reboot the VPS and
   confirm service startup, tunnel recovery and OAuth client reconnection.
   Grant actions only to agents that need them.
4. **Rollback.** Stop the VPS service and tunnel first. If using the migrated
   session, bring the latest stopped database back to the original machine
   before launching locally. An old backup lacks subsequent messages and
   protocol state. A newly paired VPS is a separate linked device and can
   be unlinked from the phone.
