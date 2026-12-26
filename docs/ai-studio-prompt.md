Build (or update) a native Android app in Kotlin with Jetpack Compose, called "Remote Play". It connects to my Windows PCs like a remote desktop app: by scanning a QR code, or by typing the PC's 9-digit ID and then either asking someone at the PC to accept, or logging in with an account's 6-digit PIN or password. It connects over an encrypted TLS 1.3 socket: on home Wi-Fi directly, and away from home through a VPN (Tailscale or ZeroTier, separate apps the user installs on the phone) or through a port the PC opened on the home router. It shows the PC screen full screen with the lowest possible latency (H.264 or H.265), plays the PC's sound, lets me control the PC's mouse and keyboard from the phone, shares the clipboard both ways, turns the phone into an Xbox-style game controller (on-screen or a Bluetooth controller paired to the phone), shows the PC's installed games and starts them, sends files both ways, and switches between the PC's monitors. It zooms the PC picture with a pinch, shows a circle for every touch and gesture, and appears as a media player in the phone's notifications (like YouTube or Spotify), so earbuds, a watch and the lock screen control what plays on the PC.

Target phone: Samsung Galaxy A31, Android 12, MediaTek Helio P65. minSdk 29, targetSdk 35. No backend, no Firebase, no login, no analytics, no ads. Permissions: INTERNET, ACCESS_NETWORK_STATE (needed to read the Wi-Fi and VPN state), VIBRATE, WAKE_LOCK, FOREGROUND_SERVICE and FOREGROUND_SERVICE_MEDIA_PLAYBACK only; Android asks the user nothing for any of these (the QR scanner needs no camera permission, files are picked with the system file picker and saved through MediaStore, which need no storage permission). Extra dependency allowed: io.coil-kt:coil-compose:2.7.0 for game cover pictures.

The PC side already exists and is fixed (protocol version 3, "RPH3", with the game, file and monitor messages added in PC app 0.4 and the ID,
request and PIN/password logins added in PC app 0.5, and the "vpn" address lines, message type 14 kind 17, and then message types 15 to 17 and kinds 18 to 20 added after that, and the version check, kind 21 and the "phone" line of type 5, in PC app 0.6; older PC apps simply ignore the new kinds). The home screen gets the new layout described under
SCREENS; if a picture of it is attached, match that picture. Keep the app's own logo, fonts and teal accent everywhere, and leave the stream
screen as it is described here. The protocol below must be implemented byte for byte, or the PC will reject the phone. All integers are big-endian unless the text says otherwise.

If you are updating an existing version of this app: keep everything that already works. Go through MUST STILL WORK at
the end of this text before you finish, because pinch zoom and the touch circles were lost in an earlier update.

==================================================
SCREENS
==================================================

1. HOME SCREEN (always the first screen; there is no separate "not paired" screen). Portrait. It is laid out like
   AnyDesk's Android start screen so it feels familiar, but with this app's own name, logo and teal accent. Never
   use AnyDesk's name, logo or red, and leave out its data-collection card and product-key messages. This layout replaces the home screen
   of any earlier version completely.
   Colors: background #141517, address box #3A3B3F, cards and sheets #2A2B2F, dividers #3A3C41, text #FFFFFF,
   secondary text #9B9FA8, accent #14B8A6, light accent text #5EEAD4, warning #F59E0B, good #22C55E.
   Side margins 16 dp. Every icon button has a 48 dp touch area and a contentDescription. The whole page scrolls as one
   (a LazyVerticalGrid whose header holds parts c and d); the top bar and address box (a and b) stay fixed above it.
   Draw behind the system bars and pad with WindowInsets.safeDrawing on this screen (this does not apply to the
   stream screen).

   a) Top bar, 56 dp: menu icon (three lines) on the left opens the SIDE MENU; the logo and "Remote Play" in bold
      24 sp centered; on the right a 36 dp white outlined circle with a QR icon = scan a QR code (Google code
      scanner: com.google.android.gms:play-services-code-scanner:16.1.0, GmsBarcodeScanning with FORMAT_QR_CODE).

   b) Address box: full width, 64 dp high, 8 dp corners, 22 sp text, hint "Enter PC ID". Number keyboard, digits
      only, at most 9, shown grouped as 123 456 789 while typing.
      - Empty: a microphone icon on the right. It starts RecognizerIntent.ACTION_RECOGNIZE_SPEECH through
        ActivityResultContracts.StartActivityForResult with EXTRA_LANGUAGE_MODEL = LANGUAGE_MODEL_FREE_FORM and
        EXTRA_PROMPT "Say the PC's ID". Keep only the digits of the first result, at most 9, and put them in the box
        (never connect by itself). Catch ActivityNotFoundException: message "Voice input isn't available on this phone."
        This needs no microphone permission; do not add one.
      - Not empty: a clear icon (×) and a teal arrow →.
      - While the box has focus or is not empty, it gets a 2 dp teal outline and the CONNECT PANEL takes the place
        of everything below it. × or the phone's Back button empties the box, closes the panel and shows the
        normal page again.

   c) Your PC block, centered:
      - "Your PC: <name>" in bold 18 sp, and under it that PC's ID in bold 46 sp teal, grouped, on one line
        (shrink the text if it does not fit). This is the saved PC with the newest lastConnected, or the one added
        last if none was ever connected. The phone itself has no ID, because it can't be controlled: never invent
        one and never write "Your Address". If the saved PC has no ID yet, show its name in the big line instead.
      - Tap the ID = connect to that PC. Long press = copy the ID, message "ID copied".
      - Four icons in a row under it, 32 dp, 16 dp apart:
        1. Help (question mark in a circle): opens the HELP sheet.
        2. Lock: "Log in with PIN or password" to this PC: opens the CONNECT PANEL with this PC's ID, network mode
           and address filled in and the login form already open.
        3. Share: the Android share sheet (Intent.ACTION_SEND, text/plain) with "<name>: Remote Play ID <grouped ID>".
           Hidden when the PC has no ID. Never share a token, address or fingerprint.
        4. Checklist: opens the CONNECTION CHECK for this PC. White when checks 1 to 4 there are fine; orange
           with a small "!" badge when one of them fails.
      - No PC saved: "Your PC" and "No PC yet" in gray, and only the Help icon.

   d) Tab row: four icon tabs without text on the left (30 dp icons, 4 dp white line under the chosen one) and one
      icon button on the right:
      1. Monitors icon = All PCs (default), in the order they were added.
      2. Star = Favorites. Empty: "No favorites yet. Tap the star on a PC."
      3. Clock with a back arrow = Recent: PCs with a lastConnected, newest first. Empty: "No connections yet."
      4. Binoculars = Nearby, see NEARBY.
      The button on the right switches between grid and list and shows the icon of the current view. Save the
      choice (preference "homeView", default grid). The chosen tab is not saved.

   e) PC cards. The same PCs in both views:
      - Grid: 2 equal columns, 12 dp apart. Top part 104 dp high with a diagonal gradient and a half-transparent
        monitor icon in the middle, a star at the top left (outline or filled = favorite, tap toggles it) and ⋮ at the
        top right. Under it the name (bold 16 sp, one line, cut with …), the grouped ID, and a small teal chip
        with the network mode (Home Wi-Fi, VPN, Internet or Auto).
      - List: rows 76 dp high: a 60x46 dp gradient picture with the monitor icon, name and ID, on the right the mode
        chip with the last connection under it ("Today 22:10", "Yesterday", "18 Dec", empty if never), then ⋮.
      - Gradients, picked by the first byte of the fingerprint modulo 5 so a PC keeps its color:
        #0F766E→#1E3A8A, #9D3F7C→#6D28D9, #B45309→#7C2D12, #3B6EA8→#2B4A7F, #0F172A→#334155.
      - The chip turns orange when checks 1 to 4 of the CONNECTION CHECK fail for that PC.
      - Tap = connect with the saved token (hello kind 1) using that PC's mode.
      - ⋮ menu: "Network: Home Wi-Fi / VPN / Internet / Auto" (saved per PC), "Connection check", "Log in with PIN
        or password" (same as the lock icon), "Add to favorites" / "Remove from favorites", "Edit addresses" (home, VPN and internet IP:port fields; the VPN field may
        hold several, separated by commas), "Rename", and "Remove" (asks first). "Edit addresses" also shows how
        the PC was added (QR code, Accepted on PC, or Account <username>).
      - No PC saved, in tab 1: one card in the middle, 282x216 dp, light gray gradient #DFE0E1→#B3B4B5 with black
        text: title "Add your first PC", text "Open Remote Play on the PC and click Pair a phone, then scan the code
        it shows. Or type the PC's ID in the box at the top.", and at the bottom an underlined "Scan QR code".

   f) Short messages on this screen ("ID copied" and the like) are a dark gray pill at the bottom center, 3 seconds.

   CONNECT PANEL (under the address box, while an ID is being typed):
      - If the 9 digits belong to a saved PC: first a card with its name and a "Connect" button (hello kind 1, its
        saved mode). The rest stays available below it.
      - "Network": a segmented control "Home Wi-Fi" ("l") | "VPN" ("t") | "Internet" ("i") | "Auto" ("auto"). It
        is chosen by hand and remembered as the default for new PCs (preference defaultMode, default "l"); the app
        never changes it by itself. For a saved PC it starts on that PC's mode, and a change here is then saved
        only after a successful connection, for that PC only.
      - When VPN or Internet is selected, a field "PC address" (IP or IP:port), prefilled from the saved PC with
        that ID if there is one. For VPN, hint: "The PC's Tailscale or ZeroTier address, shown in the PC app".
        Accept any IPv4 address here, not only 100.x.x.x. For Internet, hint: "Your home's internet address with the
        port, from the PC app".
      - Two full-width buttons, 50 dp: "Ask to connect" (filled teal) and "Log in with PIN or password" (teal
        outline). The second opens a small form in place: "Username" and "PIN or password" (password field with a
        show/hide eye; when the user types exactly 6 digits show a hint "6-digit PIN"), and a "Log in" button.
      - The arrow → and the keyboard's Go key do the same as "Connect" for a saved PC, and as "Ask to connect" for any other.
      - The buttons and the arrow are gray until the ID has 9 digits and a needed address is filled in.
      - Below: "Scan QR code" and "Paste link" (opens a text field + Pair button).
      - The panel scrolls and uses imePadding(), so the keyboard never covers a field or button.
      - These follow CONNECT BY ID or PAIRING LINK below, then save the PC (see STORAGE) and open the stream screen.

   SIDE MENU (a ModalNavigationDrawer; opens with the menu icon or a swipe from the left edge): the logo and
      name, then "Scan QR code", "Paste pairing link", "Settings", "Help", and "Phone app <PHONE_APP_VERSION>" in small gray text at the bottom (see VERSION CHECK).

   HELP sheet (bottom sheet), three short parts:
      - "Find the PC's ID": "Open Remote Play on the PC. The 9-digit ID is at the top."
      - "Ways to get in": "Scan the QR code, ask someone at the PC to accept, or log in with your PIN or password."
      - "Away from home": "Turn on Tailscale or ZeroTier on the phone and the PC, and set the network to VPN."

   CONNECTION CHECK (bottom sheet for one PC): five rows, each with a green check mark or an orange warning triangle,
      a bold title and a small gray line under it, then a "Connect" button that always works.
      1. "Network: <mode>", always green. "Change" opens the four choices. Under it the hint for that mode:
         l: "Home Wi-Fi only". t: "VPN only". i: "Internet only". auto: "Tries home Wi-Fi, then VPN, then internet".
      2. "Address saved" with the address(es) for the mode and the VPN's name; "Edit" opens Edit addresses. If empty:
         "No <VPN|internet> address saved yet: add it with Edit, or connect once at home." In auto one address is enough.
      3. "PC allows this network" with the allowed networks by name. Orange if the mode's letter is not in
         allowedRoutes: "This PC currently doesn't allow this network. Pick the same mode in the PC app's Connection mode box."
         If allowedRoutes is empty (never received): green, "Known after the first connection". In auto one allowed route is enough.
      4. The phone's own network, updated live: l: "Phone is on Wi-Fi" / "Phone is not on Wi-Fi"; t: "VPN is on" /
         "VPN is off on this phone: turn on Tailscale or ZeroTier"; i: "Phone is online" / "Phone is offline"; auto:
         the same as i.
      5. "PC answers" / "PC doesn't answer: check that it is on and Remote Play is open". Checked when the sheet opens
         and with "Try again": send the UDP question of CONNECT BY ID part A with this PC's ID to the saved home and
         VPN addresses that the mode uses, 3 tries of 1 s; "Checking…" while it runs. An answer counts only if its
         fp equals the saved fingerprint. Leave this row out in Internet mode and when the PC has no ID.
      For check 4 use two ConnectivityManager.registerNetworkCallback requests while the home screen is visible, and
      unregister them when it is not: one NetworkRequest with TRANSPORT_WIFI, one with TRANSPORT_VPN and
      removeCapability(NET_CAPABILITY_NOT_VPN) (without that, a VPN is never reported). "Online" comes from
      registerDefaultNetworkCallback. Never use only the default network to find the Wi-Fi: while a VPN is on, the
      default network is the VPN.

   NEARBY (tab 4): PCs with Remote Play open on this Wi-Fi.
      - When the tab opens, and with a refresh icon next to the text "On this Wi-Fi", send the UDP datagram ASCII
        "RPHD1?" with nothing after it to port 47900 at 255.255.255.255 and at the Wi-Fi's broadcast address (from
        LinkProperties of the Wi-Fi network found above), 3 times, 1 s apart, and collect every answer (format in CONNECT BY ID part A)
        for 3 s. Bind the socket with wifiNetwork.bindSocket(socket) first; if that throws, continue without it.
        Do this off the main thread. One card per fp. Stop when the tab closes.
      - A PC that is already saved (same fp) shows its normal card; tap = connect with the saved token and pinned
        fingerprint to the address in the answer, and save that address as lanAddress after status 0. Its saved mode does not change.
      - A new PC shows its name, ID and a chip "New"; tap puts its ID in the address box, sets the network to Home
        Wi-Fi for this connection and opens the CONNECT PANEL. Never add or trust a PC just because it answered.
      - Searching: "Looking for PCs…". Nothing found: "No PC found. Open Remote Play on the PC, and use the same Wi-Fi with
        Connection mode Home Wi-Fi or All." Phone not on Wi-Fi: "Connect this phone to Wi-Fi to look for PCs."

2. SETTINGS SCREEN (from the side menu, with a back arrow; the same settings as before, for all PCs), saved in
   SharedPreferences:
   - Touch mode: "Trackpad" (default) or "Direct touch".
   - Trackpad speed: slider 0.5 to 3.0, default 1.5.
   - Play PC sound: on by default.
   - Share clipboard: on by default.
   - Show stats: off by default.
   - Show gamepad when a stream starts: off by default.
   - Gamepad opacity: slider 20% to 100%, default 60%.
   - Vibrate on gamepad buttons: on by default.
   - Keep playing when the phone is locked: on by default (see MEDIA CONTROLS).

3. Stream screen:
   - Landscape (sensorLandscape), full-screen immersive (hide status and navigation bars), keep the screen on.
   - Video in an Android SurfaceView. Put the SurfaceView inside a custom FrameLayout subclass named
     RemoteInputView (see INPUT) and show it with AndroidView. On top of the SurfaceView, in the same FrameLayout, sits
     the TouchFeedbackView (see TOUCH CIRCLES). Do NOT use TextureView, ExoPlayer, Media3,
     VideoView or WebView.
   - Center the video and letterbox it to its aspect ratio (16:9 video on a 20:9 screen must not stretch). A pinch zooms
     in (see ZOOM), which also fills the black bars at the sides.
   - One small floating button opens all controls (see SESSION MENU). There is no toolbar.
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
     error dialog. If the app returns to the foreground without a live connection, reconnect the same way.
   - Leaving the stream screen without Disconnect (Home button, another app, screen off) does not end the connection:
     see MEDIA CONTROLS, part D.

==================================================
PAIRING LINK (what the QR code contains)
==================================================

rph://pair?a=<IP:port>&f=<fingerprint>&s=<secret>&n=<hostName>[&t=<IP:port>][&w=<IP:port>]

- a: PC address on the home network, e.g. 192.168.1.18:47900 (port defaults to 47900 if missing)
- t: optional, the PC's VPN address (Tailscale or ZeroTier), e.g. 100.101.102.103:47900 or 10.147.17.5:47900
- w: optional, the home router's internet address with the forwarded port, e.g. 103.176.11.142:47900
- f: SHA-256 of the PC's TLS certificate, 64 lowercase hex characters
- s: one-time pairing secret, 32 hex characters = 16 bytes
- n: PC name (letters, digits, dashes)
Reject the link if the scheme is not "rph", the host part is not "pair", f is not 64 hex chars, or s is not 32 hex chars.

==================================================
STORAGE
==================================================

Save a list of PCs (JSON in SharedPreferences, key "pcs"). Each PC: pcId (9 digits, may be empty for a PC
added by QR from an older PC app), hostName, fingerprint (64 hex), lanAddress ("IP:port" or empty), vpnAddresses
(a list of {"address": "IP:port", "name": "Tailscale" | "ZeroTier" | ""}, may be empty), internetAddress ("IP:port" or empty), allowedRoutes (letters, empty = unknown), mode ("l", "t", "i" or
"auto"), addedBy ("qr", "request" or "account:<username>"), favorite (default false), lastConnected (time of the last
status 0, 0 = never), and the 32-byte device token, encrypted.
- Pairing link: lanAddress = a, vpnAddresses = [t] with an empty name (or empty if there is no t), internetAddress = w, fingerprint = f, hostName = n,
  mode = defaultMode. pcId is filled from the first message type 5 that carries "id".
- Connect by ID: pcId = the ID typed, fingerprint = the one seen in the TLS handshake (see CONNECT BY ID),
  the address that worked goes into the field for the chosen mode, hostName from the discovery answer (or
  "PC <ID>").
- If a PC with the same fingerprint is already saved, update it instead of adding a second one (keep its
  favorite, and its name if the user renamed it).
- PCs saved by an older version of this app stay: a missing favorite is false, a missing lastConnected is 0.
- Each token is created with SecureRandom right before the hello that sends it, and only saved after the
  PC answers status 0 (and, for a login, after M2 checked out).
- Encrypt every token with an AES-256-GCM key kept in the Android Keystore (KeyGenParameterSpec, alias
  "rph_token_key", BLOCK_MODE_GCM, ENCRYPTION_PADDING_NONE). Store base64(iv + ciphertext). Never store a
  token, PIN or password in plain text, never log them, and never save the PIN or password at all.
- If an older version of this app saved a "tailscaleAddress" for a PC, turn it into the first entry of
  vpnAddresses (name "Tailscale") once at startup, so nobody has to pair again.
- If an older version of the app saved a single paired PC (keys lanAddress, fingerprint, hostName, token...),
  move it into the list once at startup (addedBy "qr", mode = the old connectionMode or "l").

==================================================
CONNECTION (TLS 1.3 with a pinned certificate)
==================================================

0. ROUTES. The route comes from the PC's saved mode (or, for a new connection by ID, the network switch in the
   CONNECT PANEL), chosen by hand:
   - "l": only lanAddress (connect timeout 3 s). "t": only vpnAddresses, one after the other
     in the saved order (4 s each, 6 s if there is just one). "i": only internetAddress
     (8 s). Never fall back to another route in these modes, and do not skip the chosen route because of
     allowedRoutes (just try it; the PC refuses it if that mode is off there).
   - "auto": try home Wi-Fi (1.5 s), then each of vpnAddresses (4 s each), then internet (5 s), skipping empty ones and ones
     not in allowedRoutes; the first that completes steps 1 to 6 wins.
   While connecting show "Connecting via home Wi-Fi…", "…via <VPN name, or VPN>…" or "…via internet…". Show the
   route in use in the stats overlay. A pinned-certificate mismatch or a status 1–4 answer stops at once
   (show that error). If the chosen route fails (connect timeout, refused or reset), show for the mode:
   - l: "Couldn't reach <hostName> on home Wi-Fi. Use the same Wi-Fi as the PC, and check that the PC app's
     Connection mode is Home Wi-Fi or All."
   - t: "Couldn't reach <hostName> through the VPN. Turn on <the VPN names, or "Tailscale or ZeroTier"> on this
     phone (same Tailscale account, or same ZeroTier network, as the PC), check it is connected on the PC too,
     and that the PC app's Connection mode is VPN or All."
   - i: "Couldn't reach <hostName> over the internet. The PC app's Connection mode must be Internet or All and
     its router port must say open."
   - auto: "Couldn't reach <hostName> any way. At home use the same Wi-Fi as the PC; away from home turn on
     your VPN (Tailscale or ZeroTier) on this phone."
   Pairing ignores the mode: it tries the link's a address (home Wi-Fi, 3 s) first, then t (6 s), then w
   (8 s), whichever are present, and uses the first that answers (the PC lets home Wi-Fi in while its QR
   code shows, in every mode). After pairing, save t and w from the link, and keep streaming on the
   connection that paired. If defaultMode is "t" and the link had no t, show once: "The PC's
   code had no VPN address. Start Tailscale or ZeroTier on the PC; the address is saved on the next connection."
   Auto-reconnect uses only
   the chosen mode's route (all three in "auto").
   While streaming, the session menu's View panel has a "Connection: <Home Wi-Fi|VPN|Internet|Auto>" row that opens
   the same four choices; picking another one saves it as this PC's mode, disconnects cleanly and connects again with it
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
   - Ask to connect and Log in: see CONNECT BY ID (hello kinds 3 and 4).
6. Read the 5-byte reply: ASCII "RPH3" then a status byte.
   - 0 = OK. Continue. (If pairing, save the pairing now.)
   - 1 = "The PC doesn't know this phone any more. Remove it from the home screen and connect again."
   - 2 = "The PC isn't in pairing mode. In Remote Play on the PC click 'Show QR code' and scan the new code."
   - 3 after a login = "Wrong username, PIN or password." (after pairing: the text below)
   - 5 = "The request was declined on the PC."
   - 6 = "Nobody accepted the request on the PC within 30 seconds."
   - 7 = login continues (only after hello kind 4, see CONNECT BY ID); never an error.
   - 8 = "Too many wrong tries. This account is locked for 15 minutes."
   - 9 = "This way of connecting is turned off in the PC app (Who can connect by ID)."
   - 3 = "Pairing code is wrong or expired (codes last 5 minutes). Scan the new QR code."
   - 4 = "The PC rejected the request. Make sure the phone app and the PC app are both up to date."
   - anything else = "The PC rejected the request (status N)."
   If the first 4 bytes are not "RPH3": "This PC runs a different version of Remote Play. Update the PC app."
   For any non-zero status, close the connection.
7. Set the read timeout back to 0 (no timeout).

==================================================
CONNECT BY ID (Ask to connect, Log in with PIN or password)
==================================================

A. FIND THE PC BY ITS ID
   - Home Wi-Fi ("l") and Auto: send the UDP datagram ASCII "RPHD1?" + the 9 ID digits to port 47900 at
     255.255.255.255 and at the Wi-Fi network's broadcast address (from ConnectivityManager LinkProperties:
     the IPv4 LinkAddress of the Wi-Fi network, found and bound as in NEARBY, host bits set to 1). Use a DatagramSocket with
     broadcast = true. Wait 1 s for an answer; send up to 3 times.
   - VPN ("t"): send the same datagram (unicast) to the typed address, or to every saved VPN address, port 47900
     (or the port given), 3 tries of 1.5 s. The first answer wins.
   - Internet ("i"): no UDP; go straight to B with the typed address (the ID is checked by the code shown
     on both screens for Ask, and by the login proof for Log in).
   - Auto: try home Wi-Fi first, then VPN if an address is saved, then internet.
   - The answer is UTF-8 lines: "RPHD1!" then id=<9 digits>, name=<PC name>, port=<TCP port>,
     fp=<64 hex>. Ignore answers whose id differs. The PC's address is the answer's source IP plus port.
   - No answer: "Couldn't find PC <ID> on this Wi-Fi. Check the ID, use the same Wi-Fi as the PC, or switch
     to VPN and enter the PC's Tailscale or ZeroTier address."

B. CONNECT (TLS)
   - Same TCP + TLS 1.3 steps as CONNECTION 1 to 3, except the trust manager: if A gave a fingerprint, pin
     exactly that one; for Internet (no fingerprint yet) accept the certificate the PC presents and remember
     its SHA-256 (32 bytes) as F. In both cases F = SHA-256 of chain[0].getEncoded() of this connection.
   - The 6-character check code = the first 3 bytes of F as upper-case hex (e.g. "AB12CD").

C. ASK TO CONNECT (hello kind 3)
   - Send: ASCII "RPH3", byte 3, a new 32-byte token, 1 byte name length, the device name (Build.MODEL,
     max 64 bytes).
   - Set the read timeout to 40 s and show a waiting screen: "Waiting for someone to accept on <PC name>…
     The PC shows code <CODE>; it must match: <CODE>." with a Cancel button (closes the socket).
   - Read the 5-byte reply: 0 = accepted (save the PC with addedBy "request"; the person at the PC may have
     ticked "let this device in next time", but always save it: if they didn't, the next normal connect
     answers status 1 and the app shows "This PC no longer knows this phone. Ask to connect again."), then
     continue at CONNECTION step 7 and stream. 5 / 6 / 9 = show the status text.

D. LOG IN WITH PIN OR PASSWORD (hello kind 4, SRP-6a)
   Constants: N = the 2048-bit prime of RFC 5054 (hex below), g = 2, H = SHA-256. All numbers are unsigned
   big-endian. PAD(x) = x as exactly 256 bytes (left-pad with zeros). In Kotlin use BigInteger(1, bytes) to
   read, and strip the extra leading 0 byte of toByteArray() before padding.
   N = AC6BDB41324A9A9BF166DE5E1389582FAF72B6651987EE07FC3192943DB56050A37329CBB4A099ED8193E0757767A13DD523
       12AB4B03310DCD7F48A9DA04FD50E8083969EDB767B0CF6095179A163AB3661A05FBD5FAAAE82918A9962F0B93B855F9
       7993EC975EEAA80D740ADBF4FF747359D041D5C33EA71D281E446B14773BCA97B43A23FB801676BD207A436C6481F1D2
       B9078717461A5B9D32E688F87748544523B524B0D57D5EA77A2775D2ECFA032CFBDBF52FB3786160279004E57AE6AF87
       4E7303CE53299CCC041C7BC308D82A5698F3A8D0C38271AE35F8E9DBFBB694B5C803D89F7AE435DE236D525F54759B65
       E372FCD68EF20FA7111F9E4AFF73   (one number, 512 hex digits, no spaces)
   Steps:
   1. a = 32 random bytes (SecureRandom) as a number; A = g^a mod N.
   2. Send: ASCII "RPH3", byte 4, 1 byte username length, the username (UTF-8, max 64 bytes), PAD(A)
      (256 bytes), a new 32-byte token, 1 byte name length, the device name.
   3. Read 5 bytes. If the status is not 7, show its text and stop. Then read salt (16 bytes) and B
      (256 bytes). Stop with "The PC sent an invalid login answer." if B mod N == 0.
   4. Compute:
        k  = H(PAD(N) || PAD(g))
        u  = H(PAD(A) || PAD(B))                       (as a number)
        x  = H(salt || H(lowercase(username) + ":" + secret as UTF-8))   (as a number)
        S  = (B - k * g^x mod N  + N) mod N, raised to (a + u * x), mod N
        K  = H(PAD(S))
        M1 = H(PAD(A) || PAD(B) || K || F)             (F = the 32-byte certificate hash from B above)
        M2 = H(PAD(A) || M1 || K || F)
   5. Send M1 (32 bytes). Read 5 bytes: status 0 means the PIN/password was right; then read 32 bytes and
      compare them with M2 using MessageDigest.isEqual. If they differ, close and show "That PC couldn't
      prove it is PC <ID>. Don't log in from this network." Status 3 / 8 / 9: show the status text.
   6. On success save the PC (addedBy "account:<username>") with the token and F, then continue at
      CONNECTION step 7 and stream. Clear the PIN/password from memory; never store it.
   Test vector (write a unit test with it): username "keval", secret "123456", salt = bytes 00 01 02 … 0f,
   F = 32 bytes of 0xab, a = 32 bytes of 0x01, b (the PC's secret) = 32 bytes of 0x02. Then
      PAD(A) = 6dd7b6061e0816d10a5b9204a859fc042153cf8c3337b1449b063f1f9dccbbe7333b96115a5525620e320eb4a85bdf30b8deedb3490802442e2c8777bbd0e612ce11e845e9566aa461dcb1e7b7ea7e3151d1c7a561683717d1521854c1fe1affe299678b450be8eae0b99c6e31499b725a204af4377d6eda04a9d5238136d5a4bd896fcdeabc24992165a22afcd60bb41ebbcaf6c72e22377d5ae2f2954c52110691cdcd504d95faf506ebfa742abe14a4350ee1fb7b1203d0eab2c8a280cee46f5f4d89f0e7074fa9e843b21749dd246f14eee1ad5760e46fbc76a103e5e1522cdacaa8cca8fdea52f9967e7515c466fb279f85fbebf9bd020af73146577d52
      PAD(B) = 3af722d715db53c970c3ea4ebb07319a2b0dac9caa2346d8e2afa0f76eb3f4756aba9864574b429734ab0136b2f21fbb5e8d763ab87f23ddfa8f434e1fdf1b2b478a68a8e147e04221e668a5e04fee53fe2d095b72b8a6064400f1387c0dbc5a9c2490de2cf9a88d6b04dd424ff4a52efec4685f7397d59ac144bac32be4ade91c0d4bdfae758dce6cd2514db06ef63710580a6b54ee9f6193024d552fd132ff420a91b5a4aa3731ea9bb91a7ac405864b6bcdb4365c5c4fd539c7670e7edf37d8bb8b65c01578a972d3301a091dc8163657b1a620e56d5e21ce345940ace7c5c2511c64bc2f8cfb9c710283d6beb28d9c97c9690cde11de873fdbcb884755c9
      M1 = 86513656b165a0bd2a150aca3319b8562784bbf347ce5f6f4c450e871826ddb6
      M2 = b6b2a92b0f50be5d201aae8db57674246576b62851d88a34c17abb0c462aaf97
   (verifier v = g^x mod N = 48936c761651069fcb801fe1c53e8941b0c70ae47a86930f4de2c4c87c940e12e055e421ee0bfbe3d0346536eb4ae6a48801734b0849b93b051e39a33e1d42b0147def707480db456f2e81a28c8d4028358ff40bde9e2a3d3f8f849734a7c985dc864b7c2bf6cdaef4504775b4568930ff3fd8c5ecc5462f2ed4ff7e327d527e2c40403d6649ac2b6453d2533520a3cf62a81cb17ed7935f42870b9e2e70197901e9702404b3576d36e5e3a4b031024efdd90a5e7083b94b5e18607197b25d9e4ffec9597dd07a2eb1fd8e201dc72d1c2417d4fe9a6ead03abed24d7dc1edb4ff8e7272825eb75ac1a835eb3e48219d7e2507088574ca9908c2d76d8b6a655bf; the PC computes B = (k*v + g^b) mod N.)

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
  by "\n", keys lan, routes, id, phone, ts, vpn and wan (ts, vpn and wan only when available; phone is for the VERSION CHECK; ignore keys you
  don't know). id is the PC's 9-digit ID:
  save it as pcId. Save lan as lanAddress and wan as internetAddress; when
  wan is missing, keep the saved value. "vpn" can appear several times, one line per VPN the PC runs, best first:
  vpn=<IP:port> <VPN name>, e.g. "vpn=100.101.102.103:47900 Tailscale" and "vpn=10.147.17.5:47900 ZeroTier".
  Replace vpnAddresses with these lines, in this order, then add back at the end any saved entry whose name is
  not among them (that VPN may just be off on the PC now); drop entries with an empty name whose address is
  now listed. If there is no vpn line but there is a ts line (older PC app), save ts as the "Tailscale" entry.
  If there is neither, keep the saved list.
  routes lists the routes the PC allows as letters: l = home Wi-Fi, t = VPN, i = internet (e.g. "lt").
  Save it as allowedRoutes and, from then on, skip routes whose letter is missing (if it was never received,
  try all). The CONNECTION CHECK shows them. This keeps
  the routes up to date without pairing again (for example when the home internet address changes).
  The PC also starts at a lower quality when the phone connects over a VPN or the internet; nothing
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
- type 14 = typing spot: u16 top, u16 bottom (see KEEP THE TYPING SPOT VISIBLE ABOVE THE KEYBOARD).
- type 15 = now playing on the PC: a UTF-8 JSON object, sent once shortly after connecting and again on every change
  (see MEDIA CONTROLS): {"state":"playing","title":"…","artist":"…","album":"…","position":61000,"duration":215000,
  "next":true,"previous":true,"seek":true,"art":3}. state is playing, paused or none (nothing is open that plays
  media). Times are milliseconds; duration 0 = unknown (a live stream). art is the number of the cover, 0 = none.
- type 16 = cover picture: u32 number (the "art" above; it arrives before the type 15 that uses it), then the bytes
  of a JPEG or PNG file.
- type 17 = mouse pointer: u16 x, u16 y, each 0..65535 across the PC picture. Comes only while zoomed in (kind 18).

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
| 17   | phone keyboard | u8 open: 1 the on-screen keyboard is open, 0 it closed                  |
| 18   | zoomed         | u8 on: 1 the picture is zoomed in (the PC then sends type 17), 0 it is not any more |
| 19   | media          | u8 command: 1 play, 2 pause, 3 play/pause, 4 next, 5 previous (1 byte); 6 seek, then u64 milliseconds (9 bytes) |
| 20   | video          | u8 on: 0 the PC stops sending video (sound and everything else go on), 1 video starts again with a type 7 and a keyframe |
| 21   | phone app      | u16 PHONE_APP_VERSION, sent after every type 7 (see VERSION CHECK)       |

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
onGenericMotionEvent). It knows the rectangle where the video is drawn right now (after letterboxing, zoom and the
keyboard shift; see ZOOM).

It must receive every finger:
- onTouchEvent returns true for every event, and calls parent.requestDisallowInterceptTouchEvent(true) on ACTION_DOWN.
- Handle ACTION_DOWN, ACTION_POINTER_DOWN, ACTION_MOVE, ACTION_POINTER_UP, ACTION_UP and ACTION_CANCEL, and follow the
  fingers by pointer id, not by index.
- No Compose element that covers the whole stream screen may use pointerInput, clickable or a gesture detector while
  the session menu, the Games overlay and dialogs are closed: it would swallow the touches, and with them the second
  finger. The "tap outside closes the menu" layer exists only while the menu is open.

One gesture at a time. From the first finger down until the last finger is up, exactly one of these runs, and once it
is chosen it never changes into another one (slop = 8 dp):
- one finger: tap, long press, move or drag, as described for the two modes below.
- two fingers: a second finger landed before the one-finger gesture was chosen (or during a plain Trackpad move, which
  then stops). Decide between zoom and scroll with exactly this function, on every move until it returns a value:

enum class TwoFinger { ZOOM, SCROLL }

/** spanChange: how much the distance between the fingers changed since both were down.
 *  moved: how far the point between them moved since then. All in px. */
fun twoFinger(spanChange: Float, moved: Float, slop: Float): TwoFinger? = when {
    kotlin.math.abs(spanChange) > slop && kotlin.math.abs(spanChange) > moved -> TwoFinger.ZOOM
    moved > slop -> TwoFinger.SCROLL
    else -> null
}

  ZOOM: see ZOOM. SCROLL: vertical = round(finger movement down in pixels * 2), horizontal = round(finger movement left
  in pixels * 2), so content follows the fingers like on a phone. Send kind 5 for every move event. No mouse move, no
  mouse button and no zoom while scrolling.
  Both fingers up within 250 ms without a decision = two-finger tap: right click.
- three fingers: a third finger landed before zoom or scroll was decided: moves the zoomed picture (see ZOOM). Nothing is
  sent to the PC.
- When a finger lifts in a two- or three-finger gesture, ignore the remaining fingers until all are up, so the pointer
  never jumps.
- Don't use ScaleGestureDetector: its large minimum finger distance makes small pinches fail.

Trackpad mode (default). The phone screen is a laptop touchpad:
- One finger moves: send kind 2 with dx, dy = finger movement in pixels times the trackpad speed setting, divided by
  the current zoom (so a zoomed picture gives finer control).
  Keep the fractional remainder for the next event. Clamp each value to -32768..32767.
- One-finger tap (finger down less than 200 ms and moved less than 10 dp): left click.
- Tap, then touch again within 300 ms and move: drag. Send left button down when the second touch starts
  moving, moves while dragging, left button up when the finger lifts.
- Long press, one finger, 600 ms without moving: right click (vibrate briefly).
- Two-finger tap, scroll and zoom as above.

Direct-touch mode. The phone screen maps onto the PC screen:
- A position on the PC = kind 3 with x = (touchX - videoLeft) / videoWidth * 65535 and
  y = (touchY - videoTop) / videoHeight * 65535 (clamped to 0..65535), with the rectangle on screen right now.
- Finger down inside the video rectangle: send kind 3 with that position, but do NOT press the button yet, because a second finger
  may follow for a zoom or scroll. Then:
  - finger lifts within 600 ms without moving more than the slop: left button down, left button up (a click);
  - finger moves more than the slop: left button down (still at the first position), then kind 3 for every move, and left button
    up when it lifts (a drag);
  - 600 ms without moving: right click at that point (vibrate briefly), and nothing when it lifts.
- Touches outside the video rectangle are ignored for clicks and drags, but count for zoom and scroll.
- Two fingers: two-finger tap = right click at the first finger's point; scroll and zoom as above.

On-screen keyboard (session menu "Keyboard"):
- RemoteInputView returns true from onCheckIsTextEditor and is focusable in touch mode. "Keyboard" calls
  requestFocus() and InputMethodManager.showSoftInput(view, 0). It is hidden with the key row's last key, the
  phone's own way of closing the keyboard, or by opening the session menu.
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
- While the keyboard is open, show ONE row of special keys directly above it, 40 dp high, over the full width.
  It never scrolls; all keys have the same width:
  Esc, Tab, Ctrl, Alt, Shift, Win, ←, ↑, ↓, →, Del, Fn, and a "hide keyboard" icon as the last key.
  Fn swaps the row for: F1 to F12, Home, End, PgUp, PgDn, and a back arrow that returns to the first row.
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
- Release pointer capture when the stream screen is paused or the session menu opens.

==================================================
KEEP THE TYPING SPOT VISIBLE ABOVE THE KEYBOARD
==================================================

While the phone keyboard is open it covers the lower half of the picture, so the text box being typed into on
the PC would be hidden. Fix: slide the picture up so that spot sits above the keyboard and the key row.

Window setup:
- The stream Activity draws edge to edge: WindowCompat.setDecorFitsSystemWindows(window, false), and
  android:windowSoftInputMode="adjustResize" in the manifest. Hide the bars with WindowInsetsControllerCompat
  only. Do NOT use FLAG_FULLSCREEN or the old SYSTEM_UI_FLAG_* values: with them the keyboard height is not
  reported.
- Keyboard height in px: WindowInsets.ime.getBottom(LocalDensity.current) in Compose. The keyboard is open when
  it is above 0. Do NOT put imePadding(), safeDrawingPadding() or similar on the video, and never resize the
  SurfaceView for the keyboard: the picture keeps its size and only moves.
- The keyboard must never go full screen in landscape (its own white text box over everything). The two
  imeOptions flags IME_FLAG_NO_FULLSCREEN and IME_FLAG_NO_EXTRACT_UI under INPUT prevent that; both are required.

Messages:
- When the keyboard opens, send kind 17 with 1; when it closes, send kind 17 with 0. While it is open, also send
  kind 17 with 1 again after every type 7 message (a new stream or another monitor).
- While it is open the PC sends type 14 with the top and bottom of the text cursor (or of the mouse pointer when
  that moved last), each 0..65535 from the top to the bottom of the PC picture. Keep the latest one.
- If no type 14 came within 500 ms after kind 17 (older PC app), use this instead until one arrives: in Direct
  touch the height of the last tap on the picture, in Trackpad mode 65535 for both (the bottom of the picture).

Moving the picture:
- visibleBottom = screen height - keyboard height - key row height (the full screen height while the keyboard is closed).
- Whenever type 14 arrives or the keyboard height changes, compute the picture's new top with followAxis from ZOOM:
  top = followAxis(top, pictureHeight, screenHeight, visibleBottom, spotTop / 65535f, spotBottom / 65535f, margin,
  center = true), with margin = 24 dp in px. Because it keeps the current place while the spot is still seen, the
  picture doesn't jump on every letter.
- Animate the move over 120 ms. The session button, stats and all overlays stay where they are.
- When the keyboard closes, animate to placeAxis(top, pictureHeight, screenHeight, screenHeight).
- In Direct touch, never move the picture while a finger is down; do it when the finger lifts. In Trackpad mode
  move it right away, so the picture follows the pointer.

==================================================
ZOOM (pinch the PC picture)
==================================================

A pinch makes the picture itself bigger on the phone, in both touch modes. Nothing is zoomed on the PC, so never
send Ctrl + scroll for it. The zoom goes from 1 (the whole PC screen) to 5.

State: zoom, and left and top = where the picture's top-left corner is on screen, in px. fitLeft, fitTop, fitWidth and
fitHeight are the letterboxed picture at zoom 1; pictureWidth = fitWidth * zoom, pictureHeight = fitHeight * zoom.
The video rectangle used everywhere else is (left, top, pictureWidth, pictureHeight).

Use exactly these functions, for x (screen width) and y (screen height) separately:

/** Keeps the picture on screen: centered when it is smaller than the screen, without gaps when it is bigger.
 *  full = screen size, visible = the part not covered by the keyboard. */
fun placeAxis(pos: Float, size: Float, full: Float, visible: Float): Float {
    val start = maxOf(0f, (full - size) / 2f)
    return pos.coerceIn(minOf(start, visible - size), start)
}

/** New position while pinching: the point under the fingers stays under the fingers. ratio = new zoom / old zoom. */
fun zoomAxis(pos: Float, fingersBefore: Float, fingersNow: Float, ratio: Float): Float =
    fingersNow - (fingersBefore - pos) * ratio

/** Moves the picture only when the spot (from..to, 0..1 along the picture) is not visible. */
fun followAxis(
    pos: Float, size: Float, full: Float, visible: Float,
    from: Float, to: Float, margin: Float, center: Boolean,
): Float {
    val start = pos + from * size
    val end = pos + to * size
    val wanted = when {
        start >= margin && end <= visible - margin -> pos
        center -> visible / 2f - (from + to) / 2f * size
        start < margin -> margin - from * size
        else -> visible - margin - to * size
    }
    return placeAxis(wanted, size, full, visible)
}

- On every move of a ZOOM gesture: newZoom = (zoom * span now / span at the previous event) limited to 1..5, ratio = newZoom /
  zoom; then left and top = placeAxis(zoomAxis(...)) with the point between the two fingers before and now. So
  moving both fingers during the pinch also moves the picture. visible = the screen width for x and visibleBottom for y.
- When the fingers lift with a zoom below 1.05, animate back to exactly 1 (150 ms).
- Three-finger drag while zoomed in: left += dx, top += dy, each through placeAxis.
- Apply it to the SurfaceView only, without changing its layout size: pivotX = 0, pivotY = 0, scaleX = scaleY = zoom,
  translationX = left - fitLeft, translationY = top - fitTop. (Android 7 and newer move and scale a SurfaceView in
  step with the other views.) Call these inside the touch event, not through Compose state, so it stays smooth.
- When zoom goes above 1 send kind 18 with 1, back at 1 send kind 18 with 0. After every new connection send
  kind 18 with 1 if still zoomed in.
- In Trackpad mode, on every type 17 while zoomed in and no zoom or three-finger gesture runs, keep the pointer in view:
  left = followAxis(left, pictureWidth, screenWidth, screenWidth, x / 65535f, x / 65535f, 48 dp, center = false), and the
  same for top with y and visibleBottom, but leave top alone while the phone keyboard is open (type 14 decides then). In Direct touch
  ignore type 17.
- While pinching, and 1 s after, show a small dark pill at the top center with the zoom, e.g. "150%", and a × that
  goes back to 100%. The pill is also shown for 3 s after every pinch that ends zoomed in, then it fades away.
- Zoom stays while the menu opens, the quality changes or the app reconnects. Reset it to 1 when the monitor changes,
  the picture's aspect ratio changes, or the stream screen is opened for a new connection.
- While the on-screen gamepad is visible, two fingers never zoom or scroll (they are on the controls), and the zoom stays as it is.
- Unit test (px):
  placeAxis(-50, 1080, 1080, 1080) = 0; placeAxis(500, 3840, 2400, 2400) = 0; placeAxis(-9999, 3840, 2400, 2400) = -1440;
  placeAxis(0, 1920, 2400, 2400) = 240 (centered);
  zoomAxis(0, 600, 600, 2) = -600; zoomAxis(-600, 600, 700, 1) = -500;
  followAxis with size 1080, full 1080, visible 400, margin 60, center true: from 0.92592, to 0.94444, pos 0 → -680;
  from 0.45777, to 0.47303, pos 0 → about -302.6; from 0.01526, to 0.03052, pos 0 → 0; pos -680 with from 0.92592,
  to 0.94444 → -680; and with visible 1080, pos -680 → 0;
  followAxis(0, 3840, 2400, 2400, 0.75, 0.75, 120, false) = -600;
  twoFinger(40, 20, 24) = ZOOM; twoFinger(5, 60, 24) = SCROLL; twoFinger(10, 10, 24) = null.

==================================================
TOUCH CIRCLES (show every touch and gesture)
==================================================

Every touch on the PC picture shows where it is and what it did, in both touch modes. Draw them in one custom View named
TouchFeedbackView (Canvas), as large as the screen, added to RemoteInputView AFTER the SurfaceView so it is above
the video. It is not clickable or focusable and its onTouchEvent returns false. RemoteInputView tells it what
happens; it never decides gestures itself.
- Never call setZOrderOnTop or setZOrderMediaOverlay on the SurfaceView: the video would then cover the circles.
- Don't draw the circles in RemoteInputView's own onDraw or on the SurfaceView's Canvas: neither can be seen over the video.
- The circles are drawn at the fingers and are not scaled or moved by the zoom.

What to draw (teal = #14B8A6; every shape also has a thin #000000 40% outer line, so it shows on white and on black):
- Finger down: a 44 dp circle at the finger, teal 25% fill and 2 dp teal ring, grows from 60% to 100% size in 80 ms, follows
  the finger, and fades out in 200 ms after it lifts. One per finger.
- Left click: a ring that grows from 22 to 40 dp radius and fades out, 300 ms.
- Double click (two clicks within 400 ms): two such rings, 90 ms apart.
- Long press: from 200 ms on, an orange (#F59E0B) arc fills around the finger's circle and is full at 600 ms.
- Right click (long press or two-finger tap): the click ring in orange, at the finger or between the two fingers.
- Drag: the finger's circle becomes filled (60%) while the button is held.
- Scroll: both finger circles, and between them a 36 dp dark round badge with an arrow in the scroll direction (up, down, left, right).
- Zoom: both finger circles joined by a 2 dp teal line.
- Three-finger move: the three circles and a four-way arrow badge between them.
Use one ValueAnimator or postInvalidateOnAnimation, and stop redrawing when nothing is visible. Make no objects inside
onDraw. Animations must also finish when the next touch starts meanwhile (keep a small list of running rings, at most 10).

==================================================
SESSION MENU (the floating button on the stream screen)
==================================================

There is NO toolbar and nothing that scrolls. All controls sit behind one small floating button that opens a
round menu of 5 tiles, like AnyDesk's session menu.

Floating button:
- 44 dp circle with the app's logo, semi-transparent dark background. It sits on the left or right screen edge
  (14 dp in, inside the display cutout, so the menu tiles fit fully on screen). Default: right edge, vertical middle. Dragging moves it; on release it
  snaps to the nearer of the two edges. Save the side and height.
- 3 seconds after the last use it fades to 35% opacity; touching it brings it back to 100%.
- It is drawn above everything else, and a touch on it is never sent to the PC.
- While the on-screen gamepad is visible, the button moves to the top-center just below Back/Guide/Start
  (center 84 dp from the top) and can't be dragged, so it never covers a gamepad control.

Tap on it opens the menu (150 ms scale and fade). If the phone keyboard is open, close the keyboard first.
- 5 round tiles, 64 dp each, icon with a one-word label under it inside the circle, placed on a half circle
  with radius 108 dp around the button, 45 degrees apart, opening towards the middle of the screen: to the
  left from the right edge, to the right from the left edge, downwards from the top-center.
  While the menu is open, slide the button up or down if needed so that all 5 tiles are fully on screen
  (button center at least 148 dp from the top and bottom edges, except in the top-center position), and slide
  it back when the menu closes.
- From the top (from the left when it opens downwards):
  1. Keyboard: opens the phone keyboard and closes the menu.
  2. Input: opens a panel with "Trackpad", "Direct touch" (a check mark on the current one) and "Gamepad"
     (switch).
  3. Actions: opens a panel with "Games", "Send file" and "Send clipboard to PC".
  4. View: opens a panel with "Monitor 1 of 2" (only when the PC reports more than one; tap = next),
     "Sound" (switch), "Stats" (switch) and "Connection: Home Wi-Fi" (the current mode; tap to pick another,
     see CONNECTION step 0).
  5. Disconnect (red): the same confirmation dialog as the phone's Back button.
- A panel is a dark rounded card, 240 dp wide, that replaces the tiles next to the button. At most 4 rows, each
  48 dp high with an icon and a label, plus a small back arrow and the panel's name on top. Everything fits
  without scrolling.
- Games, Send file, Send clipboard, Monitor, Connection and the two touch modes close the menu after the tap.
  The Gamepad, Sound and Stats switches leave it open, except that turning Gamepad on closes it.
- Tapping anywhere outside closes the menu; that tap is not sent to the PC. The phone's Back button also
  closes an open panel or menu first.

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
- When type 15 changes to playing, call pause() and play() on the running AudioTrack once: Android gives the earbuds' buttons
  to the app that started playing last, and this makes that this app.
- The session menu's Sound switch mutes by pausing the AudioTrack and dropping incoming packets (the PC keeps sending).
- Stop and release the decoder and the AudioTrack when the connection ends or drops, not when the stream screen is only hidden.

==================================================
MEDIA CONTROLS (notification, lock screen, earbuds, watch)
==================================================

While connected, the app is a normal media player for Android, like YouTube or Spotify: it has a player in the
notification shade and on the lock screen, and the buttons of Bluetooth earbuds, a watch or a headset reach it. Every
command goes to the PC, which controls whatever plays there. Use the platform classes android.media.session.MediaSession and
Notification.MediaStyle; no extra library.

A. SERVICE
- StreamService, a foreground service (android:foregroundServiceType="mediaPlayback", exported false), owns the connection:
  the socket, the reader, writer, ping, audio and file threads, the MediaSession and the notification. The stream
  screen binds to it and only adds the picture and the touch input. Start it with startForegroundService when the user connects (the
  app is visible then, as Android 12 requires), and call startForeground at once with
  ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK. Return START_NOT_STICKY.
- When the connection ends (Disconnect, an error, reconnecting failed): release the MediaSession, stopForeground(STOP_FOREGROUND_REMOVE) and stopSelf.
- The stream Activity has launchMode="singleTop"; tapping the notification brings the running stream back.

B. MEDIA SESSION
- Create one MediaSession per connection, setActive(true) as soon as the PC answered status 0.
- On every type 15:
  - MediaMetadata: METADATA_KEY_TITLE, METADATA_KEY_ARTIST, METADATA_KEY_ALBUM, METADATA_KEY_DURATION (leave it out if
    duration is 0) and METADATA_KEY_ALBUM_ART. If title is empty: title = "PC sound", artist = the PC's name.
    If state is none: title = the PC's name, artist = "Nothing playing", no cover.
  - PlaybackState: STATE_PLAYING with speed 1f, or STATE_PAUSED with speed 0f (also for none), the position, and
    SystemClock.elapsedRealtime() as the update time. The seek bar then runs by itself. Actions always: ACTION_PLAY or
    ACTION_PAUSE or ACTION_PLAY_PAUSE or ACTION_SKIP_TO_NEXT or ACTION_SKIP_TO_PREVIOUS; plus ACTION_SEEK_TO when seek is
    true. Always keep next and previous, even when the PC says false: earbuds and watches need them.
    Add one custom action "Disconnect" (× icon).
- Cover: keep the last type 16 by its number, decode it off the main thread with inSampleSize to at most 512 px on the longer side, and use it
  when its number equals art. art = 0 or a picture that can't be decoded: the app's logo.
- MediaSession.Callback: onPlay → kind 19 [1], onPause → [2], onSkipToNext → [4], onSkipToPrevious → [5], onSeekTo(ms) → [6 + u64 ms],
  onStop → [2], onCustomAction "Disconnect" → disconnect. Do not override onMediaButtonEvent: Android's own version already
  turns the earbuds' tap, double tap and long keys into these calls.
- After onPlay, onPause or onSeekTo show the new state right away; the PC's next type 15 corrects it if needed.
- Older PC app: if no type 15 came within 3 s after connecting, send key presses instead (kind 6, down then up): play and pause = VK 0xB3,
  next = 0xB0, previous = 0xB1. Flip the shown state on each play or pause, title = the PC's name, no seek bar.
- Never consume KEYCODE_MEDIA_* keys or the volume keys in dispatchKeyEvent. Volume keys, and the volume on earbuds or a watch, change the
  phone's own media volume.

C. NOTIFICATION
- Channel "media", name "Now playing", IMPORTANCE_LOW, no badge. One ongoing notification: small icon = the app's logo in one
  color, title, artist, cover as large icon, VISIBILITY_PUBLIC, CATEGORY_TRANSPORT, Notification.MediaStyle() with setMediaSession(token) and
  setShowActionsInCompactView(0, 1, 2).
- Actions: Previous, Play or Pause (matching the state), Next, Disconnect (×). Each is a PendingIntent to StreamService (FLAG_IMMUTABLE)
  and does the same as the session callback.
- Update it only when the title, artist, cover or state changes, not for the position.

D. LEAVING THE STREAM SCREEN (screen off, Home button, another app)
- If "Keep playing when the phone is locked" is on: the connection stays. In surfaceDestroyed stop and release the video
  decoder and its render thread only, send kind 20 with 0 and skip any video frame that still arrives. Sound, media controls,
  clipboard from the PC and file transfers go on. Hold a PARTIAL_WAKE_LOCK and a WifiLock (WIFI_MODE_FULL_HIGH_PERF) while in the
  background, and release both when the stream screen is back or the connection ends.
- When the stream screen is back (surfaceCreated): send kind 20 with 1 and start the decoder at the next keyframe. If no keyframe comes
  within 3 s (older PC app), reconnect with the saved token.
- If the connection is made again in the background, send kind 20 with 0 right after status 0.
- In the background with nothing playing (state not playing) for 30 minutes and no file transfer: disconnect, to save battery.
- Swiping the app away from the recent apps (onTaskRemoved): disconnect.
- If the setting is off: leaving the stream screen closes the connection, and coming back reconnects.

E. CALLS AND OTHER APPS
- When type 15 changes to playing and Sound is on, request audio focus: AudioFocusRequest AUDIOFOCUS_GAIN, USAGE_MEDIA. PC sound itself
  (games, Windows sounds) never requests it.
- AUDIOFOCUS_LOSS_TRANSIENT (a phone call): send pause if the PC is playing, and send play again on AUDIOFOCUS_GAIN, but only if this pause
  was sent by the app. AUDIOFOCUS_LOSS (another player started): send pause and abandon the focus.
  AUDIOFOCUS_LOSS_TRANSIENT_CAN_DUCK: AudioTrack volume 0.3 until AUDIOFOCUS_GAIN.
- AudioManager.ACTION_AUDIO_BECOMING_NOISY (earbuds disconnected), receiver registered while connected: send pause if the PC is playing,
  so its sound doesn't suddenly come out of the phone's speaker.
- Sound switched off, or "Play PC sound" off: the notification still works. When type 15 changes to playing, play 300 ms of silence once through an
  AudioTrack with USAGE_MEDIA, so Android still sends the earbuds' buttons to this app.

==================================================
CLIPBOARD
==================================================

When "Share clipboard" is on:
- PC → phone (type 4): on the main thread, set ClipboardManager's primary clip to
  ClipData.newPlainText("From PC", text). Remember it as lastClipboard.
- Phone → PC: when the stream screen gains window focus, and in a ClipboardManager.OnPrimaryClipChangedListener
  registered while the stream screen is visible, read the primary clip's text (coerceToText). If it is not
  empty and differs from lastClipboard, send kind 8 and set lastClipboard.
- The session menu's "Send clipboard to PC" row sends the current phone clipboard text as kind 8 right away.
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
- The video decoder and render thread live from surfaceCreated to surfaceDestroyed. The connection and all other threads belong to
  StreamService (see MEDIA CONTROLS). In surfaceDestroyed release every key and button still held and set all gamepads to 0. When the
  connection is closed, stop all threads and release the AudioTrack; before closing, send key-up for any sticky modifier still held.

==================================================
STATS OVERLAY (refresh once per second, when enabled)
==================================================

- received fps, shown fps, Mbit/s, dropped video frames
- reconnect count for this session
- average and maximum decode time in ms (render time minus presentationTimeUs)
- network round-trip time in ms, and the route in use (home Wi-Fi, the VPN's name, or internet)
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

- If the last type 7 said gamepad=missing, the Gamepad switch shows a dialog instead: "To use the phone as
  a controller, open Remote Play on the PC and click 'Download the controller driver' (one-time install,
  then reconnect)." If gamepad=off: "The gamepad is turned off in the PC app's settings."
- On-screen gamepad (session menu, Input, "Gamepad" toggles it; also shown at stream start if the setting is on):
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

- "Games" in the session menu sends kind 10 and opens a full-screen Compose overlay over the stream with a dark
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
- "Send file" in the session menu opens the system picker with ActivityResultContracts.OpenMultipleDocuments("*/*").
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

- From type 7 keep display and displays. When displays > 1, the session menu's View panel shows "Monitor <display+1> of
  <displays>"; tapping it sends kind 15 with (display + 1) % displays. The PC restarts the stream on that
  monitor (a short pause, then a new type 7 and a keyframe). Direct-touch positions automatically map to the
  monitor being shown; nothing else to change on the phone.

==================================================
VERSION CHECK
==================================================

The PC app updates itself. This phone app doesn't: I build it here and install it over the old one. So both sides tell
each other their version, and the app says so when one of them is behind.

- Define this line exactly, at the top level of the file with the protocol constants:
const val PHONE_APP_VERSION = 10
  Set versionCode to the same number and versionName to "10". Never change the applicationId, or the new app installs next
  to the old one and every PC has to be added again.
- After EVERY type 7 (not only the first), queue kind 21 with PHONE_APP_VERSION as u16: 15 00 02 00 0A.
- The "phone" line of type 5 (e.g. "phone=10") is the phone app version that goes with that PC app. Save it with the PC as
  pcPhoneApp. If a type 5 has no such line, save 0. A PC that has not sent a type 5 to this version of the app yet: -1.
- On the home screen, between the address box and the "Your PC" block, show at most one card (#2A2B2F, 8 dp corners, orange
  icon) about the saved PCs:
  - Any pcPhoneApp greater than PHONE_APP_VERSION: title "Phone app update", text "<PC name> goes with phone app <n>. This is
    <PHONE_APP_VERSION>. Build the new one in Google AI Studio and install it over this one; don't uninstall this one first,
    or your PCs are gone.", buttons "Get the text" (opens
    https://github.com/lapislui/my-latest-anydesk-plan/releases/latest in the browser with Intent.ACTION_VIEW; catch
    ActivityNotFoundException) and "Later".
  - Otherwise, any pcPhoneApp from 0 up to PHONE_APP_VERSION - 1: title "PC app update", text "Remote Play on <PC name> is older than
    this phone app. It updates itself when no device is connected, or open it on the PC and press Check for updates.",
    button "Later".
  - "Later" hides that card until the numbers change (save the PC's fingerprint with pcPhoneApp and PHONE_APP_VERSION).
- Never block or refuse a connection because of these numbers, and never show the card on the stream screen.
- Never download or install an APK from inside the app, and add no permission for it.

==================================================
MUST STILL WORK (check each one in the code before you finish)
==================================================

1. Pinch with two fingers zooms the picture from 100% to 500% around the fingers, in Trackpad and in Direct touch mode.
2. Two fingers moving together scroll, and never zoom by accident. A pinch never clicks, drags or scrolls on the PC.
3. While zoomed in, a tap in Direct touch lands on the exact spot under the finger, and in Trackpad mode the picture follows the pointer.
4. Every tap, long press, drag, scroll and pinch shows its circles above the video.
5. The notification player shows what plays on the PC, and its buttons, the lock screen, earbuds and a watch control the PC.
6. With the phone locked, the PC's sound goes on, and unlocking brings the picture back within about 3 seconds.
7. Kind 21 goes out after every type 7, and no version difference ever stops a connection.
8. Everything else described above: home screen, connect by ID, keyboard with the picture sliding up, session menu, gamepad,
   games, files, monitors, clipboard, reconnect.

Deliver the complete project with every file. No placeholders, no TODOs, no features beyond this.
