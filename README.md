# Remote Play

One app for remote desktop, low-latency game streaming and a game library: a Windows PC as the host, an Android phone as the controller.

Plan and architecture: see the project plan doc. This repo is built one phase at a time.

| Folder | What it is |
| --- | --- |
| `host/` | Rust library + console host: screen capture and NVIDIA H.264 encoding (via ffmpeg), PC sound capture, mouse/keyboard injection, clipboard, pairing and TLS |
| `desktop/` | The PC app (Tauri 2): tray icon, starts with Windows, pairing QR, paired phones, settings. Runs the host library inside |
| `docs/ai-studio-prompt.md` | Complete spec for the phone app. Paste it into Google AI Studio to build or update the APK |
| `android/` | Older hand-written reference app (protocol v2, Phase 1.5). Not compatible with the Phase 2 PC app; use the AI Studio prompt |

## Roadmap

1. Phase 1: LAN video proof (done)
2. Phase 1.5: security: QR pairing, pinned TLS 1.3, automatic firewall rule (done)
3. Phase 2: control from the phone (touch, keyboard, mouse), PC sound, shared clipboard, PC app (done)
4. Phase 3: away from home: Tailscale + router port (UPnP) routes, adaptive bitrate, brute-force guard, Opus audio (built, testing)
5. Phase 4: game mode: virtual display, virtual gamepads, on-screen controls, HEVC, mute PC speakers via a virtual audio device
6. Phase 5: game library: Steam/Epic import, cover art, launch from phone
7. Phase 6: polish: background service (control UAC prompts and the lock screen), auto-update, file transfer, multi-monitor

## Running it

Everything between the PC and the phone is encrypted with TLS 1.3, and the PC only accepts phones you paired by scanning its QR code.

### PC

1. GitHub → Actions → **Windows PC app** → latest green run → download `remote-play-pc-installer` (or `remote-play-pc-portable` if you prefer no installer). ffmpeg is included; nothing else to install.
2. Run the installer (no admin needed). Remote Play opens and adds an icon to the tray.
   - First start: Windows asks "Do you want to allow this app to make changes?" → **Yes**. That adds a firewall rule for this program only, on Private networks, from your home network only.
   - If the app says your Wi-Fi is Public: Settings → Network & internet → Wi-Fi → your network → Network profile type → **Private**.
3. With no phone paired yet, the window shows a QR code (5 minutes, single use). Later: **Show QR code** pairs another phone.
4. Closing the window keeps it running in the tray. Right-click the tray icon → **Quit** to stop it.

### Phone

1. Paste `docs/ai-studio-prompt.md` into Google AI Studio and build the APK there.
2. Open Remote Play → **Scan QR code** → point it at the PC window. It pairs and starts streaming.
3. Next time just tap **Connect**.

### Away from home (Phase 3)

The phone tries three routes in order: home Wi-Fi, then Tailscale, then a port on your home router.

- **Tailscale (recommended):** install Tailscale on the PC and on the phone, sign in with the same account. Works on mobile data and behind any router, opens nothing to the internet.
- **Choose the routes:** Settings → "Phones may connect through": Home Wi-Fi, Tailscale, Internet. The firewall rule opens only the ticked ones and the PC app refuses the others too.
- **Router port:** the PC app asks the router (UPnP) to forward port 47900. If your internet provider shares one address between many homes, this can't work and the PC app says so under "Away from home". Turn it off in Settings if you only want Tailscale.
- Strangers who find the open port can't get in: pinned TLS 1.3 plus the 256-bit device token, and an address that fails 5 times in 10 minutes is ignored.
- Over Tailscale or the internet the stream starts at 8 Mbit/s and adjusts to the connection.

### Using it

- Trackpad mode (default): drag to move the pointer, tap = left click, two-finger tap or long press = right click, tap-then-drag = drag, two fingers = scroll.
- Direct touch mode (toolbar → Mode): the pointer goes where you touch.
- Toolbar → Keyboard: phone keyboard with a row of Esc/Tab/Ctrl/Alt/Shift/Win/arrows/F-keys. A Bluetooth or USB keyboard and mouse also work.
- PC sound plays on the phone. Text you copy on either side is available on the other.

### Settings (PC app)

Control, sound, clipboard and start-with-Windows switches; quality (Mbit/s), frame rate, monitor, port, capture path, custom ffmpeg path. Saved in `%APPDATA%\RemotePlay\settings.json`. The activity log is also written to `%APPDATA%\RemotePlay\remote-play.log`.

Host data (key, paired phones) lives in `%APPDATA%\RemotePlay`. Delete that folder to reset everything.

### Console host (optional)

`rph-host.exe` (Actions → **Windows host**) runs the same engine in a terminal. Options: `--pair`, `--unpair-all`, `--bitrate 20`, `--fps 60`, `--display 0`, `--path auto|direct|copy`, `--port 47900`, `--ffmpeg <path>`, `--no-firewall`, `--no-audio`, `--no-input`, `--no-clipboard`. Don't run it and the PC app at the same time (same port).

### Troubleshooting

- **"This PC's security key does not match"** on the phone: the host data folder was reset. Unpair on the phone and pair again.
- **"The PC doesn't know this phone"**: it was removed in the PC app. Click **Show QR code** and scan again.
- **"This PC runs a different version"**: the phone app and PC app speak different protocol versions. Update both.
- **No frames from the direct path**: normal on hybrid-graphics laptops; it falls back to the copy path automatically.
- **Clicks don't reach one window**: Windows blocks input into programs running as administrator (and UAC prompts) unless Remote Play also runs as administrator. A background service in Phase 6 fixes this.
- **Connection timed out**: PC and phone on different Wi-Fi, the network is set to Public, or you clicked No on the permission prompt (restart the app to be asked again).

## Security design

- Host identity: self-signed ECDSA certificate created on first run. The phone pins its SHA-256 fingerprint from the QR code, so no one can impersonate the PC.
- Pairing: the QR carries a single-use 128-bit secret valid for 5 minutes. The phone sends it over TLS together with a new random 256-bit token; the host stores only the token's SHA-256.
- Every later connection: pinned TLS 1.3, then the token. Unknown devices are dropped before any video is sent, with a 1-second delay after each rejection.
- Input and clipboard messages are only accepted after that check, on the encrypted connection. Keys and buttons still held when a phone disconnects are released.
- Firewall: inbound allow only for the Remote Play program, TCP on its port, Private profile, local subnet.

## Wire format (v3)

TLS 1.3. Phone sends `RPH3` + kind (1 = token, 2 = pairing) + fields; host answers `RPH3` + status.

Host → phone: `u32 len, u8 type, u64 host_time_us, payload`. Types: 0 video, 1 keyframe, 2 pong, 3 audio (`u32 rate, u8 channels, s16le PCM`, older hosts), 4 clipboard text, 5 host addresses, 6 Opus audio (`u32 rate, u8 channels, packet`).

Phone → host: `u8 kind, u16 len, payload`. Kinds: 1 ping, 2 mouse move, 3 mouse position, 4 button, 5 scroll, 6 key (Windows VK), 7 text, 8 clipboard. Details in `host/src/protocol.rs` and `docs/ai-studio-prompt.md`.
