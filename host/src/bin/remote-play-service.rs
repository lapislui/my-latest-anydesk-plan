//! The Remote Play service, its setup and its worker in one program. See `rph_host::service`.

#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
fn main() {
    use rph_host::service::{server, setup, worker};

    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(code) = setup::command(&args) {
        std::process::exit(code);
    }
    let result = match args.first().map(String::as_str) {
        Some("--service") => server::dispatch(),
        Some("--worker") => match args.get(1) {
            Some(pipe) => worker::run(pipe, args.get(2).is_some_and(|k| k == "normal")),
            None => Err("--worker needs a pipe".into()),
        },
        _ => Err("This program is part of Remote Play and is started by it.".into()),
    };
    if let Err(e) = result {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("The Remote Play service only exists on Windows.");
    std::process::exit(1);
}
