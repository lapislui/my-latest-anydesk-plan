//! Turning the service on and off. The parts that change Windows run in a copy of the service
//! program started with administrator rights (one UAC prompt); the rest is for the PC app.
//!
//! The service program and its ffmpeg are copied to Program Files first: the PC app lives in the
//! user's own folder, where any of the user's programs could replace what then runs as SYSTEM.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr::{null, null_mut};
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{ERROR_SERVICE_DOES_NOT_EXIST, ERROR_SERVICE_EXISTS};
use windows_sys::Win32::System::Services::*;
use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, IDYES, MB_DEFBUTTON2, MB_ICONERROR, MB_ICONWARNING, MB_SETFOREGROUND, MB_YESNO};

use super::access::Access;
use super::client::{ask, run_elevated};
use super::win::{self, wide};
use super::{DeviceInfo, Reply, Request, EXE_NAME, SERVICE_NAME};
use crate::accounts::Accounts;
use crate::identity::{self, HostIdentity, PairedDevices};

const TITLE: &str = "Remote Play";
/// SHA-256 of the ffmpeg.exe the installer ships, set by the release build. Without it (a
/// development build) any ffmpeg.exe is taken.
const FFMPEG_SHA256: Option<&str> = option_env!("RPH_FFMPEG_SHA256");
/// The Ctrl+Alt+Del policy as it was before, to put back.
const OLD_POLICY: &str = "sas-policy-before.txt";

pub const EXIT_OK: i32 = 0;
pub const EXIT_FAILED: i32 = 1;
pub const EXIT_CANCELLED: i32 = 3;

fn install_dir() -> io::Result<PathBuf> {
    Ok(win::program_files()?.join("Remote Play Service"))
}

/// Keys, devices and accounts, open to SYSTEM and administrators only.
pub fn data_dir() -> io::Result<PathBuf> {
    Ok(install_dir()?.join("data"))
}

// ---- For the PC app ----

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Off,
    On,
    /// On, but older than the PC app.
    Outdated,
}

pub fn state() -> State {
    if !is_registered() {
        return State::Off;
    }
    let same = || -> io::Result<bool> { Ok(fs::read(bundled_exe()?)? == fs::read(install_dir()?.join(EXE_NAME))?) };
    // Without a copy to compare with there is nothing to update to.
    if same().unwrap_or(true) {
        State::On
    } else {
        State::Outdated
    }
}

/// The copy that came with the PC app.
fn bundled_exe() -> io::Result<PathBuf> {
    let exe = std::env::current_exe()?.with_file_name(EXE_NAME);
    if exe.is_file() {
        Ok(exe)
    } else {
        Err(io::Error::new(io::ErrorKind::NotFound, format!("{EXE_NAME} is missing next to the app; install Remote Play again")))
    }
}

fn elevated(exe: &Path, args: &str) -> Result<bool, String> {
    match run_elevated(exe, args)? {
        Some(0) => Ok(true),
        None => Ok(false),
        Some(c) if c == EXIT_CANCELLED as u32 => Ok(false),
        Some(_) => Err("Windows setup didn't finish; nothing else was changed".into()),
    }
}

/// Installs or updates the service and allows the devices in `ids`. The app's own engine must be
/// stopped. Ok(false) = the user said no.
pub fn turn_on(ids: &[String]) -> Result<bool, String> {
    let exe = bundled_exe().map_err(|e| e.to_string())?;
    let owner = win::current_user().map_err(|e| e.to_string())?;
    let from = identity::data_dir();
    let mut args = format!("--install --owner {owner} --from \"{}\"", from.display());
    if !ids.is_empty() {
        args.push_str(&format!(" --allow {}", ids.join(",")));
    }
    elevated(&exe, &args)
}

/// Removes the service and takes this user's devices and accounts back to the app.
pub fn turn_off() -> Result<bool, String> {
    let kept = ask(Request::Export);
    if !elevated(&bundled_exe().map_err(|e| e.to_string())?, "--uninstall")? {
        return Ok(false);
    }
    if let Ok(Reply::Export { devices, accounts }) = kept {
        let dir = identity::data_dir();
        let restore = || -> io::Result<()> {
            let mut d = PairedDevices::load(&dir)?;
            d.clear()?; // devices removed meanwhile must not come back
            for (id, name) in &devices {
                d.add_id(id, name)?;
            }
            let mut a = Accounts::load(&dir)?;
            for old in a.list() {
                a.remove(&old.user).map_err(io::Error::other)?;
            }
            for account in accounts {
                a.import(account)?;
            }
            Ok(())
        };
        restore().map_err(|e| format!("lock screen control is off, but the device list could not be saved: {e}"))?;
    }
    Ok(true)
}

/// Allows a device on the lock screen, after a UAC prompt. Ok(false) = the user said no.
pub fn allow(id: &str) -> Result<bool, String> {
    elevated(&install_dir().map_err(|e| e.to_string())?.join(EXE_NAME), &format!("--allow-device {id}"))
}

// ---- With administrator rights ----

struct Args {
    owner: String,
    from: PathBuf,
    allow: Vec<String>,
}

/// Runs the setup command in `args`, if it is one. Returns the exit code.
pub fn command(args: &[String]) -> Option<i32> {
    let value = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    let result = match args.first().map(String::as_str)? {
        "--install" => {
            let allow = value("--allow").map(|v| v.split(',').map(str::to_string).collect()).unwrap_or_default();
            match (value("--owner"), value("--from")) {
                (Some(owner), Some(from)) => install(&Args { owner, from: from.into(), allow }, args.iter().any(|a| a == "--quiet")),
                _ => Err("--install needs --owner and --from".into()),
            }
        }
        "--uninstall" => uninstall(),
        "--allow-device" => value("--allow-device").ok_or_else(|| "which device?".to_string()).and_then(|id| allow_device(&id)),
        _ => return None,
    };
    Some(match result {
        Ok(true) => EXIT_OK,
        Ok(false) => EXIT_CANCELLED,
        Err(e) => {
            eprintln!("{e}");
            if !args.iter().any(|a| a == "--quiet") {
                message(&format!("Lock screen control could not be changed.\n\n{e}"), MB_ICONERROR | MB_SETFOREGROUND);
            }
            EXIT_FAILED
        }
    })
}

fn message(text: &str, style: u32) -> i32 {
    // SAFETY: both strings outlive the call.
    unsafe { MessageBoxW(null_mut(), wide(text).as_ptr(), wide(TITLE).as_ptr(), style) }
}

/// Names the devices in a window that the user's other programs can't click: one of them may
/// have started this instead of the PC app.
fn confirm(names: &[String]) -> bool {
    let list: String = names.iter().map(|n| format!("  •  {n}\n")).collect();
    let text = format!(
        "Let these devices control the lock screen and admin prompts?\n\n{list}\n\
         They will be able to sign in to this PC with your Windows PIN or password, also right after a restart, \
         and to approve changes that need administrator rights.\n\nOnly say yes to devices that are yours."
    );
    message(&text, MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2 | MB_SETFOREGROUND) == IDYES
}

fn allow_device(id: &str) -> Result<bool, String> {
    let Reply::Devices(list) = ask(Request::ListDevices)? else { return Err("unexpected answer".into()) };
    let device: &DeviceInfo = list.iter().find(|d| d.id == id).ok_or("this device isn't paired any more")?;
    if !confirm(std::slice::from_ref(&device.name)) {
        return Ok(false);
    }
    ask(Request::SetFull { id: id.into(), on: true }).map(|_| true)
}

fn install(args: &Args, quiet: bool) -> Result<bool, String> {
    if !win::running_as_admin() {
        return Err("this needs administrator rights".into());
    }
    let at = |what: &'static str| move |e: io::Error| format!("{what}: {e}");
    let dir = install_dir().map_err(at("Program Files"))?;
    let data = data_dir().map_err(at("Program Files"))?;
    let known = PairedDevices::load(if data.join("paired.txt").exists() { &data } else { &args.from }).map_err(at("paired devices"))?;
    let names: Vec<String> = known.list().iter().filter(|(id, _)| args.allow.contains(id)).map(|(_, n)| n.clone()).collect();
    if !names.is_empty() && !quiet && !confirm(&names) {
        return Ok(false);
    }

    stop_service().map_err(at("stopping the old service"))?;
    fs::create_dir_all(&dir).map_err(at("creating the folder"))?;
    let me = std::env::current_exe().map_err(at("own path"))?;
    let ffmpeg = fs::read(me.with_file_name("ffmpeg.exe")).map_err(at("reading ffmpeg.exe"))?;
    if let Some(expected) = FFMPEG_SHA256 {
        let found = identity::hex(ring::digest::digest(&ring::digest::SHA256, &ffmpeg).as_ref());
        if !found.eq_ignore_ascii_case(expected.trim()) {
            return Err("ffmpeg.exe isn't the one that came with Remote Play. Install Remote Play again".into());
        }
    }
    let target = dir.join(EXE_NAME);
    if target != me {
        fs::copy(&me, &target).map_err(at("copying the service"))?;
    }
    fs::write(dir.join("ffmpeg.exe"), ffmpeg).map_err(at("copying ffmpeg.exe"))?;

    if !data.exists() {
        fs::create_dir(&data).map_err(at("creating the data folder"))?;
    }
    lock_down(&data).map_err(at("protecting the data folder"))?;
    if let Err(e) = bring_over(args, &data) {
        return Err(format!("taking over the paired devices: {e}"));
    }

    let policy = win::sas_policy();
    if policy.unwrap_or(0) & 1 == 0 {
        let before = policy.map(|p| p.to_string()).unwrap_or_default();
        fs::write(data.join(OLD_POLICY), before).map_err(at("saving the old policy"))?;
        win::set_sas_policy(Some(policy.unwrap_or(0) | 1)).map_err(at("allowing Ctrl+Alt+Del"))?;
    }
    register(&target).map_err(at("registering the service"))?;
    Ok(true)
}

/// Copies the key, devices and accounts on the first install, so phones stay paired, and allows
/// the chosen devices.
fn bring_over(args: &Args, data: &Path) -> io::Result<()> {
    let mut access = Access::load(data)?;
    if !data.join("host_key.der").exists() {
        let id = HostIdentity::load_or_create(&args.from)?;
        fs::write(data.join("host_cert.der"), &id.cert_der)?;
        fs::write(data.join("host_key.der"), &id.key_der)?;
        let mut devices = PairedDevices::load(data)?;
        for (id, name) in PairedDevices::load(&args.from)?.list() {
            devices.add_id(id, name)?;
            access.set_device(id, &args.owner, false);
        }
        let mut accounts = Accounts::load(data)?;
        for a in Accounts::load(&args.from)?.all() {
            accounts.import(a.clone())?;
            access.set_account(&a.user, &args.owner);
        }
    }
    for id in &args.allow {
        access.set_full(id, true);
    }
    access.save()
}

/// Only SYSTEM and administrators may look inside.
fn lock_down(dir: &Path) -> io::Result<()> {
    let ok = Command::new(win::system_dir()?.join("icacls.exe"))
        .arg(dir)
        .args(["/inheritance:r", "/grant:r", "*S-1-5-18:(OI)(CI)F", "*S-1-5-32-544:(OI)(CI)F"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .status()?
        .success();
    if ok {
        Ok(())
    } else {
        Err(io::Error::other("icacls failed"))
    }
}

fn uninstall() -> Result<bool, String> {
    if !win::running_as_admin() {
        return Err("this needs administrator rights".into());
    }
    let at = |what: &'static str| move |e: io::Error| format!("{what}: {e}");
    stop_service().map_err(at("stopping the service"))?;
    unregister().map_err(at("removing the service"))?;
    if let Ok(before) = fs::read_to_string(data_dir().map_err(at("Program Files"))?.join(OLD_POLICY)) {
        win::set_sas_policy(before.trim().parse().ok()).map_err(at("restoring the Ctrl+Alt+Del policy"))?;
    }
    let dir = install_dir().map_err(at("Program Files"))?;
    // The programs can stay in use for a moment after the service stopped.
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        match fs::remove_dir_all(&dir) {
            Ok(()) => return Ok(true),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(true),
            Err(e) if Instant::now() > until => return Err(format!("removing {}: {e}", dir.display())),
            Err(_) => thread::sleep(Duration::from_millis(300)),
        }
    }
}

// ---- Service manager ----

struct ScHandle(SC_HANDLE);

impl ScHandle {
    fn new(h: SC_HANDLE) -> io::Result<ScHandle> {
        if h.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(ScHandle(h))
        }
    }
}

impl Drop for ScHandle {
    fn drop(&mut self) {
        // SAFETY: we own the handle.
        unsafe { CloseServiceHandle(self.0) };
    }
}

fn manager(access: u32) -> io::Result<ScHandle> {
    // SAFETY: null means this PC and the default database.
    ScHandle::new(unsafe { OpenSCManagerW(null(), null(), access) })
}

/// None = not registered.
fn open_service(access: u32) -> io::Result<Option<ScHandle>> {
    let m = manager(SC_MANAGER_CONNECT)?;
    // SAFETY: the name outlives the call.
    match ScHandle::new(unsafe { OpenServiceW(m.0, wide(SERVICE_NAME).as_ptr(), access) }) {
        Ok(s) => Ok(Some(s)),
        Err(e) if e.raw_os_error() == Some(ERROR_SERVICE_DOES_NOT_EXIST as i32) => Ok(None),
        Err(e) => Err(e),
    }
}

pub fn is_registered() -> bool {
    matches!(open_service(SERVICE_QUERY_STATUS), Ok(Some(_)))
}

fn stop_service() -> io::Result<()> {
    let Some(s) = open_service(SERVICE_STOP | SERVICE_QUERY_STATUS)? else { return Ok(()) };
    let until = Instant::now() + Duration::from_secs(25);
    // SAFETY: the handle is live and the status is plain data.
    unsafe {
        let mut st: SERVICE_STATUS = std::mem::zeroed();
        ControlService(s.0, SERVICE_CONTROL_STOP, &mut st); // fails if it isn't running, which is fine
        loop {
            if QueryServiceStatus(s.0, &mut st) == 0 {
                return Err(io::Error::last_os_error());
            }
            if st.dwCurrentState == SERVICE_STOPPED {
                return Ok(());
            }
            if Instant::now() > until {
                return Err(io::ErrorKind::TimedOut.into());
            }
            thread::sleep(Duration::from_millis(200));
        }
    }
}

fn unregister() -> io::Result<()> {
    const DELETE: u32 = 0x0001_0000;
    let Some(s) = open_service(DELETE)? else { return Ok(()) };
    // SAFETY: the handle is live.
    if unsafe { DeleteService(s.0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Registers the service to start with Windows, before anyone signs in, and starts it.
fn register(exe: &Path) -> io::Result<()> {
    let m = manager(SC_MANAGER_CONNECT | SC_MANAGER_CREATE_SERVICE)?;
    let line = wide(&format!("\"{}\" --service", exe.display()));
    // SAFETY: every string and struct outlives the call it is passed to.
    unsafe {
        let created = ScHandle::new(CreateServiceW(
            m.0,
            wide(SERVICE_NAME).as_ptr(),
            wide("Remote Play Service").as_ptr(),
            SERVICE_ALL_ACCESS,
            SERVICE_WIN32_OWN_PROCESS,
            SERVICE_AUTO_START,
            SERVICE_ERROR_NORMAL,
            line.as_ptr(),
            null(),
            null_mut(),
            wide("Tcpip\0").as_ptr(),
            null(), // LocalSystem
            null(),
        ));
        let s = match created {
            Ok(s) => s,
            Err(e) if e.raw_os_error() == Some(ERROR_SERVICE_EXISTS as i32) => {
                open_service(SERVICE_ALL_ACCESS)?.ok_or(io::ErrorKind::NotFound)?
            }
            Err(e) => return Err(e),
        };
        let mut text = wide("Lets devices you allowed use this PC's lock screen, sign-in screen and admin prompts through Remote Play.");
        let description = SERVICE_DESCRIPTIONW { lpDescription: text.as_mut_ptr() };
        ChangeServiceConfig2W(s.0, SERVICE_CONFIG_DESCRIPTION, (&description as *const SERVICE_DESCRIPTIONW).cast());
        let mut again = [SC_ACTION { Type: SC_ACTION_RESTART, Delay: 5000 }; 3];
        let failure = SERVICE_FAILURE_ACTIONSW {
            dwResetPeriod: 3600,
            lpRebootMsg: null_mut(),
            lpCommand: null_mut(),
            cActions: again.len() as u32,
            lpsaActions: again.as_mut_ptr(),
        };
        ChangeServiceConfig2W(s.0, SERVICE_CONFIG_FAILURE_ACTIONS, (&failure as *const SERVICE_FAILURE_ACTIONSW).cast());
        if StartServiceW(s.0, 0, null()) == 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}
