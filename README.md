# Remote Play

One app for remote desktop, low-latency game streaming and a game library: a Windows PC as the host, an Android phone as the controller.

Plan and architecture: see the project plan doc. This repo is built one phase at a time.

| Folder | What it is |
| --- | --- |
| `host/` | Rust library + console host: screen capture and video encoding on NVIDIA, Intel or AMD graphics or the processor (via ffmpeg), PC sound capture, mouse/keyboard injection, clipboard, pairing and TLS |
| `desktop/` | The PC app (Tauri 2): tray icon, starts with Windows, pairing QR, paired phones, settings. Runs the host library inside |
| `docs/ai-studio-prompt.md` | Complete spec for the phone app. Paste it into Google AI Studio to build or update the APK |
| `android/` | Older hand-written reference app (protocol v2, Phase 1.5). Not compatible with the Phase 2 PC app; use the AI Studio prompt |

## Roadmap

1. Phase 1: LAN video proof (done)
2. Phase 1.5: security: QR pairing, pinned TLS 1.3, automatic firewall rule (done)
3. Phase 2: control from the phone (touch, keyboard, mouse), PC sound, shared clipboard, PC app (done)
4. Phase 3: away from home: VPN (Tailscale, ZeroTier, Radmin VPN) + router port (UPnP) routes, route switches, adaptive bitrate, brute-force guard, Opus audio (built, testing)
5. Phase 4: game mode: virtual Xbox 360 controllers (ViGEmBus), on-screen gamepad and Bluetooth controllers on the phone, H.265 option (built, testing)
6. Phase 5: game library: Steam and Epic scan, games added by hand, cover art on the phone, start from the phone (built, testing)
7. Phase 6: polish: file transfer both ways, monitor switching from the phone (built, testing)

8. Lock screen and admin prompts: a Windows service that lets devices you choose unlock the PC, sign in after a restart and answer admin prompts (built, testing). Design: [docs/service-design.md](docs/service-design.md)

9. Any PC as the host: Intel and AMD graphics next to NVIDIA, a slower mode for PCs without any of them, Windows 10, waking a sleeping monitor (built, Intel and AMD not yet tried on real hardware)

Not built (each needs its own Windows driver, so they stay out for now): a virtual display that matches the phone's screen, and muting the PC speakers while streaming.

## Running it

Everything between the PC and the phone is encrypted with TLS 1.3, and the PC only accepts phones you paired by scanning its QR code.

### PC

1. Download `RemotePlay-<version>-setup.exe` from [the newest release](https://github.com/lapislui/my-latest-anydesk-plan/releases/latest). ffmpeg is included; nothing else to install. (Test builds: Actions → **Windows PC app** → a green run → `remote-play-pc-installer`, or `remote-play-pc-portable` for no installer.)
2. Run the installer (no admin needed). Remote Play opens and adds an icon to the tray.
   - First start: Windows asks "Do you want to allow this app to make changes?" → **Yes**. That adds a firewall rule for this program only, on Private networks, from your home network only.
   - If the app says your Wi-Fi is Public: Settings → Network & internet → Wi-Fi → your network → Network profile type → **Private**.
3. With no phone paired yet, the window shows a QR code (5 minutes, single use). Later: **Show QR code** pairs another phone.
4. Closing the window keeps it running in the tray. Right-click the tray icon → **Quit** to stop it.

### Updates

- The PC app looks for a new release a minute after it starts and then every 6 hours. It installs it by itself when no device has been connected for 5 minutes and its window is closed, then starts again in the tray. With the window open it shows **Update now** instead. Settings → **Install updates by itself** turns that off; **Check for updates** is below it.
- Lock screen control is a separate program with full rights over the PC, so it never updates silently. The PC app shows **Finish the update**, and Windows asks once. Until then the older one keeps working, and an allowed phone can answer that Windows prompt.
- The portable version can't update itself; it only tells you.
- The phone app can't update itself either: it is built and signed in Google AI Studio. The PC and the phone tell each other their version, and both say so when the phone app has to be built again. Install the new one over the old one.

### Phone

1. Paste `docs/ai-studio-prompt.md` into Google AI Studio and build the APK there.
2. Open Remote Play → **Scan QR code** → point it at the PC window. It pairs and starts streaming.
3. Next time just tap **Connect**.

### Away from home (Phase 3)

The phone tries three routes in order: home Wi-Fi, then your VPN, then a port on your home router.

- **Tailscale (recommended):** install Tailscale on the PC and on the phone, sign in with the same account. Works on mobile data and behind any router, opens nothing to the internet.
- **ZeroTier:** the other VPN a phone can use. Create a network at ZeroTier Central, join it with its network ID on the PC and the phone, and tick both devices as authorized. If Tailscale is running too, the phone gets both addresses and tries Tailscale first.
- **Radmin VPN:** Windows only, there is no Android app, so a phone can't use it. The PC app finds it and lets it through, but it only becomes useful once one PC can control another (next step).
- **One extra permission prompt per VPN:** Windows usually treats VPN networks as Public, where the normal rule doesn't apply. Each VPN gets its own rule: this program and port only, at the PC's address on that VPN, from that VPN's address range only. Leave the VPN's network profile as it is; making it Private would open the PC's file sharing to everyone on that VPN.
- **Connection mode:** Overview → Home Wi-Fi, VPN, Internet or All. The firewall opens only what you pick and the PC app refuses the others too.
- **Router port:** the PC app asks the router (UPnP) to forward port 47900. If your internet provider shares one address between many homes, this can't work and the PC app says so under "Away from home". Pick VPN or Home Wi-Fi as the connection mode to keep it closed.
- Strangers who find the open port can't get in: pinned TLS 1.3 plus the 256-bit device token, and an address that fails 5 times in 10 minutes is ignored.
- Over a VPN or the internet the stream starts at 8 Mbit/s and adjusts to the connection.

### Using it

- Trackpad mode (default): drag to move the pointer, tap = left click, two-finger tap or long press = right click, tap-then-drag = drag, two fingers = scroll.
- Direct touch mode (toolbar → Mode): the pointer goes where you touch.
- Toolbar → Keyboard: phone keyboard with a row of Esc/Tab/Ctrl/Alt/Shift/Win/arrows/F-keys. A Bluetooth or USB keyboard and mouse also work.
- Pinch to zoom the picture (100% to 500%). In trackpad mode the picture follows the pointer; three fingers move it.
- The phone shows what plays on the PC as a media player in its notifications and on the lock screen. Its buttons, Bluetooth earbuds and a watch control the PC, also while the phone is locked.
- PC sound plays on the phone. Text you copy on either side is available on the other.
- Toolbar → Gamepad: on-screen controller. A Bluetooth controller paired to the phone also works. Games see an Xbox 360 controller (install the ViGEmBus driver once; the PC app links to it).
- Toolbar → Games: installed Steam and Epic games plus ones added in the PC app; tap to start.
- Toolbar → Send file: files go to `Downloads\Remote Play` on the PC. PC app → Send a file to the phone: files go to `Download/Remote Play` on the phone.
- Toolbar → Monitor: switch between the PC's monitors.
- Lock screen, sign-in after a restart and admin prompts: off until you turn it on. PC app → Who can connect → **Lock screen and admin prompts**: tick the devices, press **Turn on**, confirm the Windows prompt.

### Settings (PC app)

Control, sound, clipboard, gamepad and start-with-Windows switches; connection routes; quality (Mbit/s), frame rate, monitor, video codec (H.264 / H.265), video chip, port, capture path, custom ffmpeg path. Saved in `%APPDATA%\RemotePlay\settings.json`. The activity log is also written to `%APPDATA%\RemotePlay\remote-play.log`.

Host data (key, paired phones) lives in `%APPDATA%\RemotePlay`. Delete that folder to reset everything. While lock screen control is on, the host data is in `C:\Program Files\Remote Play Service\data` instead, open to administrators only; turning it off moves the data back.

### Console host (optional)

`rph-host.exe` (Actions → **Windows host**) runs the same engine in a terminal. Options: `--pair`, `--unpair-all`, `--bitrate 20`, `--fps 60`, `--display 0`, `--path auto|direct|copy`, `--codec h264|hevc`, `--encoder auto|nvidia|intel|amd|processor`, `--port 47900`, `--ffmpeg <path>`, `--no-firewall`, `--no-audio`, `--no-input`, `--no-clipboard`, `--no-gamepad`, `--no-lan`, `--no-tailscale`, `--no-internet`. Don't run it and the PC app at the same time (same port).

### Troubleshooting

- **"This PC's security key does not match"** on the phone: the host data folder was reset. Unpair on the phone and pair again.
- **"The PC doesn't know this phone"**: it was removed in the PC app. Click **Show QR code** and scan again.
- **"This PC runs a different version"**: the phone app and PC app speak different protocol versions. Update both.
- **"no video from NVIDIA H.264, direct path"** in the activity log: normal on hybrid-graphics laptops; it goes on to the copy path automatically.
- **Which chip makes the picture**: the PC app shows it while streaming ("60 fps · 18.2 Mbit/s · Intel H.264"). Automatic takes NVIDIA first, then the graphics chip that drives the screen, then the processor. Settings → Video chip picks one by hand.
- **"The processor does it"**: no graphics chip could compress the video, so it runs at 30 fps and at most 1080p, and uses a lot of the processor. Update the graphics driver from Intel, AMD or NVIDIA.
- **Clicks don't reach one window**: Windows blocks input into programs running as administrator (and admin prompts). Turning on **Lock screen and admin prompts** covers the prompts; a program that already runs as administrator still needs Remote Play started as administrator.
- **Game doesn't react to the gamepad**: the PC app's Game controller box must say Ready. If it asks for the driver, install ViGEmBus and click "check again".
- **Connection timed out**: PC and phone on different Wi-Fi, the network is set to Public, or you clicked No on the permission prompt (restart the app to be asked again).

## Publishing a new version

1. Raise `version` in `desktop/src-tauri/Cargo.toml` and add a section for it at the top of `CHANGELOG.md`. The app shows that text.
2. If the phone app has to change: raise `PHONE_APP` in `host/src/protocol.rs` and `PHONE_APP_VERSION` in `docs/ai-studio-prompt.md` (a test compares them).
3. Merge to `main`. **Windows PC app** builds and tests it, updates a real installed copy, then signs and publishes the release. Installed apps pick it up within 6 hours. Merging without a new version publishes nothing.

This needs the update key once, as the repository secret `TAURI_SIGNING_PRIVATE_KEY`. If the key is ever lost, installed apps can't take updates any more and need one install by hand with a new key. To take back a bad release, publish a higher version: apps never go back to a lower one.

## Security design

- Host identity: self-signed ECDSA certificate created on first run. The phone pins its SHA-256 fingerprint from the QR code, so no one can impersonate the PC.
- Pairing: the QR carries a single-use 128-bit secret valid for 5 minutes. The phone sends it over TLS together with a new random 256-bit token; the host stores only the token's SHA-256.
- Every later connection: pinned TLS 1.3, then the token. Unknown devices are dropped before any video is sent, with a 1-second delay after each rejection.
- Input, clipboard, gamepad, file and game messages are only accepted after that check, on the encrypted connection. The phone can only start games by id from the PC's own scan, never an arbitrary program. Received file names are stripped of folders and reserved names and never overwrite an existing file. Keys and buttons still held when a phone disconnects are released.
- Updates: the installer must be signed with this project's update key, for exactly the version it claims to be. The public half is in `desktop/src-tauri/tauri.conf.json`; the private half is only in the repository's Actions secrets. This is not a Windows (Authenticode) signature.
- Firewall: inbound allow only for the Remote Play program, TCP on its port, Private profile, local subnet.

## Wire format (v3)

TLS 1.3. Phone sends `RPH3` + kind (1 = token, 2 = pairing) + fields; host answers `RPH3` + status.

Host → phone: `u32 len, u8 type, u64 host_time_us, payload`. Types: 0 video, 1 keyframe, 2 pong, 3 audio (`u32 rate, u8 channels, s16le PCM`, older hosts), 4 clipboard text, 5 host addresses, 6 Opus audio (`u32 rate, u8 channels, packet`), 7 stream info, 8 game library JSON, 9/10/11 file start/data/end, 12 file result, 13 notice, 14 typing spot (`u16 top, u16 bottom` down the streamed monitor, only while the phone's keyboard is open), 15 now playing (JSON), 16 cover (`u32 number, JPEG/PNG`), 17 mouse pointer (`u16 x, u16 y`, only while the phone is zoomed in).

Phone → host: `u8 kind, u16 len, payload`. Kinds: 1 ping, 2 mouse move, 3 mouse position, 4 button, 5 scroll, 6 key (Windows VK), 7 text, 8 clipboard, 9 gamepad, 10 library request, 11 start game, 12/13/14 file start/data/end, 15 monitor, 16 file cancel, 17 phone keyboard open/closed, 18 zoomed in/out, 19 media command, 20 video off/on, 21 phone app version. Details in `host/src/protocol.rs` and `docs/ai-studio-prompt.md`.
