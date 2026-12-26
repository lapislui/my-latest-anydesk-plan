//! Named pipes between the service, the PC app and the worker, carrying small framed messages:
//! u32 length, u8 tag (0 JSON, 1 session data), then the bytes. Integers little-endian.
//!
//! Handles are opened for overlapped I/O, so one thread can read while another writes.

use std::io;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::Serialize;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::Pipes::*;
use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject, INFINITE};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

use super::win::{wide, Handle};

/// Where the PC app finds the service.
pub const APP_PIPE: &str = r"\\.\pipe\RemotePlayService";
/// SYSTEM and administrators, and people signed in at this PC (not over the network). Those get
/// `CLIENT_ACCESS` rather than GRGW, which would also let their programs serve this pipe.
pub const APP_SDDL: &str = "D:P(D;;GA;;;NU)(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x12019b;;;IU)";
/// SYSTEM only.
pub const WORKER_SDDL: &str = "D:P(A;;GA;;;SY)";

/// Reading and writing, without FILE_APPEND_DATA: on a pipe that is the right to create instances.
const CLIENT_ACCESS: u32 = (FILE_GENERIC_READ | FILE_GENERIC_WRITE) & !FILE_APPEND_DATA;

/// Bigger than any video frame or file piece; stops a broken peer from filling the memory.
const MAX_FRAME: usize = 16 << 20;
/// Small, so a slow network is felt by the encoder's quality control right away.
const BUFFER: u32 = 64 * 1024;
/// A peer that takes nothing for this long is treated as gone.
const WRITE_TIMEOUT: Duration = Duration::from_secs(20);

const TAG_JSON: u8 = 0;
const TAG_DATA: u8 = 1;

pub enum Frame {
    Json(Vec<u8>),
    Data(Vec<u8>),
}

impl Frame {
    pub fn parse<T: DeserializeOwned>(&self) -> io::Result<T> {
        match self {
            Frame::Json(j) => serde_json::from_slice(j).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e)),
            Frame::Data(_) => Err(io::Error::new(io::ErrorKind::InvalidData, "expected a message")),
        }
    }
}

fn event() -> io::Result<Handle> {
    // SAFETY: plain call; Handle::new checks the result.
    Handle::new(unsafe { CreateEventW(null(), 1, 0, null()) })
}

/// One end of a connected pipe.
pub struct Pipe {
    handle: Handle,
    read_event: Handle,
    /// Also makes each frame go out in one piece.
    write_event: Mutex<Handle>,
    server: bool,
    closed: AtomicBool,
}

impl Pipe {
    fn new(handle: Handle, server: bool) -> io::Result<Pipe> {
        Ok(Pipe { handle, read_event: event()?, write_event: Mutex::new(event()?), server, closed: AtomicBool::new(false) })
    }

    /// Connects to a pipe served by the service. Refuses a pipe that some other program set up
    /// under the same name: only services live in session 0.
    pub fn connect(name: &str) -> io::Result<Pipe> {
        let path = wide(name);
        // SAFETY: `path` is a valid string for the call; the handle is checked.
        let handle = unsafe {
            Handle::new(CreateFileW(
                path.as_ptr(),
                CLIENT_ACCESS,
                0,
                null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                null_mut(),
            ))?
        };
        let mut session = u32::MAX;
        // SAFETY: the handle is a pipe we just opened.
        if unsafe { GetNamedPipeServerSessionId(handle.raw(), &mut session) } == 0 || session != 0 {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "the pipe doesn't belong to the Remote Play service"));
        }
        Pipe::new(handle, false)
    }

    pub fn raw(&self) -> HANDLE {
        self.handle.raw()
    }

    /// Waits for an overlapped operation; `pending` is what starting it returned.
    fn finish(&self, started: i32, ov: &mut OVERLAPPED, timeout: Option<Duration>) -> io::Result<usize> {
        // SAFETY: `ov` belongs to an operation on our handle and outlives it: on a timeout the
        // operation is cancelled and waited for before returning.
        unsafe {
            if started == 0 {
                let e = GetLastError();
                if e != ERROR_IO_PENDING {
                    return Err(gone(e));
                }
            }
            let wait = timeout.map_or(INFINITE, |t| t.as_millis() as u32);
            let mut timed_out = false;
            if WaitForSingleObject(ov.hEvent, wait) != WAIT_OBJECT_0 {
                CancelIoEx(self.raw(), ov);
                timed_out = true;
            }
            let mut n = 0u32;
            if GetOverlappedResult(self.raw(), ov, &mut n, 1) == 0 {
                let e = GetLastError();
                return Err(if timed_out { io::ErrorKind::TimedOut.into() } else { gone(e) });
            }
            Ok(n as usize)
        }
    }

    fn read_exact(&self, buf: &mut [u8], timeout: Option<Duration>) -> io::Result<()> {
        let mut done = 0;
        while done < buf.len() {
            let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
            ov.hEvent = self.read_event.raw();
            let rest = &mut buf[done..];
            // SAFETY: `rest` and `ov` stay alive until `finish` returns.
            let started = unsafe { ReadFile(self.raw(), rest.as_mut_ptr(), rest.len() as u32, null_mut(), &mut ov) };
            // Looked at after starting: either this sees `close`, or its CancelIoEx sees the read.
            if self.closed.load(Ordering::SeqCst) {
                // SAFETY: `ov` belongs to the read just started; `finish` waits for it.
                unsafe { CancelIoEx(self.raw(), &ov) };
            }
            match self.finish(started, &mut ov, timeout)? {
                0 => return Err(io::ErrorKind::UnexpectedEof.into()),
                n => done += n,
            }
        }
        Ok(())
    }

    /// Reads the next frame. Only one thread may read.
    pub fn read(&self, timeout: Option<Duration>) -> io::Result<Frame> {
        let mut head = [0u8; 5];
        self.read_exact(&mut head, timeout)?;
        let len = u32::from_le_bytes([head[0], head[1], head[2], head[3]]) as usize;
        if len > MAX_FRAME {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "message too long"));
        }
        let mut body = vec![0u8; len];
        self.read_exact(&mut body, timeout.or(Some(WRITE_TIMEOUT)))?;
        match head[4] {
            TAG_JSON => Ok(Frame::Json(body)),
            TAG_DATA => Ok(Frame::Data(body)),
            t => Err(io::Error::new(io::ErrorKind::InvalidData, format!("unknown tag {t}"))),
        }
    }

    fn write(&self, tag: u8, parts: &[&[u8]]) -> io::Result<()> {
        let len: usize = parts.iter().map(|p| p.len()).sum();
        if len > MAX_FRAME {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "message too long"));
        }
        let mut frame = Vec::with_capacity(5 + len);
        frame.extend_from_slice(&(len as u32).to_le_bytes());
        frame.push(tag);
        for p in parts {
            frame.extend_from_slice(p);
        }
        let event = self.write_event.lock().unwrap();
        let mut done = 0;
        while done < frame.len() {
            let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
            ov.hEvent = event.raw();
            let rest = &frame[done..];
            // SAFETY: `rest` and `ov` stay alive until `finish` returns.
            let started = unsafe { WriteFile(self.raw(), rest.as_ptr(), rest.len() as u32, null_mut(), &mut ov) };
            done += self.finish(started, &mut ov, Some(WRITE_TIMEOUT))?;
        }
        Ok(())
    }

    pub fn send<T: Serialize>(&self, message: &T) -> io::Result<()> {
        self.write(TAG_JSON, &[&serde_json::to_vec(message).map_err(io::Error::other)?])
    }

    /// Session data, marked with the session it belongs to.
    pub fn send_data(&self, session: u32, data: &[u8]) -> io::Result<()> {
        self.write(TAG_DATA, &[&session.to_le_bytes(), data])
    }

    /// Waits until the other side has read everything sent (before closing).
    pub fn flush(&self) {
        // SAFETY: plain call on our handle.
        unsafe { FlushFileBuffers(self.raw()) };
    }

    /// Ends the connection; a blocked `read` on either side returns.
    pub fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        // SAFETY: plain calls on our handle.
        unsafe {
            if self.server {
                DisconnectNamedPipe(self.raw());
            }
            CancelIoEx(self.raw(), null());
        }
    }
}

/// Splits session data into the session number and the data.
pub fn split_data(mut data: Vec<u8>) -> Option<(u32, Vec<u8>)> {
    let session = u32::from_le_bytes(data.get(..4)?.try_into().ok()?);
    data.drain(..4);
    Some((session, data))
}

fn gone(code: u32) -> io::Error {
    match code {
        ERROR_BROKEN_PIPE | ERROR_PIPE_NOT_CONNECTED | ERROR_NO_DATA | ERROR_OPERATION_ABORTED | ERROR_HANDLE_EOF => {
            io::ErrorKind::UnexpectedEof.into()
        }
        c => io::Error::from_raw_os_error(c as i32),
    }
}

/// Serves one pipe name.
pub struct Listener {
    name: String,
    sddl: &'static str,
    max: u32,
    next: Option<Handle>,
}

impl Listener {
    /// Fails if any program already serves this name.
    pub fn new(name: &str, sddl: &'static str, max: u32) -> io::Result<Listener> {
        let mut l = Listener { name: name.into(), sddl, max, next: None };
        l.next = Some(l.instance(true)?);
        Ok(l)
    }

    fn instance(&self, first: bool) -> io::Result<Handle> {
        let name = wide(&self.name);
        let sddl = wide(self.sddl);
        // SAFETY: strings and the descriptor live through the calls; the descriptor is freed once.
        unsafe {
            let mut sd = null_mut();
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.as_ptr(), SDDL_REVISION_1, &mut sd, null_mut()) == 0 {
                return Err(io::Error::last_os_error());
            }
            let sa = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd, bInheritHandle: 0 };
            let first = if first { FILE_FLAG_FIRST_PIPE_INSTANCE } else { 0 };
            let h = CreateNamedPipeW(
                name.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | first,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                self.max,
                BUFFER,
                BUFFER,
                0,
                &sa,
            );
            let result = Handle::new(h);
            LocalFree(sd);
            result
        }
    }

    /// Waits up to `timeout` for a program to connect. Ok(None) = nobody yet.
    pub fn accept(&mut self, timeout: Duration) -> io::Result<Option<Pipe>> {
        let handle = match self.next.take() {
            Some(h) => h,
            None => self.instance(false)?,
        };
        let ready = event()?;
        // SAFETY: `ov` outlives the operation, which is cancelled and waited for on a timeout.
        unsafe {
            let mut ov: OVERLAPPED = std::mem::zeroed();
            ov.hEvent = ready.raw();
            if ConnectNamedPipe(handle.raw(), &mut ov) == 0 {
                match GetLastError() {
                    ERROR_PIPE_CONNECTED => return Pipe::new(handle, true).map(Some),
                    ERROR_IO_PENDING => {}
                    _ => return Ok(None), // came and went; a fresh instance is made next time
                }
                let connected = WaitForSingleObject(ov.hEvent, timeout.as_millis() as u32) == WAIT_OBJECT_0;
                if !connected {
                    CancelIoEx(handle.raw(), &ov);
                }
                let mut n = 0;
                if GetOverlappedResult(handle.raw(), &ov, &mut n, 1) == 0 {
                    self.next = Some(handle);
                    return Ok(None);
                }
            }
        }
        Pipe::new(handle, true).map(Some)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn users_get_exactly_the_access_the_app_asks_for() {
        assert!(APP_SDDL.contains(&format!("(A;;{CLIENT_ACCESS:#x};;;IU)")));
        assert_eq!(CLIENT_ACCESS & FILE_APPEND_DATA, 0);
    }
}
