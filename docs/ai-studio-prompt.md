Build (or update) a native Android app in Kotlin with Jetpack Compose, called "Remote Play". It pairs once with my Windows PC by scanning a QR code, then connects over an encrypted TLS 1.3 socket: on home Wi-Fi directly, and away from home through Tailscale (a separate VPN app the user installs on the phone) or through a port the PC opened on the home router. It shows the PC screen full screen with the lowest possible latency (H.264 or H.265), plays the PC's sound, lets me control the PC's mouse and keyboard from the phone, shares the clipboard both ways, turns the phone into an Xbox-style game controller (on-screen or a Bluetooth controller paired to the phone), shows the PC's installed games and starts them, sends files both ways, and switches between the PC's monitors.

Target phone: Samsung Galaxy A31, Android 12, MediaTek Helio P65. minSdk 29, targetSdk 35. No backend, no Firebase, no login, no analytics, no ads. Permissions: INTERNET and VIBRATE only (the QR scanner needs no camera permission, files are picked with the system file picker and saved through MediaStore, which need no storage permission). Extra dependency allowed: io.coil-kt:coil-compose:2.7.0 for game cover pictures.

The PC side already exists and is fixed (protocol version 3, "RPH3", with the game, file and monitor messages added in PC app 0.4). The protocol below must be implemented byte for byte, or the PC will reject the phone. All integers are big-endian unless the text says otherwise.

==================================================
SCREENS
==================================================

1. Home screen, NOT paired yet:
   - Short text: "Pair this phone with your PC once. On the PC, open Remote Play and click 'Show QR code'."
   - Button "Scan QR code": use Google's code scanner from Play services
     (dependency com.google.android.gms:play-services-code-scanner:16.1.0,
     GmsBarcodeScanning.getClient(context, GmsBarcodeScannerOptions with FORMAT_QR_CODE).startScan()).
     On success, take the barcode's rawValue as the pairing link. Show an error on failure or cancel.
   - A text field "Or paste the pairing link" plus a "Pair" button, as a fallback.
   - Validate the link (format below) before connecting. Show "That is not a Remote Play pairing code." if invalid.
   - After the PC accepts the pairing, save the paired PC (see STORAGE) and go straight to the stream screen.

2. Home screen, paired:
   - Text: "Paired with <hostName>. The connection is encrypted and only this phone is allowed in."
   - The saved routes, one per line: "Home Wi-Fi: <lan>", "Tailscale: <ts>" and "Internet: <wan>" (only the
     ones that are saved). An "Edit" button lets the user correct the home Wi-Fi address (IP:port).
   - "Connection mode": a segmented switch with four choices, saved in SharedPreferences as connectionMode:
     "Home Wi-Fi" (value "l", the default), "Tailscale" ("t"), "Internet" ("i") and "Automatic" ("auto").
     The user picks it by hand; the app never changes it on its own. Under the switch show one line:
     - Home Wi-Fi: "Connects only over your home Wi-Fi (<lan>)."
     - Tailscale: "Connects only through Tailscale (<ts>). Turn Tailscale on in its app first." If no
       Tailscale address is saved: "No Tailscale address yet: install Tailscale on the PC and connect once
       at home."
     - Internet: "Connects only through your router's internet address (<wan>)." If none saved: "No internet
       address yet: choose Internet or All in the PC app's Connection mode and connect once at home."
     - Automatic: "Tries home Wi-Fi, then Tailscale, then internet."
     If the chosen letter is not in allowedRoutes (see message type 5), show in orange: "The PC currently
     doesn't allow this mode. Pick the same mode in the PC app's Connection mode box."
   - Button "Connect" opens the stream screen.
   - Button "Unpair and pair again" deletes the saved pairing.
   - A "Settings" section, saved in SharedPreferences:
     - Touch mode: "Trackpad" (default) or "Direct touch".
     - Trackpad speed: slider 0.5 to 3.0, default 1.5.
     - Play PC sound: on by default.
     - Share clipboard: on by default.
     - Show stats: off by default.
     - Show gamepad when a stream starts: off by default.
     - Gamepad opacity: slider 20% to 100%, default 60%.
     - Vibrate on gamepad buttons: on by default.

3. Stream screen:
   - Landscape (sensorLandscape), full-screen immersive (hide status and navigation bars), keep the screen on.
   - Video in an Android SurfaceView. Put the SurfaceView inside a custom FrameLayout subclass named
     RemoteInputView (see INPUT) and show it with AndroidView. Do NOT use TextureView, ExoPlayer, Media3,
     VideoView or WebView.
   - Center the video and letterbox it to its aspect ratio (16:9 video on a 20:9 screen must not stretch).
   - A small round semi-transparent button in the top-right corner opens a toolbar overlay (a row of icon
     buttons with text labels, horizontally scrollable if it does not fit) with: Keyboard, Route (shows the connection mode, tap to pick another; see CONNECTION step 0), Mode (shows
     "Trackpad" or "Direct touch", tap to switch), Gamepad on/off, Games, Send file, Monitor (only when the PC
     reports more than one monitor; shows "Monitor 1 of 2", tap for the next), Sound on/off, Send clipboard
     to PC, Stats on/off, Disconnect. The toolbar hides after 4 seconds without use.
   - While a file transfer runs, a small bar at the bottom-center shows "Sending <name> 45%" or
     "Receiving <name> 45%" with a Cancel (×) button (see FILES).
   - Stats overlay in the top-left corner when enabled (see STATS).
   - Phone Back button: show a dialog "Disconnect from <hostName>?" with Disconnect and Cancel.
   - On any error show a clear message and a Back button. Never crash; catch every exception.
   - AUTO-RECONNECT: if the connection drops while streaming (end of stream, IOException, socket reset,
     write failure) and the user did not choose Disconnect, do NOT show the error dialog. Keep the last video
     frame on screen with a centered overlay "Reconnecting…" and a Cancel button. Release the decoder and
     AudioTrack, then try a normal connect (hello kind 1 with the saved token; never pair again) right away,
     then every 2 seconds, for up to 60 seconds. On success resume streaming (new decoder from the next
     keyframe). Only if status 1, 2, 3 or 4 comes back, or 60 seconds pass, or the user taps Cancel, show the
     error dialog. Also reconnect the same way when the app returns to the foreground.

==================================================
PAIRING LINK (what the QR code contains)
==================================================

rph://pair?a=<IP:port>&f=<fingerprint>&s=<secret>&n=<hostName>[&t=<IP:port>][&w=<IP:port>]

- a: PC address on the home network, e.g. 192.168.1.18:47900 (port defaults to 47900 if missing)
- t: optional, the PC's Tailscale address, e.g. 100.101.102.103:47900
- w: optional, the home router's internet address with the forwarded port, e.g. 103.176.11.142:47900
- f: SHA-256 of the PC's TLS certificate, 64 lowercase hex characters
- s: one-time pairing secret, 32 hex characters = 16 bytes
- n: PC name (letters, digits, dashes)
Reject the link if the scheme is not "rph", the host part is not "pair", f is not 64 hex chars, or s is not 32 hex chars.

==================================================
STORAGE
==================================================

Save: lanAddress (from a), tailscaleAddress (from t, may be empty), internetAddress (from w, may be empty),
fingerprint, hostName, and a 32-byte device token.
- The token is created with SecureRandom when pairing starts, and is only saved after the PC answers status 0.
- Encrypt the token with an AES-256-GCM key kept in the Android Keystore
  (KeyGenParameterSpec, alias "rph_token_key", BLOCK_MODE_GCM, ENCRYPTION_PADDING_NONE).
  Store base64(iv + ciphertext) in SharedPreferences. Never store the token in plain text and never log it.

==================================================
CONNECTION (TLS 1.3 with a pinned certificate)
==================================================

0. ROUTES. The route comes from connectionMode, chosen by hand (see the paired home screen):
   - "l": only lanAddress (connect timeout 3 s). "t": only tailscaleAddress (6 s). "i": only internetAddress
     (8 s). Never fall back to another route in these modes, and do not skip the chosen route because of
     allowedRoutes (just try it; the PC refuses it if that mode is off there).
   - "auto": try home Wi-Fi (1.5 s), then Tailscale (4 s), then internet (5 s), skipping empty ones and ones
     not in allowedRoutes; the first that completes steps 1 to 6 wins.
   While connecting show "Connecting via home Wi-Fi…", "…via Tailscale…" or "…via internet…". Show the
   route in use in the stats overlay. A pinned-certificate mismatch or a status 1–4 answer stops at once
   (show that error). If the chosen route fails (connect timeout, refused or reset), show for the mode:
   - l: "Couldn't reach <hostName> on home Wi-Fi. Use the same Wi-Fi as the PC, and check that the PC app's
     Connection mode is Home Wi-Fi or All."
   - t: "Couldn't reach <hostName> through Tailscale. Turn Tailscale on in its app on this phone (same account
     as the PC), check the PC shows Connected in Tailscale, and that the PC app's Connection mode is
     Tailscale or All."
   - i: "Couldn't reach <hostName> over the internet. The PC app's Connection mode must be Internet or All and
     its router port must say open."
   - auto: "Couldn't reach <hostName> any way. At home use the same Wi-Fi as the PC; away from home turn on
     Tailscale on this phone."
   Pairing ignores connectionMode: it tries the link's a address (home Wi-Fi, 3 s) first, then t (6 s), then w
   (8 s), whichever are present, and uses the first that answers (the PC lets home Wi-Fi in while its QR
   code shows, in every mode). After pairing, save t and w from the link, and keep streaming on the
   connection that paired. If the saved connectionMode is "t" and the link had no t, show once: "The PC's
   code had no Tailscale address. Start Tailscale on the PC; the address is saved on the next connection."
   Auto-reconnect uses only
   the chosen mode's route (all three in "auto").
   While streaming, the toolbar has a "Route: <Home Wi-Fi|Tailscale|Internet|Automatic>" button that opens
   the same four choices; picking another one saves it, disconnects cleanly and connects again with it
   (show "Switching to <mode>…").
1. Open a plain TCP Socket to the address: the route's connect timeout, TCP_NODELAY on, receive buffer 1 MB, read timeout 10 s.
2. Wrap it with SSLSocketFactory.createSocket(socket, host, port, true). Set enabledProtocols = ["TLSv1.3"].
3. Use an SSLContext("TLS") initialised with a custom X509TrustManager that trusts exactly one certificate:
   in checkServerTrusted compute SHA-256 of chain[0].getEncoded(), lowercase hex, and compare with the saved
   fingerprint using MessageDigest.isEqual. Throw CertificateException on mismatch. Do not use the system
   trust store. Do not do hostname verification (the certificate is self-signed; the pin is the check).
4. If the handshake fails with SSLException, show: "This PC's security key does not match the paired one.
   If you reinstalled Remote Play on the PC, unpair and pair again."
5. Send the hello:
   - Normal connect: ASCII "RPH3", byte 1, then the 32-byte token.               (37 bytes)
   - Pairing:        ASCII "RPH3", byte 2, then the 16-byte secret from the link,
                     then the new 32-byte token, then 1 byte name length, then the
                     device name in UTF-8 (Build.MODEL, cut to at most 64 bytes).
6. Read the 5-byte reply: ASCII "RPH3" then a status byte.
   - 0 = OK. Continue. (If pairing, save the pairing now.)
   - 1 = "The PC doesn't know this phone. Unpair and pair again."
   - 2 = "The PC isn't in pairing mode. In Remote Play on the PC click 'Show QR code' and scan the new code."
   - 3 = "Pairing code is wrong or expired (codes last 5 minutes). Scan the new QR code."
   - 4 = "The PC rejected the request. Make sure the phone app and the PC app are both up to date."
   - anything else = "The PC rejected the request (status N)."
   If the first 4 bytes are not "RPH3": "This PC runs a different version of Remote Play. Update the PC app."
   For any non-zero status, close the connection.
7. Set the read timeout back to 0 (no timeout).

==================================================
MESSAGES FROM THE PC (inside TLS)
==================================================

Repeated forever: u32 payloadLength, u8 type, u64 hostTimeUs, then payloadLength bytes (13-byte header).
Reject payloadLength above 16 MB (close with an error). Skip the payload of any unknown type.

- type 0 = video frame, type 1 = video keyframe. Payload = exactly one complete access unit in Annex-B
  format (00 00 00 01 start codes), H.264 or H.265 as the last type 7 message said (H.264 if no type 7 came
  yet). H.264 keyframes start with SPS and PPS; H.265 keyframes start with VPS, SPS and PPS.
- type 2 = pong. Payload = the 8 bytes the phone sent in its ping. Round-trip time = now minus that value.
- type 3 = raw PCM audio from older PC versions: skip it.
- type 6 = audio. Payload = u32 sampleRate (big-endian), u8 channels, then one Opus packet (10 ms of sound;
  usually 48000 Hz, 2 channels). See SOUND.
- type 4 = clipboard text copied on the PC, UTF-8.
- type 5 = the PC's current addresses, sent once right after the OK reply: UTF-8 lines "key=value" separated
  by "\n", keys lan, routes, ts and wan (ts and wan only when available). Save lan as lanAddress, ts as
  tailscaleAddress and wan as internetAddress; when ts or wan is missing, keep the saved value.
  routes lists the routes the PC allows as letters: l = home Wi-Fi, t = Tailscale, i = internet (e.g. "lt").
  Save it as allowedRoutes and, from then on, skip routes whose letter is missing (if it was never received,
  try all). Show the allowed routes on the paired home screen. This keeps
  the routes up to date without pairing again (for example when the home internet address changes).
  The PC also starts at a lower quality when the phone connects over Tailscale or the internet; nothing
  to do on the phone for that.
- type 7 = stream info, sent right before the first video frame of every (re)started stream: UTF-8 lines
  "key=value" separated by "\n": codec (h264 or hevc), display (index of the monitor being streamed, from 0),
  displays (number of monitors), gamepad (ready, missing or off). If codec differs from the decoder's
  current codec, release the decoder and create a new one for that codec from the next keyframe (see
  DECODING). Keep display/displays for the Monitor button and gamepad for the GAMEPAD section.
- type 8 = game library: UTF-8 JSON array of objects {"id","name","source","art","art2"}; source is "steam",
  "epic" or "custom"; art and art2 are picture URLs or "" (see GAMES).
- type 9 = a file from the PC starts: u32 fileId, u64 size, then the file name in UTF-8 (see FILES).
- type 10 = file data: u32 fileId, then up to 60000 bytes.
- type 11 = the file from the PC is complete: u32 fileId.
- type 12 = result for a file the phone sent: u32 fileId, u8 ok (1 = saved, 0 = failed), then a UTF-8
  message (the path where the PC saved it, or the reason it failed).
- type 13 = notice: UTF-8 text to show as a short Toast (e.g. "Starting Dota 2").

==================================================
MESSAGES TO THE PC (inside TLS)
==================================================

Every message: u8 kind, u16 payloadLength, then the payload.

| kind | meaning        | payload                                                                 |
|------|----------------|-------------------------------------------------------------------------|
| 1    | ping           | u64 System.nanoTime()/1000                                               |
| 2    | mouse move     | i16 dx, i16 dy (relative pixels; positive = right / down)               |
| 3    | mouse position | u16 x, u16 y: 0..65535 across the PC screen (0,0 top-left)              |
| 4    | mouse button   | u8 button (1 left, 2 right, 3 middle), u8 pressed (1 down, 0 up)        |
| 5    | scroll         | i16 vertical, i16 horizontal; 120 = one wheel notch; positive = up / right |
| 6    | key            | u16 Windows virtual-key code, u8 pressed (1 down, 0 up)                 |
| 7    | type text      | UTF-8 text, at most 4000 bytes per message (split longer text)          |
| 8    | clipboard      | UTF-8 text for the PC clipboard, at most 60000 bytes (skip larger)      |
| 9    | gamepad        | u8 pad (0..3), u16 buttons, u8 leftTrigger, u8 rightTrigger, i16 leftX, i16 leftY, i16 rightX, i16 rightY (13 bytes; Y positive = up) |
| 10   | game library   | empty payload: asks the PC for its game list (answer: type 8)          |
| 11   | start game     | UTF-8 game id from the list                                             |
| 12   | file start     | u32 fileId, u64 size, UTF-8 file name                                   |
| 13   | file data      | u32 fileId, then at most 60000 bytes                                    |
| 14   | file end       | u32 fileId                                                              |
| 15   | monitor        | u8 monitor index to stream (0 = first)                                  |
| 16   | file cancel    | u32 fileId: stop a transfer in either direction                          |

Example: a ping is 11 bytes: 01 00 08 then the 8-byte time. A left click is two messages: 04 00 02 01 01 and 04 00 02 01 00.

All sending happens on ONE writer thread that owns the SSLSocket's output stream (wrapped in a
BufferedOutputStream). Other code puts byte arrays on a LinkedBlockingQueue; the writer takes one, then
drains whatever else is queued, writes all of it, and flushes. Never write to the socket from the UI thread.
Send a ping every second.

==================================================
INPUT
==================================================

RemoteInputView (the FrameLayout holding the SurfaceView) handles all touch, keyboard and mouse input in
plain Android View code (override onTouchEvent, onCreateInputConnection, onCapturedPointerEvent,
onGenericMotionEvent). It knows the rectangle where the video is drawn (after letterboxing).

Trackpad mode (default). The phone screen is a laptop touchpad:
- One finger moves: send kind 2 with dx, dy = finger movement in pixels times the trackpad speed setting.
  Keep the fractional remainder for the next event. Clamp each value to -32768..32767.
- One-finger tap (finger down less than 200 ms and moved less than 10 dp): left click.
- Tap, then touch again within 300 ms and move: drag. Send left button down when the second touch starts
  moving, moves while dragging, left button up when the finger lifts.
- Two-finger tap (both fingers down less than 250 ms, little movement): right click.
- Long press, one finger, 600 ms without moving: right click (vibrate briefly).
- Two-finger drag: scroll. vertical = round(finger movement down in pixels * 2), horizontal =
  round(finger movement left in pixels * 2), so content follows the fingers like on a phone. Send kind 5
  for every move event, no mouse move while scrolling.

Direct-touch mode. The phone screen maps onto the PC screen:
- Finger down inside the video rectangle: send kind 3 with x = (touchX - videoLeft) / videoWidth * 65535 and
  y = (touchY - videoTop) / videoHeight * 65535 (clamped to 0..65535), then left button down.
- Move: kind 3 with the new position. Lift: left button up.
- Touches outside the video rectangle are ignored. Long press = right click at that point. Two-finger drag
  scrolls like trackpad mode.

On-screen keyboard (toolbar "Keyboard"):
- RemoteInputView returns true from onCheckIsTextEditor and is focusable in touch mode. "Keyboard" calls
  requestFocus() and InputMethodManager.showSoftInput(view, 0); tapping again hides it.
- onCreateInputConnection: set outAttrs.inputType = TYPE_CLASS_TEXT or TYPE_TEXT_VARIATION_VISIBLE_PASSWORD or
  TYPE_TEXT_FLAG_NO_SUGGESTIONS (so keyboards send every letter at once instead of whole words), imeOptions =
  IME_FLAG_NO_EXTRACT_UI or IME_FLAG_NO_FULLSCREEN or IME_ACTION_NONE. Return a BaseInputConnection(view, false)
  subclass that overrides:
  - commitText(text): send kind 7 with the text ("\n" is fine: the PC presses Enter).
  - setComposingText / finishComposingText: if a keyboard still composes, send the composed text once it is
    finished (commit), never twice.
  - deleteSurroundingText(before, after): send Backspace (VK 0x08) down+up "before" times and Delete (0x2E)
    down+up "after" times.
  - sendKeyEvent(event): translate with the key table below and send kind 6.
- While the keyboard is open, show a horizontally scrollable row of special keys above it:
  Esc, Tab, Ctrl, Alt, Shift, Win, ←, ↑, ↓, →, Home, End, PgUp, PgDn, Del, F1 to F12.
  Ctrl, Alt, Shift and Win are sticky: tap once to hold it (highlight it), and it is released (key up sent)
  after the next key or character. While Ctrl, Alt or Win is held, typed letters a–z and digits 0–9 must be
  sent as kind 6 key presses (VK 0x41–0x5A and 0x30–0x39) instead of kind 7 text, so Ctrl+C etc. work.

Bluetooth or USB keyboard:
- Override the Activity's dispatchKeyEvent while streaming. For every KeyEvent whose keycode is in the table,
  send kind 6 (pressed = ACTION_DOWN, repeats included) and consume it. Let KEYCODE_BACK from the phone's own
  navigation through to the Back dialog.
- Android keycode → Windows VK table:
  A–Z → 0x41–0x5A; 0–9 → 0x30–0x39; F1–F12 → 0x70–0x7B; ENTER → 0x0D; NUMPAD_ENTER → 0x0D; ESCAPE → 0x1B;
  DEL (backspace) → 0x08; FORWARD_DEL → 0x2E; TAB → 0x09; SPACE → 0x20; SHIFT_LEFT → 0xA0; SHIFT_RIGHT → 0xA1;
  CTRL_LEFT → 0xA2; CTRL_RIGHT → 0xA3; ALT_LEFT → 0xA4; ALT_RIGHT → 0xA5; META_LEFT → 0x5B; META_RIGHT → 0x5C;
  CAPS_LOCK → 0x14; DPAD_LEFT → 0x25; DPAD_UP → 0x26; DPAD_RIGHT → 0x27; DPAD_DOWN → 0x28; MOVE_HOME → 0x24;
  MOVE_END → 0x23; PAGE_UP → 0x21; PAGE_DOWN → 0x22; INSERT → 0x2D; MINUS → 0xBD; EQUALS → 0xBB;
  LEFT_BRACKET → 0xDB; RIGHT_BRACKET → 0xDD; BACKSLASH → 0xDC; SEMICOLON → 0xBA; APOSTROPHE → 0xDE;
  GRAVE → 0xC0; COMMA → 0xBC; PERIOD → 0xBE; SLASH → 0xBF; NUMPAD_0–NUMPAD_9 → 0x60–0x69;
  NUMPAD_MULTIPLY → 0x6A; NUMPAD_ADD → 0x6B; NUMPAD_SUBTRACT → 0x6D; NUMPAD_DOT → 0x6E; NUMPAD_DIVIDE → 0x6F;
  NUM_LOCK → 0x90; SCROLL_LOCK → 0x91; SYSRQ → 0x2C; BREAK → 0x13; MENU → 0x5D.

Bluetooth or USB mouse:
- When a MotionEvent arrives from SOURCE_MOUSE, call requestPointerCapture() on RemoteInputView (it must have
  focus). In onCapturedPointerEvent: AXIS_RELATIVE_X / AXIS_RELATIVE_Y → kind 2 (no speed factor);
  ACTION_BUTTON_PRESS / ACTION_BUTTON_RELEASE with actionButton BUTTON_PRIMARY / BUTTON_SECONDARY /
  BUTTON_TERTIARY → kind 4 with button 1 / 2 / 3; ACTION_SCROLL: AXIS_VSCROLL * 120 → vertical,
  AXIS_HSCROLL * 120 → horizontal (kind 5).
- Release pointer capture when the stream screen is paused or the toolbar opens.

==================================================
SOUND
==================================================

The PC sends sound as Opus (message type 6): 48000 Hz, 2 channels, one Opus packet per message, each 10 ms
of audio. (Message type 3, raw PCM, comes only from older PC versions: ignore it.)

- When "Play PC sound" is on, create one MediaCodec decoder with MediaCodec.createDecoderByType("audio/opus")
  and a MediaFormat.createAudioFormat("audio/opus", sampleRate, channels) with these three buffers
  (ByteBuffer.wrap(...), position 0):
  - "csd-0": the 19-byte OpusHead: ASCII "OpusHead", byte 1 (version), byte channels, u16 pre-skip = 120
    LITTLE-endian, u32 input sample rate = 48000 LITTLE-endian, u16 output gain = 0, byte 0 (mapping family).
  - "csd-1": 8 bytes, the codec delay in nanoseconds = 120 * 1_000_000_000 / 48000 = 2_500_000, as a long in
    ByteOrder.nativeOrder().
  - "csd-2": 8 bytes, the seek pre-roll in nanoseconds = 80_000_000, as a long in ByteOrder.nativeOrder().
  Configure it with no surface and start it. Recreate it if the sample rate or channel count changes.
- Create an AudioTrack with AudioTrack.Builder: AudioAttributes USAGE_MEDIA, CONTENT_TYPE_MUSIC; AudioFormat
  ENCODING_PCM_16BIT, the sample rate, CHANNEL_OUT_STEREO (CHANNEL_OUT_MONO if channels = 1);
  setPerformanceMode(PERFORMANCE_MODE_LOW_LATENCY); TRANSFER_MODE_STREAM;
  buffer size = max(AudioTrack.getMinBufferSize(...), 4 * 1920).
- The network thread never blocks on audio: it offers each Opus packet to an ArrayBlockingQueue(32) and drops
  it if full. A dedicated audio thread takes packets and, for each one: dequeueInputBuffer (5 ms timeout;
  drop the packet if none), copy the packet in, queueInputBuffer with presentationTimeUs = arrival time;
  then drain every ready output buffer with dequeueOutputBuffer(info, 0), copy info.size bytes of 16-bit PCM
  out, releaseOutputBuffer(index, false), and audioTrack.write(bytes, 0, size) (blocking). Ignore
  INFO_OUTPUT_FORMAT_CHANGED and INFO_TRY_AGAIN_LATER.
- Keep latency low: if more than 6 packets (60 ms) are waiting in the queue, drop the oldest until 2 remain,
  and count the drops. Call play() after the first decoded PCM is written.
- The toolbar's Sound button mutes by pausing the AudioTrack and dropping incoming packets (the PC keeps sending).
- Stop and release the decoder and the AudioTrack when the stream screen closes or the connection drops.

==================================================
CLIPBOARD
==================================================

When "Share clipboard" is on:
- PC → phone (type 4): on the main thread, set ClipboardManager's primary clip to
  ClipData.newPlainText("From PC", text). Remember it as lastClipboard.
- Phone → PC: when the stream screen gains window focus, and in a ClipboardManager.OnPrimaryClipChangedListener
  registered while the stream screen is visible, read the primary clip's text (coerceToText). If it is not
  empty and differs from lastClipboard, send kind 8 and set lastClipboard.
- The toolbar's "Send clipboard to PC" button sends the current phone clipboard text as kind 8 right away.
- Text over 60000 UTF-8 bytes is not sent (show a short Toast "Clipboard text is too long to send").

==================================================
DECODING (the important part for latency)
==================================================

- android.media.MediaCodec directly, synchronous mode. MIME "video/avc" for codec h264, "video/hevc" for
  codec hevc (from message type 7; h264 until a type 7 arrives).
- Pick a hardware decoder from MediaCodecList(REGULAR_CODECS) that supports the MIME and is not an encoder;
  prefer isHardwareAccelerated. If there is no decoder for video/hevc, show the error "This phone can't
  play H.265. In the PC app set Video codec to H.264."
- Ignore video until the first keyframe. From it extract the parameter sets and put them on a 1920x1080
  MediaFormat, each NAL unit with a 00 00 00 01 start code in front:
  - H.264: NAL type = firstByte & 0x1F. SPS (7) as "csd-0", PPS (8) as "csd-1".
  - H.265: NAL type = (firstByte >> 1) & 0x3F. VPS (32), SPS (33) and PPS (34) concatenated in that order
    as "csd-0" only.
- Low-latency settings, tried in this order, falling back to the next if configure() throws:
  (a) MediaFormat.KEY_LOW_LATENCY = 1 (API 30+), plus integer key "vdec-lowlatency" = 1 (MediaTek's key),
      plus KEY_PRIORITY = 0;
  (b) "vdec-lowlatency" = 1 plus KEY_PRIORITY = 0;
  (c) KEY_PRIORITY = 0 only.
  Also report whether the decoder lists FEATURE_LowLatency.
- Configure the decoder with the SurfaceView's Surface.
- Background threads:
  1. Network reader: reads messages as fast as they arrive and must NEVER wait long on anything else, because
     if it stops reading the PC's sending stalls and the connection is lost. For each video frame,
     dequeueInputBuffer with a 10 ms timeout, retrying for at most 30 ms in total. If no buffer is free by
     then, drop the frame and drop every following frame of type 0 until the next keyframe (type 1), which
     is always fed. Copy the whole access unit into one input buffer and queueInputBuffer with
     presentationTimeUs = arrival time in microseconds (System.nanoTime()/1000). Audio and clipboard
     messages are handed off as described above, never blocking. Count dropped video frames for the stats.
     The PC may pause video for a few seconds (it restarts screen capture after a fullscreen switch and
     changes quality on slow Wi-Fi; each restart begins with a keyframe that repeats SPS and PPS). Do not
     treat a pause in video as an error and never use a read timeout or watchdog during streaming: the
     connection is alive as long as the socket is open. Feed in-stream SPS/PPS to the decoder as normal data.
     When a type 7 message changes the codec, the reader releases the decoder (stopping the render thread
     first), creates the new one at the next keyframe, and restarts the render thread.
  2. Render: loop dequeueOutputBuffer with a 10 ms timeout and immediately call
     releaseOutputBuffer(index, true). Never hold, queue or schedule frames by timestamp.
  3. Writer: the single thread that sends to the PC (see MESSAGES TO THE PC).
  4. Ping: queues a ping each second and refreshes the stats.
  5. Audio player (see SOUND).
  6. File sender, only while a phone-to-PC transfer runs (see FILES).
- On INFO_OUTPUT_FORMAT_CHANGED read the video width and height (use crop-left/right/top/bottom when present)
  and resize the SurfaceView to keep the aspect ratio; update the video rectangle used for direct touch.
- Start everything in surfaceCreated. In surfaceDestroyed close the socket, stop all threads, stop and release
  the decoder and the AudioTrack. Before closing, send key-up for any sticky modifier still held.

==================================================
STATS OVERLAY (refresh once per second, when enabled)
==================================================

- received fps, shown fps, Mbit/s, dropped video frames
- reconnect count for this session
- average and maximum decode time in ms (render time minus presentationTimeUs)
- network round-trip time in ms, and the route in use (home Wi-Fi, Tailscale or internet)
- audio: on/off, blocks waiting (in ms), dropped blocks
- decoder name, codec (H.264 or H.265), which low-latency option (a, b or c) was accepted, and whether
  FEATURE_LowLatency is supported
- gamepad: PC driver ready / missing / off, and how many controllers are active

==================================================
GAMEPAD
==================================================

The PC turns kind 9 messages into a virtual wired Xbox 360 controller per pad index (0 to 3), so every PC
game with controller support works. Button bits (u16, same as Windows XInput):
DPAD_UP 0x0001, DPAD_DOWN 0x0002, DPAD_LEFT 0x0004, DPAD_RIGHT 0x0008, START 0x0010, BACK 0x0020,
LEFT_THUMB (L3) 0x0040, RIGHT_THUMB (R3) 0x0080, LEFT_SHOULDER (LB) 0x0100, RIGHT_SHOULDER (RB) 0x0200,
GUIDE 0x0400, A 0x1000, B 0x2000, X 0x4000, Y 0x8000.
Triggers 0..255. Sticks -32768..32767 with X positive = right and Y positive = UP (so invert Android's Y).

- If the last type 7 said gamepad=missing, the Gamepad button shows a dialog instead: "To use the phone as
  a controller, open Remote Play on the PC and click 'Download the controller driver' (one-time install,
  then reconnect)." If gamepad=off: "The gamepad is turned off in the PC app's settings."
- On-screen gamepad (toolbar "Gamepad" toggles it; also shown at stream start if the setting is on):
  a Compose overlay on top of RemoteInputView, drawn with the opacity setting, in landscape:
  - Left stick bottom-left (circle 140 dp, knob 60 dp): the knob follows the finger inside the circle;
    leftX/leftY = offset / radius * 32767 (clamped, Y inverted). Releasing snaps back to 0,0. Double-tap the
    stick = L3 (press 100 ms).
  - D-pad directly above the left stick: four 48 dp
    buttons (up, down, left, right); sliding a finger between them changes the pressed direction.
  - A, B, X, Y diamond bottom-right (56 dp round buttons, A bottom, B right, X left, Y top, colors:
    A green, B red, X blue, Y yellow).
  - Right stick left of the A/B/X/Y diamond (circle 120 dp), same math as the left stick; double-tap = R3.
  - LB and RB as wide buttons along the top-left and top-right edges, LT and RT just below them
    (pressed = 255, released = 0).
  - Back and Start as small buttons at the top-center, Guide (a home symbol) between them.
  - Multi-touch: every control tracks its own pointer id, so a stick and buttons can be held at once.
  - Touches that do not start on a control pass through to RemoteInputView (mouse still works).
  - Send pad 0's full state as kind 9 whenever anything changes, but at most once every 8 ms (coalesce: the
    latest state wins; always send the final state after the last change). Vibrate 15 ms on button press when
    the vibrate setting is on.
  - While the gamepad overlay is visible, the trackpad's single taps still click; that is intended.
- Physical controller connected to the phone by Bluetooth or USB: while streaming, handle KeyEvents and
  MotionEvents whose source includes SOURCE_GAMEPAD or SOURCE_JOYSTICK BEFORE the keyboard handling
  (in dispatchKeyEvent and dispatchGenericMotionEvent), consume them, and never send them as keyboard keys.
  Give each controller a pad index by InputDevice id, in the order they first send input, starting at 1 if
  the on-screen gamepad is visible (else 0), maximum 3.
  - Keys: BUTTON_A → A, BUTTON_B → B, BUTTON_X → X, BUTTON_Y → Y, BUTTON_L1 → LB, BUTTON_R1 → RB,
    BUTTON_THUMBL → L3, BUTTON_THUMBR → R3, BUTTON_START → START, BUTTON_SELECT → BACK, BUTTON_MODE → GUIDE,
    DPAD_UP/DOWN/LEFT/RIGHT → D-pad bits, BUTTON_L2 / BUTTON_R2 → trigger 255 / 0.
  - Axes: AXIS_X, AXIS_Y → left stick; AXIS_Z, AXIS_RZ → right stick; AXIS_LTRIGGER (or AXIS_BRAKE) and
    AXIS_RTRIGGER (or AXIS_GAS) → triggers (value * 255); AXIS_HAT_X / AXIS_HAT_Y (-1, 0, 1) → D-pad bits.
    Apply each device's InputDevice.getMotionRange(axis).flat as a dead zone.
  - Same kind 9 message and 8 ms coalescing per pad. When a controller disconnects
    (InputManager.InputDeviceListener.onInputDeviceRemoved), send its pad with everything at 0.
- When the stream screen closes or the connection drops, send every active pad with everything at 0 first
  (if the connection is still open).

==================================================
GAMES
==================================================

- Toolbar "Games" sends kind 10 and opens a full-screen Compose overlay over the stream with a dark
  translucent background, a title "Games on <hostName>", a close (×) button and a search field.
  Show "Loading…" until type 8 arrives (show "Couldn't load the games" after 10 s without it).
- Show the games as a grid of cards (adaptive columns, minimum 120 dp wide, 2:3 portrait cards). Each card:
  the cover from "art" loaded with Coil AsyncImage; if it fails or is "", try "art2" (a wide picture, shown
  cropped to fill); if that fails too, a colored tile with the game's initials. The name under it (2 lines
  max) and a small source label (Steam, Epic, Added on PC).
- Search filters by name as you type (case-insensitive).
- Tapping a card sends kind 11 with the game's id, closes the overlay, and shows "Starting <name>…". The PC
  answers with a type 13 notice (shown as a Toast), e.g. "Starting Dota 2" or the reason it can't.
- If the list is empty: "No games found. Install games with Steam or Epic, or add any game in the PC app
  under Game library."

==================================================
FILES
==================================================

Phone → PC:
- Toolbar "Send file" opens the system picker with ActivityResultContracts.OpenMultipleDocuments("*/*").
- Send the chosen files one after another on a dedicated "file sender" thread. For each file: read its name
  and size with OpenableColumns (DISPLAY_NAME, SIZE; if size is unknown, skip the file with a Toast
  "Can't send <name>: unknown size"), pick the next fileId (start at 1, +1 per file), queue kind 12, then read
  the file with ContentResolver.openInputStream in chunks of exactly 60000 bytes (the last one shorter) and
  queue each as kind 13, then queue kind 14. To avoid filling memory, the sender waits (sleep 5 ms) while the
  writer queue holds more than 16 messages.
- Show progress in the transfer bar. Cancel (×) stops the sender and queues kind 16 with that fileId.
- Type 12 answers: ok = 1 → Toast "Saved on the PC: <message>"; ok = 0 → Toast "PC couldn't save the file:
  <message>".

PC → phone:
- Type 9 (start): create a MediaStore.Downloads entry with DISPLAY_NAME = the name, RELATIVE_PATH =
  Environment.DIRECTORY_DOWNLOADS + "/Remote Play", IS_PENDING = 1; open its OutputStream and remember it
  with the fileId, size and bytes received. Show progress in the transfer bar.
- Type 10 (data): write the bytes to that stream (on the network reader thread is fine; it is a small
  write). Ignore unknown fileIds.
- Type 11 (end): close the stream, set IS_PENDING = 0, Toast "Saved to Downloads/Remote Play: <name>".
- Cancel (×) during a receive: queue kind 16 with the fileId, close and delete the pending entry, and ignore
  any further type 10 for that id.
- If the connection drops mid-file, delete the pending entry (both directions start over after reconnect;
  no resume).

==================================================
MONITORS
==================================================

- From type 7 keep display and displays. When displays > 1, the toolbar shows "Monitor <display+1> of
  <displays>"; tapping it sends kind 15 with (display + 1) % displays. The PC restarts the stream on that
  monitor (a short pause, then a new type 7 and a keyframe). Direct-touch positions automatically map to the
  monitor being shown; nothing else to change on the phone.

Deliver the complete project with every file. No placeholders, no TODOs, no features beyond this.
