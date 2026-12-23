//! Link settings only the final binary can carry.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let macos = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos");
    // The Cua driver's screen capture is Swift, loaded as `@rpath/libswift_Concurrency.dylib`.
    // Cargo does not pass a dependency's linker arguments on to this binary, so name the
    // system Swift runtime here or `workmate` will not start.
    if macos && std::env::var_os("CARGO_FEATURE_COMPUTER_USE").is_some() {
        println!("cargo:rustc-link-arg=-Wl,-rpath,/usr/lib/swift");
    }
}
