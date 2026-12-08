fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        if let Ok(out) = std::process::Command::new("xcrun").args(["--show-sdk-path"]).output() {
            let sdk = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !sdk.is_empty() {
                println!("cargo:rustc-link-search=framework={sdk}/System/Library/PrivateFrameworks");
            }
        }
        println!("cargo:rustc-link-lib=framework=MallocStackLogging");
    }
}
