# Remote Play

One app for remote desktop, low-latency game streaming and a game library: a Windows PC as the host, an Android phone as the controller.

Plan and architecture: see the project plan doc. This repo is built one phase at a time.

| Folder | What it is |
| --- | --- |
| `host/` | Windows host, Rust. Phase 1: captures the screen, encodes H.264 on the NVIDIA GPU, streams it over the LAN |
| `android/` | Android app, Kotlin. Phase 1: connects to the host, decodes with low-latency MediaCodec, shows stats |

## Phase 1: LAN video proof

Goal: the laptop screen shows on the phone at 1080p60, with low delay, over home Wi-Fi.

Phase 1 uses `ffmpeg.exe` for capture and encode (its `ddagrab` + `h264_nvenc`), so we can measure the phone side first. Later phases replace ffmpeg with native Rust capture and encode.

### 1. Set up the PC (once)

1. Install Rust from https://rustup.rs (default options; let it install the Visual Studio C++ build tools).
2. Download ffmpeg: https://www.gyan.dev/ffmpeg/builds/ → `ffmpeg-release-full.7z`. Extract it to `C:\ffmpeg`, so `C:\ffmpeg\bin\ffmpeg.exe` exists.
3. Update the NVIDIA driver (GeForce Experience / NVIDIA app). NVENC in recent ffmpeg needs a recent driver.
4. Check ffmpeg sees what we need, in PowerShell:

   ```powershell
   C:\ffmpeg\bin\ffmpeg.exe -hide_banner -filters | Select-String ddagrab
   C:\ffmpeg\bin\ffmpeg.exe -hide_banner -encoders | Select-String h264_nvenc
   ```

   Both lines must print something.

### 2. Run the host

```powershell
cd host
cargo run --release -- --ffmpeg C:\ffmpeg\bin\ffmpeg.exe
```

The first build takes a minute. It prints a line like `in the phone app, enter: 192.168.1.20:47900`. The first time, Windows Firewall asks about network access: allow it on **Private** networks.

Options: `--bitrate 20` (Mbit/s), `--fps 60`, `--display 0` (which monitor), `--path auto|direct|copy`, `--port 47900`.

### 3. Build and install the phone app

1. Open the `android` folder in Android Studio (File → Open). Let it sync; it downloads the Android SDK pieces it needs.
2. Plug in the phone with USB debugging on, pick it in the device list, press Run ▶.

### 4. Test

1. Phone and PC on the same Wi-Fi (5 GHz if you have it).
2. Open **Remote Play** on the phone, type the address the host printed, tap Connect.
3. The overlay shows: received fps, shown fps, Mbit/s, decode time, network round-trip, decoder name, low-latency level.

Pass for Phase 1:

- Shown fps stays near 60.
- Decode avg under about 10 ms.
- Glass-to-glass under 50 ms: open an online stopwatch with milliseconds on the PC, take one photo showing both the PC screen and the phone, subtract the two times. Do this 3 times.

Send back: a screenshot of the phone overlay, the host window text, and the 3 stopwatch differences.

### Troubleshooting

- **Host says "no frames from the direct path; trying the next one"**: expected on hybrid-graphics laptops. The copy path adds a few ms but works. To force it: `--path copy`.
- **`ddagrab` not found**: ffmpeg is too old or the "essentials" build; use the "full" build from gyan.dev.
- **`h264_nvenc` errors like "driver does not support the required nvenc API version"**: update the NVIDIA driver.
- **Phone says connection timed out**: wrong IP, different Wi-Fi, or Windows Firewall blocked it (Windows Security → Firewall → Allow an app → `rph-host`, tick Private).
- **Black screen on the phone with fps counting**: the screen may be on the integrated GPU; try `--path copy`.

## Wire format (Phase 1)

TCP, big-endian. Host sends `RPH1` + version byte, then messages `u32 len, u8 flags, u64 host_time_us, payload` (flag 1 = keyframe, 2 = pong). The phone sends 9-byte pings `u8 1, u64 phone_time_us`. Phase 3 replaces this with encrypted QUIC.
