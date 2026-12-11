# Remote Play

One app for remote desktop, low-latency game streaming and a game library: a Windows PC as the host, an Android phone as the controller.

Plan and architecture: see the project plan doc. This repo is built one phase at a time.

| Folder | What it is |
| --- | --- |
| `host/` | Windows host, Rust. Phase 1: captures the screen, encodes H.264 on the NVIDIA GPU, streams it over the LAN |
| `android/` | Android app, Kotlin. Phase 1: connects to the host, decodes with low-latency MediaCodec, shows stats |

## Roadmap

1. Phase 1: LAN video proof (done)
2. Phase 1.5: security: QR pairing, pinned TLS 1.3, automatic firewall rule (done)
3. Phase 2: input (touch, mouse, keyboard), PC audio, shared clipboard, Tauri desktop app on the PC
4. Phase 3: internet: QUIC, IPv6/UPnP reachability, dynamic DNS, FEC, adaptive bitrate
5. Phase 4: game mode: virtual display, virtual gamepads, on-screen controls, HEVC
6. Phase 5: game library: Steam/Epic import, cover art, launch from phone
7. Phase 6: polish: installer and service, auto-update, file transfer, multi-monitor

## Running it (secure version)

Everything between the PC and the phone is encrypted with TLS 1.3, and the PC only accepts phones you paired by scanning its QR code. Nothing else on your Wi-Fi can connect or watch.

### PC

1. Install ffmpeg once: `winget install -e --id Gyan.FFmpeg` (then open a new PowerShell window).
2. Download the host: GitHub → Actions → **Windows host** → latest green run → `rph-host-windows`. Unzip `rph-host.exe` into a folder of its own, for example `C:\RemotePlay`.
3. Double-click `rph-host.exe` (or run it from PowerShell to see the log).
   - First run: Windows asks "Do you want to allow this app to make changes?" → **Yes**. That adds a firewall rule for this program only, on Private networks, from your home network only.
   - If Windows says your Wi-Fi is Public, switch it: Settings → Network & internet → Wi-Fi → your network → Network profile type → **Private**.
4. With no phone paired yet, the window shows a QR code for 5 minutes.

### Phone

1. Install the APK: GitHub → Actions → **Android APK** → latest green run → `remote-play-apk`.
2. Open Remote Play → **Scan QR code** → point it at the PC screen. Done: it pairs and starts streaming.
3. Next time just tap **Connect**.

### Options

`--pair` (pair another phone), `--unpair-all`, `--bitrate 20`, `--fps 60`, `--display 0`, `--path auto|direct|copy`, `--port 47900`, `--ffmpeg <path>`, `--no-firewall`.

Host data (key, paired phones) lives in `%APPDATA%\RemotePlay`. Delete that folder to reset everything.

### Troubleshooting

- **"this PC's security key does not match"** on the phone: the host data folder was reset. Unpair on the phone and pair again.
- **"the PC doesn't know this phone"**: run the host with `--pair` and scan again.
- **No frames from the direct path**: normal on hybrid-graphics laptops; it falls back to the copy path automatically.
- **Connection timed out**: PC and phone on different Wi-Fi, the network is set to Public, or you clicked No on the permission prompt (restart the host to be asked again).

## Security design

- Host identity: self-signed ECDSA certificate created on first run. The phone pins its SHA-256 fingerprint from the QR code, so no one can impersonate the PC.
- Pairing: the QR carries a single-use 128-bit secret valid for 5 minutes. The phone sends it over TLS together with a new random 256-bit token; the host stores only the token's SHA-256.
- Every later connection: pinned TLS 1.3, then the token. Unknown devices are dropped before any video is sent, with a 1-second delay after each rejection.
- Firewall: inbound allow only for `rph-host.exe`, TCP on its port, Private profile, local subnet.

## Wire format

TLS 1.3. Phone sends `RPH2` + kind (1 = token, 2 = pairing) + fields; host answers `RPH2` + status. Then host sends `u32 len, u8 flags, u64 host_time_us, payload` (flag 1 keyframe, 2 pong) and the phone sends 9-byte pings. See `host/src/protocol.rs`.
