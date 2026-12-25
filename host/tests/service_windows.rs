//! Installs the real service and streams from it, so it only runs on GitHub's throw-away
//! machines (elevated, RPH_SERVICE_TEST=1). Progress goes out as workflow notices.
#![cfg(windows)]
#![allow(deprecated)] // ring as the TLS provider, as in the host

use std::io::{Read, Write};
use std::net::TcpStream;
use std::process::Command;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use rph_host::config::CapturePath;
use rph_host::identity::{self, HostIdentity, PairedDevices};
use rph_host::service::pipe::{Pipe, APP_PIPE};
use rph_host::service::{client, setup, store, win, Reply, Request, ServiceConfig, ToService, EXE_NAME, IPC_VERSION};
use rph_host::{protocol, Config, Engine, Event};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, ClientConnection, DigitallySignedStruct, SignatureScheme, StreamOwned};

fn note(s: &str) {
    println!("::notice title=service test::{s}");
}

/// Accepts exactly the certificate the phone pinned.
#[derive(Debug)]
struct Pinned(Vec<u8>);

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(&self, cert: &CertificateDer, _: &[CertificateDer], _: &ServerName, _: &[u8], _: UnixTime) -> Result<ServerCertVerified, rustls::Error> {
        if cert.as_ref() == self.0 {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General("wrong PC".into()))
        }
    }
    fn verify_tls12_signature(&self, _: &[u8], _: &CertificateDer, _: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General("TLS 1.3 only".into()))
    }
    fn verify_tls13_signature(&self, m: &[u8], c: &CertificateDer, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(m, c, d, &rustls::crypto::ring::default_provider().signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        rustls::crypto::ring::default_provider().signature_verification_algorithms.supported_schemes()
    }
}

struct Phone(StreamOwned<ClientConnection, TcpStream>);

impl Phone {
    /// Connects with a saved token. Returns the PC's answer too.
    fn connect(cert: &[u8], token: &[u8]) -> Result<(Phone, u8), String> {
        let e = |e: std::io::Error| e.to_string();
        let sock = TcpStream::connect("127.0.0.1:47900").map_err(e)?;
        sock.set_read_timeout(Some(Duration::from_secs(40))).map_err(e)?;
        let cfg = ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Pinned(cert.to_vec())))
            .with_no_client_auth();
        let conn = ClientConnection::new(Arc::new(cfg), "remote-play-host".try_into().unwrap()).unwrap();
        let mut s = StreamOwned::new(conn, sock);
        let mut hello = b"RPH3\x01".to_vec();
        hello.extend_from_slice(token);
        s.write_all(&hello).map_err(e)?;
        let mut reply = [0u8; 5];
        s.read_exact(&mut reply).map_err(e)?;
        Ok((Phone(s), reply[4]))
    }

    fn send(&mut self, kind: u8, payload: &[u8]) {
        self.0.write_all(&protocol::encode_in(kind, payload)).unwrap();
    }

    fn next(&mut self) -> (u8, Vec<u8>) {
        let mut head = [0u8; 13];
        self.0.read_exact(&mut head).expect("the session must go on");
        let mut body = vec![0u8; u32::from_be_bytes(head[..4].try_into().unwrap()) as usize];
        self.0.read_exact(&mut body).unwrap();
        (head[4], body)
    }

    /// Waits for a freshly started picture: stream info, then a keyframe.
    fn new_picture(&mut self, what: &str) -> Vec<u8> {
        let start = Instant::now();
        let mut info = false;
        loop {
            assert!(start.elapsed() < Duration::from_secs(30), "no picture: {what}");
            match self.next() {
                (protocol::TYPE_STREAM_INFO, _) => info = true,
                (protocol::TYPE_KEYFRAME, frame) if info => {
                    note(&format!("{what}: picture after {} ms, keyframe {} bytes", start.elapsed().as_millis(), frame.len()));
                    return frame;
                }
                _ => {}
            }
        }
    }
}

/// The newest whole picture after `wait`: keyframes come every two seconds.
fn later(phone: &mut Phone, wait: Duration) -> Vec<u8> {
    let start = Instant::now();
    loop {
        if let (protocol::TYPE_KEYFRAME, frame) = phone.next() {
            if start.elapsed() > wait {
                return frame;
            }
        }
    }
}

fn service(args: &[&str]) -> i32 {
    Command::new(std::env::current_dir().unwrap().join("remote-play-service.exe")).args(args).status().unwrap().code().unwrap()
}

/// Puts a small copy of the picture in the job's log, as base64, to look at. Returns the
/// darkest and brightest value in it.
fn show(name: &str, keyframe: &[u8]) -> (u8, u8) {
    let (h264, jpg, gray) = (format!("{name}.h264"), format!("{name}.jpg"), format!("{name}.gray"));
    std::fs::write(&h264, keyframe).unwrap();
    let ok = Command::new(std::env::current_dir().unwrap().join("ffmpeg.exe"))
        .args(["-y", "-loglevel", "error", "-i", &h264, "-frames:v", "1", "-vf", "scale=640:-2", "-q:v", "8", &jpg])
        .args(["-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "gray", &gray])
        .status()
        .unwrap();
    assert!(ok.success(), "the picture must decode");
    let _ = Command::new("certutil.exe").args(["-f", "-encode", &jpg, &format!("{name}.b64")]).output().unwrap();
    println!("PICTURE {name}\n{}", std::fs::read_to_string(format!("{name}.b64")).unwrap());
    let pixels = std::fs::read(gray).unwrap();
    let range = (*pixels.iter().min().unwrap(), *pixels.iter().max().unwrap());
    note(&format!("{name}: brightness {} to {}, keyframe {} bytes", range.0, range.1, keyframe.len()));
    range
}

fn service_log() -> String {
    std::fs::read_to_string(setup::data_dir().unwrap().join("service.log")).unwrap_or_default()
}

#[test]
fn lock_screen_from_a_phone() {
    if std::env::var_os("RPH_SERVICE_TEST").is_none() {
        return;
    }
    let result = std::panic::catch_unwind(run);
    let log = service_log();
    // One annotation: GitHub shows only the first ten.
    let tail: Vec<&str> = log.lines().rev().take(60).collect();
    println!("::notice title=service.log::{}", tail.into_iter().rev().collect::<Vec<_>>().join("%0A"));
    let me = win::current_user().unwrap();
    // With the installed copy, as the app does it.
    let installed = setup::data_dir().unwrap().with_file_name(EXE_NAME);
    let removed = Command::new(&installed).args(["--uninstall", "--quiet", "--owner", &me]).status().map(|s| s.code());
    if let Err(e) = result {
        let why = e.downcast_ref::<String>().cloned().or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()));
        note(&format!("FAILED: {}", why.unwrap_or_default().replace('\n', "%0A")));
        std::panic::resume_unwind(e);
    }
    assert_eq!(removed.unwrap(), Some(0));
    assert!(!installed.exists());
    assert!(!setup::is_registered());
    assert!(!setup::data_dir().unwrap().exists());
    let back = setup::data_dir().unwrap().with_file_name("handover");
    let devices = PairedDevices::load(&back).unwrap();
    assert_eq!(devices.names(), ["Allowed"], "the app gets the paired phones back, without the removed one");
    assert!(back.join("host_key.der").exists() && back.join("accounts.json").exists());
}

fn run() {
    // The app's folder, with two paired phones.
    let dir = std::env::temp_dir().join("rph-service-test");
    let _ = std::fs::remove_dir_all(&dir);
    std::env::set_var("RPH_DATA_DIR", &dir);
    let cert = HostIdentity::load_or_create(&dir).unwrap().cert_der;
    let (allowed, other) = ([7u8; 32], [8u8; 32]);
    let mut d = PairedDevices::load(&dir).unwrap();
    d.add(&allowed, "Allowed").unwrap();
    d.add(&other, "Other").unwrap();
    let me = win::current_user().unwrap();
    let policy = win::sas_policy();
    let id = identity::token_id(&allowed);
    let install = ["--install", "--quiet", "--owner", &me, "--from", dir.to_str().unwrap()];
    // Nobody may be allowed without the user seeing the window that names them.
    assert_eq!(service(&[&install[..], &["--allow", &id]].concat()), setup::EXIT_FAILED);
    assert!(!setup::is_registered());
    assert_eq!(service(&install), 0);
    // The service waits for the app's settings before it lets anyone in.
    assert!(Phone::connect(&cert, &allowed).is_err());
    let start = Instant::now();
    let app = loop {
        match Pipe::connect(APP_PIPE) {
            Ok(p) => break p,
            Err(e) => assert!(start.elapsed() < Duration::from_secs(20), "the service's pipe: {e}"),
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    app.send(&ToService::Hello { version: IPC_VERSION, config: ServiceConfig::default() }).unwrap();
    std::thread::sleep(Duration::from_secs(2));
    drop(app);
    let start = Instant::now();
    let allow = || client::ask(Request::SetFull { id: id.clone(), on: true });
    while let Err(e) = allow() {
        assert!(start.elapsed() < Duration::from_secs(20), "allowing the phone: {e}");
        std::thread::sleep(Duration::from_millis(500));
    }
    assert_eq!(win::sas_policy().unwrap() & 1, 1);

    let mut own = 0u32;
    // SAFETY: plain call with a valid out pointer.
    unsafe { windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId(std::process::id(), &mut own) };
    note(&format!("installed; policy was {policy:?}; test in session {own}, screen shows {:?}", win::console_session()));

    // The service may still be waiting for the network.
    let start = Instant::now();
    let mut phone = loop {
        match Phone::connect(&cert, &allowed) {
            Ok((p, 0)) => break p,
            r => assert!(start.elapsed() < Duration::from_secs(60), "allowed phone: {:?}", r.map(|r| r.1)),
        }
        std::thread::sleep(Duration::from_millis(500));
    };
    let list = store::devices().unwrap();
    assert_eq!(list.iter().map(|d| (d.name.as_str(), d.full)).collect::<Vec<_>>(), [("Allowed", true), ("Other", false)]);
    let picture = phone.new_picture("app closed, first picture");
    show("desktop", &picture);

    // Lock the PC the way a user would.
    Command::new("rundll32.exe").args(["user32.dll,LockWorkStation"]).status().unwrap();
    phone.new_picture("after locking");
    // The first picture can come before Windows has drawn anything.
    let picture = later(&mut phone, Duration::from_secs(4));
    let locked = show("locked", &picture);
    assert!(service_log().contains("desktop 'Winlogon'"), "Windows must have switched to the protected desktop");
    phone.send(6, &[0, 0x20, 1]);
    phone.send(6, &[0, 0x20, 0]);
    let picture = later(&mut phone, Duration::from_secs(4));
    show("locked-after-key", &picture);

    // This Windows wants Ctrl+Alt+Del before it shows the sign-in box, which only the service's
    // real one can do. Then typing must reach the password field.
    for (key, down) in [(0x11, 1), (0x12, 1), (0x2E, 1), (0x2E, 0), (0x12, 0), (0x11, 0)] {
        phone.send(6, &[0, key, down]);
    }
    let before = picture;
    let picture = later(&mut phone, Duration::from_secs(5));
    show("sign-in", &picture);
    phone.send(7, b"abc123");
    let picture = later(&mut phone, Duration::from_secs(4));
    show("typed", &picture);
    assert!(!service_log().contains("Ctrl+Alt+Del:"), "Windows refused Ctrl+Alt+Del");
    note(&format!("Ctrl+Alt+Del: keyframe {} -> {} bytes", before.len(), picture.len()));
    assert!(locked.1 - locked.0 > 40, "the lock screen must not be one flat colour: {locked:?}");
    phone.send(1, &[1; 8]);
    while phone.next().0 != protocol::TYPE_PONG {}
    drop(phone);
    std::thread::sleep(Duration::from_secs(1));

    let refused = Phone::connect(&cert, &other).unwrap().1;
    assert_eq!(refused, protocol::STATUS_OFF, "a phone nobody allowed must stay out while the app is closed");

    // The PC app connects, hears from the service's engine and takes sessions over.
    let (tx, events) = mpsc::channel();
    let app = Engine::start_app(Config { path: CapturePath::Software, no_audio: true, ..Config::default() }, move |e| {
        let _ = tx.send(e);
    });
    let mut heard = false;
    while let Ok(e) = events.recv_timeout(Duration::from_secs(20)) {
        if matches!(e, Event::Listening { .. }) {
            heard = true;
            break;
        }
    }
    assert!(heard, "the app must hear from the service");
    if win::console_session() == Some(own) {
        std::thread::sleep(Duration::from_secs(2));
        assert_eq!(Phone::connect(&cert, &other).unwrap().1, 0, "with its owner's app open the other phone gets in");
        std::thread::sleep(Duration::from_secs(2));
        let (mut phone, status) = Phone::connect(&cert, &allowed).unwrap();
        assert_eq!(status, 0);
        phone.new_picture("app open, PC locked");
    }
    app.stop();

    match client::ask(Request::RemoveDevice { id: identity::token_id(&other) }).unwrap() {
        Reply::Devices(left) => assert_eq!(left.len(), 1),
        r => panic!("{r:?}"),
    }
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(Phone::connect(&cert, &other).unwrap().1, protocol::STATUS_UNKNOWN_DEVICE);
    note("all steps passed");
}
