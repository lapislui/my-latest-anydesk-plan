//! The Windows calls the service and its setup need, wrapped so the rest stays readable.

use std::io;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows_sys::Win32::Security::*;
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};
use windows_sys::Win32::System::Pipes::ImpersonateNamedPipeClient;
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::System::RemoteDesktop::WTSGetActiveConsoleSessionId;
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::Shell::{FOLDERID_ProgramFiles, SHGetKnownFolderPath};

use super::pipe::Pipe;

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// A Windows handle that closes itself.
pub struct Handle(HANDLE);

// SAFETY: kernel handles may be used from any thread.
unsafe impl Send for Handle {}
unsafe impl Sync for Handle {}

impl Handle {
    /// Takes ownership of the handle a Windows call just returned.
    pub fn new(h: HANDLE) -> io::Result<Handle> {
        if h.is_null() || h == INVALID_HANDLE_VALUE {
            Err(io::Error::last_os_error())
        } else {
            Ok(Handle(h))
        }
    }
    pub fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: we own the handle and close it once.
        unsafe { CloseHandle(self.0) };
    }
}

fn check(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// The program on the other end of a pipe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    /// The user's SID.
    pub user: String,
    /// The Windows session it runs in.
    pub session: u32,
    /// Runs with administrator rights (after a UAC prompt), not just as someone who could get them.
    pub admin: bool,
}

/// Who is connected. Call it after something was read from the pipe.
pub fn caller(pipe: &Pipe) -> io::Result<Caller> {
    // SAFETY: the impersonation ends before returning on every path; a thread that can't end it
    // must not go on, so that aborts.
    unsafe {
        check(ImpersonateNamedPipeClient(pipe.raw()))?;
        let mut token = null_mut();
        let opened = check(OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut token)).and_then(|()| Handle::new(token));
        if RevertToSelf() == 0 {
            std::process::abort();
        }
        let token = opened?;
        Ok(Caller { user: token_user(&token)?, session: token_session(&token)?, admin: is_admin(token.raw())? })
    }
}

unsafe fn token_user(token: &Handle) -> io::Result<String> {
    let mut buf = [0u64; 32]; // u64 for alignment; a SID is at most 68 bytes
    let mut n = 0;
    check(GetTokenInformation(token.raw(), TokenUser, buf.as_mut_ptr().cast(), size_of_val(&buf) as u32, &mut n))?;
    let user = &*(buf.as_ptr().cast::<TOKEN_USER>());
    let mut text = null_mut();
    check(ConvertSidToStringSidW(user.User.Sid, &mut text))?;
    let sid = from_wide(text);
    LocalFree(text.cast());
    Ok(sid)
}

unsafe fn token_session(token: &Handle) -> io::Result<u32> {
    let (mut session, mut n) = (0u32, 0u32);
    check(GetTokenInformation(token.raw(), TokenSessionId, (&mut session as *mut u32).cast(), 4, &mut n))?;
    Ok(session)
}

/// Whether the token (null = this process) has administrator rights switched on. The everyday
/// token of an administrator doesn't.
unsafe fn is_admin(token: HANDLE) -> io::Result<bool> {
    let mut sid = [0u64; 9]; // SECURITY_MAX_SID_SIZE is 68 bytes
    let mut len = size_of_val(&sid) as u32;
    check(CreateWellKnownSid(WinBuiltinAdministratorsSid, null_mut(), sid.as_mut_ptr().cast(), &mut len))?;
    let mut member = 0;
    check(CheckTokenMembership(token, sid.as_mut_ptr().cast(), &mut member))?;
    Ok(member != 0)
}

pub fn running_as_admin() -> bool {
    // SAFETY: null means the current process' own token.
    unsafe { is_admin(null_mut()).unwrap_or(false) }
}

/// The SID of the user this process runs as.
pub fn current_user() -> io::Result<String> {
    // SAFETY: the token handle is checked and owned.
    unsafe {
        let mut token = null_mut();
        check(OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token))?;
        token_user(&Handle::new(token)?)
    }
}

unsafe fn from_wide(p: *const u16) -> String {
    let len = (0..).take_while(|i| *p.add(*i) != 0).count();
    String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
}

/// The session shown on the PC's own screen. None while Windows switches between two.
pub fn console_session() -> Option<u32> {
    // SAFETY: plain call.
    match unsafe { WTSGetActiveConsoleSessionId() } {
        u32::MAX => None,
        s => Some(s),
    }
}

/// Starts this program again as SYSTEM in `session`, on `desktop` (e.g. "winsta0\Winlogon").
/// The programs it starts (ffmpeg) land on the same desktop.
pub fn launch_in_session(session: u32, desktop: &str, args: &str) -> io::Result<Handle> {
    let exe = std::env::current_exe()?.display().to_string();
    let exe_w = wide(&exe);
    let mut line = wide(&format!("\"{exe}\" {args}"));
    let mut desktop = wide(desktop);
    // SAFETY: every pointer refers to a local that outlives the calls; handles are owned.
    unsafe {
        let mut own = null_mut();
        check(OpenProcessToken(GetCurrentProcess(), TOKEN_DUPLICATE, &mut own))?;
        let own = Handle::new(own)?;
        let mut token = null_mut();
        check(DuplicateTokenEx(own.raw(), TOKEN_ALL_ACCESS, null(), SecurityImpersonation, TokenPrimary, &mut token))?;
        let token = Handle::new(token)?;
        check(SetTokenInformation(token.raw(), TokenSessionId, (&session as *const u32).cast(), 4))?;
        let mut si: STARTUPINFOW = std::mem::zeroed();
        si.cb = size_of::<STARTUPINFOW>() as u32;
        si.lpDesktop = desktop.as_mut_ptr();
        let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
        check(CreateProcessAsUserW(
            token.raw(),
            exe_w.as_ptr(),
            line.as_mut_ptr(),
            null(),
            null(),
            0,
            CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT,
            null(),
            null(),
            &si,
            &mut pi,
        ))?;
        CloseHandle(pi.hThread);
        Handle::new(pi.hProcess)
    }
}

pub fn is_running(process: &Handle) -> bool {
    // SAFETY: plain call on a live handle.
    unsafe { WaitForSingleObject(process.raw(), 0) == WAIT_TIMEOUT }
}

/// Gives a process a moment to end by itself, then ends it.
pub fn end_process(process: &Handle, patience_ms: u32) {
    // SAFETY: plain calls on a live handle.
    unsafe {
        if WaitForSingleObject(process.raw(), patience_ms) == WAIT_TIMEOUT {
            TerminateProcess(process.raw(), 1);
        }
    }
}

/// Presses Ctrl+Alt+Del. Windows ignores the ordinary key presses; this needs a service and the
/// policy that `setup` sets.
pub fn send_sas() -> io::Result<()> {
    // SAFETY: SendSAS has this signature (sas.h); the library is loaded from System32 only.
    unsafe {
        let dll = LoadLibraryExW(wide("sas.dll").as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
        if dll.is_null() {
            return Err(io::Error::last_os_error());
        }
        let Some(f) = GetProcAddress(dll, c"SendSAS".as_ptr().cast()) else {
            return Err(io::Error::last_os_error());
        };
        let send: unsafe extern "system" fn(i32) = std::mem::transmute(f);
        send(0);
    }
    Ok(())
}

/// C:\Program Files, asked from Windows rather than from the environment, which users can change.
pub fn program_files() -> io::Result<PathBuf> {
    // SAFETY: the returned string is read, then freed once.
    unsafe {
        let mut p = null_mut();
        let hr = SHGetKnownFolderPath(&FOLDERID_ProgramFiles, 0, null_mut(), &mut p);
        let result = if hr == 0 { Ok(PathBuf::from(from_wide(p))) } else { Err(io::Error::from_raw_os_error(hr)) };
        CoTaskMemFree(p.cast());
        result
    }
}

/// C:\Windows\System32, likewise.
pub fn system_dir() -> io::Result<PathBuf> {
    let mut buf = [0u16; 260];
    // SAFETY: the buffer and its length match.
    let n = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if n == 0 || n > buf.len() {
        return Err(io::Error::last_os_error());
    }
    Ok(Path::new(&String::from_utf16_lossy(&buf[..n])).to_path_buf())
}

const POLICY_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System";
const POLICY_VALUE: &str = "SoftwareSASGeneration";

/// The policy that lets services press Ctrl+Alt+Del: 0 or missing nobody, 1 services,
/// 2 accessibility programs, 3 both.
pub fn sas_policy() -> Option<u32> {
    let (mut value, mut len) = (0u32, 4u32);
    // SAFETY: buffer and length match; strings live through the call.
    let r = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            wide(POLICY_KEY).as_ptr(),
            wide(POLICY_VALUE).as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            (&mut value as *mut u32).cast(),
            &mut len,
        )
    };
    (r == ERROR_SUCCESS).then_some(value)
}

pub fn set_sas_policy(value: Option<u32>) -> io::Result<()> {
    let (key, name) = (wide(POLICY_KEY), wide(POLICY_VALUE));
    // SAFETY: as above.
    let r = unsafe {
        match &value {
            Some(v) => RegSetKeyValueW(HKEY_LOCAL_MACHINE, key.as_ptr(), name.as_ptr(), REG_DWORD, (v as *const u32).cast(), 4),
            None => RegDeleteKeyValueW(HKEY_LOCAL_MACHINE, key.as_ptr(), name.as_ptr()),
        }
    };
    match r {
        ERROR_SUCCESS => Ok(()),
        ERROR_FILE_NOT_FOUND if value.is_none() => Ok(()),
        e => Err(io::Error::from_raw_os_error(e as i32)),
    }
}
