# Voice and video calls

Brazap's first live-call integration supports one-to-one WhatsApp calls. Use the
phone or camera button in a private chat's header. An incoming call offers
**Answer**, or **Answer with audio** / **Answer with video** for a video call.
You can mute your microphone, toggle the camera, minimize the call, or hang up.
Minimizing the call panel opens a separate, always-on-top native window for audio
or video. Drag its header anywhere on the desktop while continuing to use chats.
Its controls share the same call; the return button (or Escape) brings the full
call back to Brazap. Closing the floating window does not hang up. The window is
created on demand and video pixels are shared with the main window.

The system's default microphone, speaker, and camera are used unless you choose
others in **Settings → Calls**, or with the **Devices** button during a call.
The choice belongs to this computer and applies to a call in progress. Allow
camera and microphone access in your operating system. A headset is recommended:
this initial device bridge does not include acoustic echo cancellation.

A chosen microphone or speaker that is disconnected is replaced by the system
default until it returns; the call continues. Without a usable camera, Brazap
sends a synthetic black video feed and keeps looking for one, switching to it
when it appears. You can still send/answer video calls and see the other person
without a webcam. Codec failures, or starting a call without any microphone or
speaker, still report an error.

To find out where sound is going, the call panel shows live microphone and
speaker levels with the name of the device actually in use. **Settings → Calls**
can test the microphone, play a sound on the chosen speaker, and preview the
camera without calling anyone. On Linux the lists show ALSA devices; pick a
specific PipeWire/PulseAudio output in the system's sound settings.

Video keeps its original proportions in the call panel, the floating window and
the video sent; it is scaled, never stretched.

Received video is shown at the size and frame rate the other person's phone
sends, which WhatsApp adjusts to the network; Brazap adds no limit of its own.
The camera is sent at up to 720p and 30 fps. Brazap steps down to 540p or 360p
when the other side keeps losing pictures or this computer cannot keep up, and
tries again later. **Devices** shows the size and frame rate of both directions,
and how many received frames reach the screen. If few frames are received, the
limit is the network or the phone; if many are received but few are on screen, it
is this computer. In remote mode video still goes directly between this computer
and WhatsApp's relay, not through your server.

Call state, duration and outcome are saved in the shared SQLite archive. An
unfinished lifecycle journal is recovered as an interrupted call on restart.
Call audio/video are transient and are not recorded. Device workers and their
bounded queues stop when the call ends; codecs are initialized on demand.

Group calls, screen sharing, and advanced audio processing are
not implemented in this first integration. Incoming group calls are left to your
other linked devices. Meta currently supports user-initiated calls to Cloud API
businesses only from primary or companion iPhone/Android phones, excluding desktop
callers; see [Meta's device eligibility documentation](https://developers.facebook.com/documentation/business-messaging/whatsapp/calling/user-initiated-calls).
Native builds and offline previews do not establish
real-device interoperability; validate an incoming and outgoing call with a
second WhatsApp device before relying on it.

## Remote desktop preview

Use matching desktop and server builds with **Connection mode → Remote server**
or `--connect SSH_HOST`. The server owns WhatsApp signaling. An incoming 1:1
call appears on connected desktops; only the first to answer gets the call.
Declining while it is still ringing declines for everyone. An outbound call
belongs to the computer that started it. Other computers show a status only.

The owner opens a dedicated authenticated control stream over WSS or SSH.
The server grants the call before that desktop opens its microphone and,
only if selected, camera. The desktop runs the codecs and connects directly
to the WhatsApp media relay, **not necessarily to the other person's device**.
Previews stay local. The server and TLS terminator are trusted: signaling
includes per-call secrets. Do not log stream contents. No permanent WhatsApp
credentials are needed on the desktop.

Allow outbound UDP on the desktop. If the relay cannot be reached from that
network, the call fails; there is no automatic media tunnel through the VPS.
Losing the control stream, revoking the owner's WSS credential or closing the
owner process ends the session. There is no automatic handoff to another
microphone. Server MCP clients can inspect call state but cannot operate the
desktop's hardware.

This path is experimental. Demo mode exercises ownership and synthetic video
without contacting WhatsApp or opening real devices. Validate both directions
with a consenting contact before relying on it, particularly when the VPS
and the desktop use different public IPs.

## Local agents

`get_current_call`, `start_call`, `answer_call`, `end_call`, `mute_call`, and
`camera_call` use the same call/session as the desktop. Starting or answering a
call can activate this computer's microphone and camera and contact a real
person. Use exact private-chat identifiers from `list_chats`.

## Offline development

Run `brazap --demo --data-dir <empty-directory>`. Starting a call uses fictional
contacts and no WhatsApp client or physical microphone/camera. Video runs the
same synthetic black source through the bundled H.264 encoder and decoder. Set
`BRAZAP_DEMO_VIDEO=1280x720@30` to send a moving picture of that size and rate
instead (up to 1280 pixels per side and 60 fps). The internal
`simulate_incoming_call` operation is only available for a demo profile and routes
through the normal incoming-offer handler. Calls from known, unlocked chats can
ring even when the global chat-privacy refresh fails; locked chats, unverified
chat visibility, offline offers, and group calls remain excluded.

No automated tests were added. Manual validation uses the demo profile, native
compilation, and user-authorized live calls.

## Implementation references

The integration uses the pinned SDK's
[`Voip::call` / `Voip::accept`](https://github.com/oxidezap/whatsapp-rust/blob/b84f2af3d4029612a3c0cd45823bced1ee4614eb/src/client/voip.rs),
[`CallHandle`](https://github.com/oxidezap/whatsapp-rust/blob/b84f2af3d4029612a3c0cd45823bced1ee4614eb/src/voip/facade.rs),
and [audio/video endpoint contracts](https://github.com/oxidezap/whatsapp-rust/blob/b84f2af3d4029612a3c0cd45823bced1ee4614eb/wacore/src/voip_control/ports.rs).
The optional `voip` feature handles signaling, encryption, codecs for audio and
native relay transport. CPAL provides native PCM devices; Nokhwa captures the
camera; OpenH264 encodes/decodes video. Rune `Pixels` renders replaceable preview
frames without keeping an image cache entry for every frame.
