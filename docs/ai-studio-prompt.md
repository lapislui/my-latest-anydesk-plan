Build (or update) a native Android app in Kotlin with Jetpack Compose, called "Remote Play". It pairs once with my Windows PC by scanning a QR code, then connects over an encrypted TLS 1.3 socket on home Wi-Fi, receives a live H.264 video stream and shows it full screen with the lowest possible latency.

Target phone: Samsung Galaxy A31, Android 12, MediaTek Helio P65. minSdk 26, targetSdk 35. No backend, no Firebase, no login, no analytics, no ads. Permissions: INTERNET only (the QR scanner below needs no camera permission).

The PC side already exists and is fixed. The protocol below must be implemented byte for byte, or the PC will reject the phone.

==================================================
SCREENS
==================================================

1. Home screen, NOT paired yet:
   - Short text: "Pair this phone with your PC once. On the PC, start the host: it shows a QR code."
   - Button "Scan QR code": use Google's code scanner from Play services
     (dependency com.google.android.gms:play-services-code-scanner:16.1.0,
     GmsBarcodeScanning.getClient(context, GmsBarcodeScannerOptions with FORMAT_QR_CODE).startScan()).
     On success, take the barcode's rawValue as the pairing link. Show an error on failure or cancel.
   - A text field "Or paste the pairing link" plus a "Pair" button, as a fallback.
   - Validate the link (format below) before connecting. Show "That is not a Remote Play pairing code." if invalid.
   - After the PC accepts the pairing, save the paired PC (see STORAGE) and go straight to the stream screen.

2. Home screen, paired:
   - Text: "Paired with <hostName>. The connection is encrypted and only this phone is allowed in."
   - Editable field with the PC address (IP:port), pre-filled, in case the PC's IP changes. Save it if edited.
   - Button "Connect" opens the stream screen.
   - Button "Unpair and pair again" deletes the saved pairing.

3. Stream screen:
   - Landscape (sensorLandscape), full-screen immersive (hide status and navigation bars), keep the screen on.
   - Video in an Android SurfaceView wrapped with AndroidView. Do NOT use TextureView, ExoPlayer, Media3, VideoView or WebView.
   - Center the video and letterbox it to its aspect ratio (16:9 video on a 20:9 screen must not stretch).
   - A small semi-transparent stats overlay in the top-left corner.
   - On any error show a clear message and a Back button. Never crash; catch every exception.

==================================================
PAIRING LINK (what the QR code contains)
==================================================

rph://pair?a=<IP:port>&f=<fingerprint>&s=<secret>&n=<hostName>

- a: PC address, e.g. 192.168.1.18:47900 (port defaults to 47900 if missing)
- f: SHA-256 of the PC's TLS certificate, 64 lowercase hex characters
- s: one-time pairing secret, 32 hex characters = 16 bytes
- n: PC name (letters, digits, dashes)
Reject the link if the scheme is not "rph", the host part is not "pair", f is not 64 hex chars, or s is not 32 hex chars.

==================================================
STORAGE
==================================================

Save: address, fingerprint, hostName, and a 32-byte device token.
- The token is created with SecureRandom when pairing starts, and is only saved after the PC answers status 0.
- Encrypt the token with an AES-256-GCM key kept in the Android Keystore
  (KeyGenParameterSpec, alias "rph_token_key", BLOCK_MODE_GCM, ENCRYPTION_PADDING_NONE).
  Store base64(iv + ciphertext) in SharedPreferences. Never store the token in plain text and never log it.

==================================================
CONNECTION (TLS 1.3 with a pinned certificate)
==================================================

1. Open a plain TCP Socket to the address: 5 s connect timeout, TCP_NODELAY on, receive buffer 1 MB, read timeout 10 s.
2. Wrap it with SSLSocketFactory.createSocket(socket, host, port, true). Set enabledProtocols = ["TLSv1.3"].
3. Use an SSLContext("TLS") initialised with a custom X509TrustManager that trusts exactly one certificate:
   in checkServerTrusted compute SHA-256 of chain[0].getEncoded(), lowercase hex, and compare with the saved
   fingerprint using MessageDigest.isEqual. Throw CertificateException on mismatch. Do not use the system
   trust store. Do not do hostname verification (the certificate is self-signed; the pin is the check).
4. If the handshake fails with SSLException, show: "This PC's security key does not match the paired one.
   If you reinstalled the host, unpair and pair again."
5. Send the hello (all integers big-endian):
   - Normal connect: ASCII "RPH2", byte 1, then the 32-byte token.               (37 bytes)
   - Pairing:        ASCII "RPH2", byte 2, then the 16-byte secret from the link,
                     then the new 32-byte token, then 1 byte name length, then the
                     device name in UTF-8 (Build.MODEL, cut to at most 64 bytes).
6. Read the 5-byte reply: ASCII "RPH2" then a status byte.
   - 0 = OK. Continue. (If pairing, save the pairing now.)
   - 1 = "The PC doesn't know this phone. Unpair and pair again."
   - 2 = "The PC isn't in pairing mode. Start the host with --pair and scan the new QR code."
   - 3 = "Pairing code is wrong or expired (codes last 5 minutes). Scan the new QR code."
   - anything else = "The PC rejected the request (status N)."
   If the first 4 bytes are not "RPH2": "Not a Remote Play host (or an older version)."
   For any non-zero status, close the connection.
7. Set the read timeout back to 0 (no timeout).

==================================================
STREAM MESSAGES (inside TLS, big-endian)
==================================================

PC -> phone, repeated forever: u32 payloadLength, u8 flags, u64 hostTimeUs, then payloadLength bytes.
- Reject payloadLength above 16 MB.
- flags bit 0 (value 1) = keyframe. flags bit 1 (value 2) = pong.
- Video payload = exactly one complete H.264 access unit in Annex-B format (00 00 00 01 start codes).
  Keyframes start with SPS and PPS NAL units.
- Pong payload = 8 bytes: the u64 the phone sent in its ping. Round-trip time = now minus that value.

Phone -> PC, once per second: a ping of 9 bytes = one byte with value 1, then u64 System.nanoTime()/1000.
Writing pings from one thread while another thread reads the same SSLSocket is fine.

==================================================
DECODING (the important part for latency)
==================================================

- android.media.MediaCodec directly, MIME "video/avc", synchronous mode.
- Pick a hardware decoder from MediaCodecList(REGULAR_CODECS) that supports video/avc and is not an encoder;
  prefer isHardwareAccelerated (API 29+).
- Ignore video until the first keyframe. From it extract SPS (NAL type 7) and PPS (NAL type 8) and set them as
  "csd-0" and "csd-1" (each with a 00 00 00 01 start code) on a 1920x1080 MediaFormat.
- Low-latency settings, tried in this order, falling back to the next if configure() throws:
  (a) MediaFormat.KEY_LOW_LATENCY = 1 (API 30+), plus integer key "vdec-lowlatency" = 1 (MediaTek's key),
      plus KEY_PRIORITY = 0;
  (b) "vdec-lowlatency" = 1 plus KEY_PRIORITY = 0;
  (c) KEY_PRIORITY = 0 only.
  Also report whether the decoder lists FEATURE_LowLatency.
- Configure the decoder with the SurfaceView's Surface.
- Three background threads:
  1. Network thread: reads messages; for each video frame, dequeueInputBuffer (10 ms timeout, retry while
     running), copy the whole access unit into one input buffer, queueInputBuffer with
     presentationTimeUs = arrival time in microseconds (System.nanoTime()/1000).
  2. Render thread: loop dequeueOutputBuffer with a 10 ms timeout and immediately call
     releaseOutputBuffer(index, true). Never hold, queue or schedule frames by timestamp.
  3. Ping thread: sends the ping each second and refreshes the stats.
- On INFO_OUTPUT_FORMAT_CHANGED read the video width and height (use crop-left/right/top/bottom when present)
  and resize the SurfaceView to keep the aspect ratio.
- Start everything in surfaceCreated. In surfaceDestroyed close the socket, stop all threads, stop and release
  the decoder.

==================================================
STATS OVERLAY (refresh once per second)
==================================================

- received fps, shown fps, Mbit/s
- average and maximum decode time in ms (render time minus presentationTimeUs)
- network round-trip time in ms
- decoder name, which low-latency option (a, b or c) was accepted, and whether FEATURE_LowLatency is supported

Deliver the complete project with every file. No placeholders, no TODOs, no features beyond this.
