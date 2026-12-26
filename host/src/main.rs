//! Console host: the same engine as the PC app, with output in the terminal.

use rph_host::accounts::{Accounts, Kind};
use rph_host::engine::host_name;
use rph_host::{config, firewall, identity, pairing, Engine, Event};

fn main() {
    // rph-host --set-account <user> <6-digit PIN or password>: adds or changes an account, then exits.
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--set-account") {
        let (Some(user), Some(secret)) = (args.get(2), args.get(3)) else {
            eprintln!("usage: rph-host --set-account <user> <6-digit PIN or password>");
            std::process::exit(2);
        };
        let kind = if secret.len() == 6 && secret.bytes().all(|b| b.is_ascii_digit()) { Kind::Pin } else { Kind::Password };
        let result = Accounts::load(&identity::data_dir()).map_err(|e| e.to_string()).and_then(|mut a| a.set(user, kind, secret));
        match result {
            Ok(()) => println!("[host] account {user} saved"),
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        }
        return;
    }
    let cfg = match config::parse_args(std::env::args().skip(1)) {
        Ok(c) => c,
        Err(msg) => {
            if !msg.is_empty() {
                eprintln!("error: {msg}\n");
            }
            eprint!("{}", config::USAGE);
            std::process::exit(if msg.is_empty() { 0 } else { 2 });
        }
    };

    if cfg.setup_firewall {
        // Elevated copy started by firewall::ensure.
        match firewall::install(cfg.port, cfg.routes) {
            Ok(()) => std::process::exit(0),
            Err(e) => {
                eprintln!("firewall setup failed: {e}");
                std::process::exit(1);
            }
        }
    }

    if cfg.unpair_all {
        let dir = identity::data_dir();
        let result = identity::PairedDevices::load(&dir).and_then(|mut d| d.clear());
        match result {
            Ok(()) => println!("[host] all phones unpaired; run with --pair to pair again"),
            Err(e) => {
                eprintln!("error: could not clear paired phones: {e}");
                std::process::exit(1);
            }
        }
        return;
    }

    let engine = Engine::start(cfg, print_event);
    engine.wait();
}

fn print_event(e: Event) {
    match e {
        Event::Listening { address, fingerprint, .. } => {
            println!("[host] listening on {address} as {} (TLS 1.3, paired phones only)", host_name());
            println!("[host] host key fingerprint {}…", &fingerprint[..16]);
        }
        Event::PairingOpen { link, expires_in } => {
            println!(
                "\n[host] PAIRING OPEN for {} minutes. In the phone app tap 'Pair with PC' and scan:\n",
                expires_in.as_secs() / 60
            );
            match pairing::qr_for_console(&link) {
                Ok(qr) => println!("{qr}"),
                Err(e) => eprintln!("[host] could not draw QR code: {e}"),
            }
            println!("[host] or paste this link in the app:\n{link}\n");
        }
        // The engine logs reachability changes as they happen.
        Event::Reach { .. } => {}
        // Both are also logged.
        Event::Gamepad { .. } | Event::PhoneApp { .. } | Event::FileReceived { .. } => {}
        // The console host can't show an Accept button; requests time out (use the PC app).
        Event::AccessRequest { name, .. } => println!("[host] {name} asks to connect; the console host can't accept requests, use the PC app or an account PIN"),
        Event::AccessRequestClosed { .. } => {}
        Event::PairingClosed => println!("[host] pairing closed. To pair another phone, restart with --pair"),
        Event::Paired { name } => println!("[host] paired with {name}"),
        Event::Connected { name, peer } => println!("[host] {name} connected from {peer}"),
        Event::Disconnected { name, error: None } => println!("[host] {name} disconnected; waiting for the next connection"),
        Event::Disconnected { name, error: Some(e) } => {
            eprintln!("[host] session with {name} ended: {e}");
            println!("[host] waiting for the next connection");
        }
        Event::Stats { fps, mbps, video } => println!("[host] {fps:.1} fps, {mbps:.1} Mbit/s, {video}"),
        Event::Log(line) if line.starts_with("[ffmpeg]") => eprintln!("{line}"),
        Event::Log(line) if line.starts_with("warning") => eprintln!("[host] {line}"),
        Event::Log(line) => println!("[host] {line}"),
        Event::Stopped { error: Some(e) } => {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
        Event::Stopped { error: None } => {}
    }
}
