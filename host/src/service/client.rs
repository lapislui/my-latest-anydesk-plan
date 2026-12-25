//! The PC app's side of the service: takes over phone sessions for the normal desktop, passes
//! events and commands, and asks about devices and accounts.

use std::io;
use std::path::Path;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE};
use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

use super::pipe::{split_data, Frame, Pipe, APP_PIPE};
use super::win::{wide, Handle};
use super::{Reply, Request, ServiceConfig, ToApp, ToService, IPC_VERSION};
use crate::config::{CapturePath, Config};
use crate::engine::{serve, Command, Event, SessionEnd, SessionHost, Sink};
use crate::gamepad::{self, PadStatus};
use crate::tls::Channel;

/// How long to wait for a service that is still starting.
const CONNECT_PATIENCE: Duration = Duration::from_secs(20);

pub fn ask(request: Request) -> Result<Reply, String> {
    let failed = |e: io::Error| format!("the Remote Play service didn't answer: {e}");
    let pipe = Pipe::connect(APP_PIPE).map_err(failed)?;
    pipe.send(&ToService::Ask(request)).map_err(failed)?;
    match pipe.read(Some(Duration::from_secs(10))).and_then(|f| f.parse()).map_err(failed)? {
        Reply::Error(e) => Err(e),
        r => Ok(r),
    }
}

/// Runs `exe` with administrator rights after Windows asked the user. Returns its exit code, or
/// None if they said no.
pub fn run_elevated(exe: &Path, args: &str) -> Result<Option<u32>, String> {
    let (verb, file, args) = (wide("runas"), wide(&exe.display().to_string()), wide(args));
    // SAFETY: the strings outlive the call; the process handle is owned afterwards.
    unsafe {
        let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
        info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_NOCLOSEPROCESS;
        info.lpVerb = verb.as_ptr();
        info.lpFile = file.as_ptr();
        info.lpParameters = args.as_ptr();
        info.nShow = SW_HIDE;
        if ShellExecuteExW(&mut info) == 0 {
            let e = io::Error::last_os_error();
            return if e.raw_os_error() == Some(1223) { Ok(None) } else { Err(e.to_string()) }; // ERROR_CANCELLED
        }
        let process = Handle::new(info.hProcess).map_err(|e| e.to_string())?;
        WaitForSingleObject(process.raw(), INFINITE);
        let mut code = 1;
        GetExitCodeProcess(process.raw(), &mut code);
        Ok(Some(code))
    }
}

/// The app's engine while the service is on. Returns when told to stop.
pub fn run(cfg: &Config, sink: &Sink, cmds: &Receiver<Command>) -> Result<(), String> {
    let known_path = Arc::new(Mutex::new(None));
    loop {
        let Some(pipe) = connect(cmds)? else { return Ok(()) };
        let pipe = Arc::new(pipe);
        let lost = |e: io::Error| format!("the Remote Play service closed the connection: {e}");
        pipe.send(&ToService::Hello { version: IPC_VERSION, config: ServiceConfig::from_config(cfg) }).map_err(lost)?;
        let pad = if cfg.no_gamepad { PadStatus::Off } else { gamepad::probe() };
        sink(Event::Gamepad { status: pad.name().into() });

        let mut link = Linked { cfg, sink, pipe: Arc::clone(&pipe), known_path: Arc::clone(&known_path), session: None, phone: None };
        let (tx, frames) = channel();
        let reader = Arc::clone(&pipe);
        let reading = thread::spawn(move || {
            while let Ok(f) = reader.read(None) {
                if tx.send(f).is_err() {
                    break;
                }
            }
        });
        let end = link.pump(&frames, cmds);
        link.end_session();
        pipe.close();
        let _ = reading.join();
        match end? {
            true => return Ok(()),
            false => {
                // The service restarted (an update, or Windows is shutting down).
                if let Some(name) = link.phone.take() {
                    sink(Event::Disconnected { name, error: None });
                }
                sink(Event::Log("lost the connection to the Remote Play service; connecting again".into()));
            }
        }
    }
}

/// None = told to stop meanwhile.
fn connect(cmds: &Receiver<Command>) -> Result<Option<Pipe>, String> {
    let until = Instant::now() + CONNECT_PATIENCE;
    loop {
        let error = match Pipe::connect(APP_PIPE) {
            Ok(p) => return Ok(Some(p)),
            Err(e) => e,
        };
        if Instant::now() > until {
            return Err(format!(
                "The Remote Play service isn't running ({error}). Restart the PC, or turn lock screen control off and on again under Who can connect"
            ));
        }
        match cmds.recv_timeout(Duration::from_millis(300)) {
            Ok(Command::Stop) | Err(RecvTimeoutError::Disconnected) => return Ok(None),
            _ => {}
        }
    }
}

struct Session {
    number: u32,
    from_phone: Sender<Vec<u8>>,
    cmds: Sender<Command>,
    thread: JoinHandle<()>,
}

struct Linked<'a> {
    cfg: &'a Config,
    sink: &'a Sink,
    pipe: Arc<Pipe>,
    known_path: Arc<Mutex<Option<CapturePath>>>,
    session: Option<Session>,
    /// Name of the connected phone.
    phone: Option<String>,
}

impl Linked<'_> {
    /// Ok(true) = told to stop, Ok(false) = the service went away.
    fn pump(&mut self, frames: &Receiver<Frame>, cmds: &Receiver<Command>) -> Result<bool, String> {
        loop {
            match frames.recv_timeout(Duration::from_millis(10)) {
                Ok(Frame::Data(d)) => {
                    if let (Some((number, data)), Some(s)) = (split_data(d), &self.session) {
                        if s.number == number {
                            let _ = s.from_phone.send(data);
                        }
                    }
                }
                Ok(f) => match f.parse::<ToApp>().map_err(|e| format!("unexpected message from the service: {e}"))? {
                    ToApp::WrongVersion => {
                        return Err("Lock screen control needs an update: open Who can connect and press Update".into())
                    }
                    ToApp::Event(Event::Stopped { error: Some(e) }) => return Err(e),
                    ToApp::Event(Event::Stopped { error: None }) => {}
                    ToApp::Event(e) => {
                        match &e {
                            Event::Connected { name, .. } => self.phone = Some(name.clone()),
                            Event::Disconnected { .. } => self.phone = None,
                            _ => {}
                        }
                        (self.sink)(e);
                    }
                    ToApp::SessionStart { session, remote, full } => {
                        self.end_session();
                        self.start_session(session, remote, full);
                    }
                    ToApp::SessionStop { session } => {
                        if self.session.as_ref().is_some_and(|s| s.number == session) {
                            self.end_session();
                        }
                    }
                },
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Ok(false),
            }
            match cmds.try_recv() {
                Ok(Command::Stop) | Err(TryRecvError::Disconnected) => return Ok(true),
                Ok(Command::SendFile(p)) => match &self.session {
                    Some(s) => {
                        let _ = s.cmds.send(Command::SendFile(p));
                    }
                    None => (self.sink)(Event::Log(format!("can't send {}: no phone is connected", p.display()))),
                },
                Ok(c) => {
                    let _ = self.pipe.send(&ToService::Command(c));
                }
                Err(TryRecvError::Empty) => {}
            }
        }
    }

    fn start_session(&mut self, number: u32, remote: bool, full: bool) {
        let (from_phone, rx) = channel();
        let (cmds, cmds_rx) = channel();
        let pipe = Arc::clone(&self.pipe);
        let cfg = self.cfg.clone();
        let pad = if cfg.no_gamepad { PadStatus::Off } else { gamepad::probe() };
        let mut host = AppHost { sink: Arc::clone(self.sink), known_path: *self.known_path.lock().unwrap(), pad, full };
        let known_path = Arc::clone(&self.known_path);
        let thread = thread::spawn(move || {
            let mut ch = PipeChannel { pipe: Arc::clone(&pipe), number, rx };
            let end = serve(&mut ch, &cfg, &mut host, &cmds_rx, remote);
            *known_path.lock().unwrap() = host.known_path;
            // PhoneLeft and Stop are how the service itself ends it.
            if let Err(e) = end {
                let _ = pipe.send(&ToService::SessionEnded { session: number, error: Some(e) });
            } else if end == Ok(SessionEnd::Disconnect) {
                let _ = pipe.send(&ToService::SessionEnded { session: number, error: None });
            }
        });
        self.session = Some(Session { number, from_phone, cmds, thread });
    }

    /// Ends the running session, if any, and waits until it let go of the screen and keys.
    fn end_session(&mut self) {
        if let Some(Session { from_phone, cmds, thread, .. }) = self.session.take() {
            drop(from_phone);
            drop(cmds);
            let _ = thread.join();
        }
    }
}

struct AppHost {
    sink: Sink,
    known_path: Option<CapturePath>,
    pad: PadStatus,
    full: bool,
}

impl SessionHost for AppHost {
    fn sink(&self) -> Sink {
        Arc::clone(&self.sink)
    }
    fn known_path(&mut self) -> &mut Option<CapturePath> {
        &mut self.known_path
    }
    fn pad(&self) -> PadStatus {
        self.pad
    }
    fn command(&mut self, cmd: Command) -> Option<Command> {
        Some(cmd)
    }
    fn tick(&mut self) {}
    fn secure_covered(&self) -> bool {
        self.full
    }
}

/// The phone, reached through the service.
struct PipeChannel {
    pipe: Arc<Pipe>,
    number: u32,
    rx: Receiver<Vec<u8>>,
}

impl Channel for PipeChannel {
    fn send(&mut self, message: &[u8]) -> io::Result<()> {
        self.pipe.send_data(self.number, message)
    }

    fn poll_read(&mut self, out: &mut Vec<u8>) -> io::Result<bool> {
        loop {
            match self.rx.try_recv() {
                Ok(d) => out.extend_from_slice(&d),
                Err(TryRecvError::Empty) => return Ok(true),
                Err(TryRecvError::Disconnected) => return Ok(false),
            }
        }
    }

    fn close(&mut self) {}
}
