fn main() {
    println!("cargo:rerun-if-env-changed=RPH_FFMPEG_SHA256");
    // The service program also runs with administrator rights from the user's own folder (its
    // setup). Take system libraries from System32 only, never from the folder it lies in.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bin=remote-play-service=/DEPENDENTLOADFLAG:0x800");
    }
}
