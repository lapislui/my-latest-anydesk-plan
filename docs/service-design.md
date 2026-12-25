# Lock screen and admin prompts: how it works

Windows shows the lock screen, the sign-in screen and admin (UAC) prompts on a protected desktop.
Only programs running as SYSTEM can see it ([DuplicateOutput](https://learn.microsoft.com/en-us/windows/win32/api/dxgi1_2/nf-dxgi1_2-idxgioutput1-duplicateoutput))
or type into it, and only a service allowed by policy can press Ctrl+Alt+Del
([SendSAS](https://learn.microsoft.com/en-us/windows/win32/api/sas/nf-sas-sendsas)). So this needs
a Windows service. It is optional, off by default, and needs no driver.

## Processes

| Process | Runs as | Does |
|---|---|---|
| `remote-play-service.exe --service` | SYSTEM, no desktop | Listens on the network, checks who connects, relays sessions |
| Remote Play (PC app) | signed-in user | Normal desktop, sound, files, clipboard, games |
| `remote-play-service.exe --worker` | SYSTEM, on the screen's session | Picture and input of protected desktops; also the normal desktop while the app isn't running. Exists only while an allowed device is connected |

The relay moves a session between app and worker when the screen changes desktop. The phone only
sees a new stream info and keyframe, which every phone app version already handles, so the
protocol didn't change. Ctrl+Alt+Del is the phone's normal Ctrl, Alt and Del keys.

Without the service everything runs as before, in the PC app alone.

## Why not simply run the whole app as SYSTEM

That is the usual shortcut. Then file transfers, the game library, clipboard and media code would
all run with full rights, and a bug in any of them would hand over the PC. Here they stay with the
user's rights.

## Rules

1. A device reaches protected desktops only after an administrator allowed that device (UAC prompt
   plus a window naming it). Pairing alone never gives this.
2. Worker input comes only from a device the service itself authenticated over TLS. The PC app
   has no message for it, so malware running as the user can't use the service to press Yes on an
   admin prompt.
3. Keys, devices and accounts live in `C:\Program Files\Remote Play Service\data`, open to SYSTEM
   and administrators only. The programs run from Program Files, never from the user's folder.
   The PC's TLS key moves there too and the user's copy is deleted: with it, the user's other
   programs could pose as this PC and collect the phone's token.
4. Settings from the app can't name a program to run; numbers are clamped (`ServiceConfig`).
5. A device belongs to the Windows user who paired it and doesn't reach another user's session
   unless an administrator allowed it.
6. The app checks that the pipe belongs to a session 0 process; the service checks the caller's
   user and rights from its token.
   Users can open the pipe but not serve it.
7. The firewall rules the service writes open only its own program, and it never removes other
   programs' rules: the port comes from the app without a Windows prompt.

8. The service accepts nobody until the app has sent its settings once, so it never opens a route
   or a kind of login the user had switched off.

## Known limits

- The app's settings (routes, kinds of login, input on or off) can be changed by any program of
  the user at the screen, with the service as without it. None of them allows a new device on the
  lock screen.
- Turning the service off gives back only the devices and accounts of the user who does it. Other
  Windows users of the PC have to pair again.

- The installer isn't signed, so the UAC prompt says "Unknown publisher".
- Until the first setup runs, the app folder is writable by the user's programs. Setup checks
  ffmpeg's hash and loads system libraries from System32 only, but can't vouch for itself unsigned.
  Likewise, malware already on the PC before the switch could have copied the TLS key; pairing
  again with a new key would rule that out.
- The service parses network input as SYSTEM. It is memory-safe Rust and authentication comes
  first, but a lower-privileged network process would be better still.
- BitLocker PIN and BIOS screens come before Windows; no software can show them.
- Tailscale must be set to "Run unattended", or it only connects after sign-in.
