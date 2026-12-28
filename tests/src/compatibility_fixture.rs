use std::path::PathBuf;
use std::process::{Command, Stdio};

fn main() -> Result<(), String> {
    let bundle = std::env::args_os()
        .nth(1)
        .ok_or("Missing app bundle path")?;
    let binaries = PathBuf::from(bundle).join("Contents/MacOS");
    for name in [
        "tiny-switcher",
        "tiny-switcher-hotkey-guard",
        "tiny-switcher-ui",
    ] {
        // An unsupported argument exercises dyld and startup without entering
        // normal operation. Loader crashes must not count as argument rejection.
        let status = Command::new(binaries.join(name))
            .arg("--invalid-compatibility-argument")
            .stdin(Stdio::null())
            .status()
            .map_err(|error| format!("Failed to start {name}: {error}"))?;
        if status.code() != Some(1) {
            return Err(format!("{name}: expected argument rejection, got {status}"));
        }
    }
    Ok(())
}
