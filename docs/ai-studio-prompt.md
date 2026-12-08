Build a native Android app (Kotlin, Jetpack Compose for screens) called "Remote Play". It receives a live H.264 video stream from my Windows PC over home Wi-Fi through a raw TCP socket and shows it full screen with the lowest possible latency.

Target phone: Samsung Galaxy A31, Android 12, MediaTek Helio P65. minSdk 26, targetSdk 35. No backend, no Firebase, no login, no analytics, no ads. Only permission: INTERNET.

SCREENS
1. Connect screen: one text field for the PC address in the form IP:port (port optional, default 47900), remembered between launches. A Connect button. Show a clear error for an invalid address.
2. Stream screen: landscape (sensorLandscape), full-screen immersive (hide status and navigation bars), keep the screen on. Show the video in an Android SurfaceView (wrap it with AndroidView; do not use TextureView, ExoPlayer, Media3 or a WebView). Center it and letterbox it to the video's aspect ratio. A small semi-transparent stats overlay in the top-left corner. If the connection drops, show the reason and a Back button. Never crash; catch and show errors.

NETWORK PROTOCOL (must match exactly; all integers big-endian)
- Open a TCP socket to the address, 5 second connect timeout, TCP_NODELAY on, receive buffer 1 MB.
- The PC first sends 5 bytes: ASCII "RPH1" followed by a version byte equal to 1. Anything else: disconnect with "not a Remote Play host".
- Then the PC sends messages forever: u32 payloadLength, u8 flags, u64 hostTimeUs, then payloadLength bytes. Reject payloadLength above 16 MB.
  - flags bit 0 (value 1) = keyframe. flags bit 1 (value 2) = pong.
  - Video payload = exactly one complete H.264 access unit in Annex-B format (00 00 00 01 start codes). Keyframes start with SPS and PPS NAL units.
  - Pong payload = 8 bytes: the u64 the phone sent in its ping. Round-trip time = now minus that value.
- The phone sends a ping every second: 9 bytes = one byte with value 1, then u64 System.nanoTime()/1000.

DECODING (this is the important part)
- Use android.media.MediaCodec directly, MIME "video/avc", in synchronous mode.
- Pick a hardware decoder from MediaCodecList(REGULAR_CODECS) that supports video/avc and is not an encoder; prefer isHardwareAccelerated (API 29+).
- Ignore video until the first keyframe. From it, extract the SPS (NAL type 7) and PPS (NAL type 8) and set them as "csd-0" and "csd-1" (each with a 00 00 00 01 start code) on a 1920x1080 MediaFormat.
- Low-latency settings, tried in this order, falling back to the next if configure() throws:
  (a) MediaFormat.KEY_LOW_LATENCY = 1 (API 30+), plus integer key "vdec-lowlatency" = 1 (MediaTek's key), plus KEY_PRIORITY = 0;
  (b) "vdec-lowlatency" = 1 plus KEY_PRIORITY = 0;
  (c) KEY_PRIORITY = 0 only.
  Also report whether the decoder lists FEATURE_LowLatency.
- Configure the decoder with the SurfaceView's Surface.
- Use three background threads:
  1. Network thread: reads messages; for each video frame, dequeueInputBuffer (10 ms timeout, retry), copy the whole access unit into one input buffer, queueInputBuffer with presentationTimeUs = arrival time in microseconds from System.nanoTime()/1000.
  2. Render thread: loop dequeueOutputBuffer with a 10 ms timeout and immediately call releaseOutputBuffer(index, true). Never hold or queue frames, never schedule by timestamp.
  3. Ping thread: sends the ping each second and refreshes the stats.
- On INFO_OUTPUT_FORMAT_CHANGED read the video width and height (use crop-left/right/top/bottom when present) and resize the SurfaceView to keep the aspect ratio.
- Start everything in surfaceCreated. In surfaceDestroyed close the socket, stop all threads, stop and release the decoder.

STATS OVERLAY (refresh once per second)
- received fps, shown fps, Mbit/s
- average and maximum decode time in ms (render time minus presentationTimeUs)
- network round-trip time in ms
- decoder name and which low-latency option (a, b or c) was accepted, and whether FEATURE_LowLatency is supported

Deliver the complete project with every file. No placeholders, no TODOs, no extra features beyond this.
