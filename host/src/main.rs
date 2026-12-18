//! Console host: the same engine as the PC app, with output in the terminal.

use rph_host::engine::host_name;
use rph_host::{config, firewall, identity, pairing, Engine, Event};

fn main() {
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
        Event::Listening { address, fingerprint } => {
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
        Event::Gamepad { .. } | Event::FileReceived { .. } => {}
        Event::PairingClosed => println!("[host] pairing closed. To pair another phone, restart with --pair"),
        Event::Paired { name } => println!("[host] paired with {name}"),
        Event::Connected { name, peer } => println!("[host] {name} connected from {peer}"),
        Event::Disconnected { name, error: None } => println!("[host] {name} disconnected; waiting for the next connection"),
        Event::Disconnected { name, error: Some(e) } => {
            eprintln!("[host] session with {name} ended: {e}");
            println!("[host] waiting for the next connection");
        }
        Event::Stats { fps, mbps } => println!("[host] {fps:.1} fps, {mbps:.1} Mbit/s"),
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
