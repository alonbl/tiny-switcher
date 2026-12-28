use std::io::{Read, Write};
use std::path::Path;
use std::time::{Duration, Instant};

fn await_release(directory: &Path) -> std::io::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !directory.join("release").try_exists()? {
        if Instant::now() >= deadline {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "Guard fixture was not released",
            ));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    let [mode, directory] = arguments.as_slice() else {
        return Err("Expected fixture mode and directory".into());
    };
    let directory = Path::new(directory);
    let mode = mode.to_str().ok_or("Invalid fixture mode")?;
    let mut stdout = std::io::stdout();
    match mode {
        "fragmented" => {
            for byte in b"\"Ready\"\n" {
                stdout.write_all(&[*byte])?;
                stdout.flush()?;
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        "malformed" => stdout.write_all(b"not JSON\n")?,
        "oversized" => stdout.write_all(&[b'x'; 2048])?,
        "partial" => stdout.write_all(b"\"Ready\"")?,
        "no-ready" => {}
        "early-exit" => std::process::exit(23),
        "hold-after-eof" | "exit-after-release" | "restore-fails" => {
            stdout.write_all(b"\"Ready\"\n")?
        }
        _ => return Err("Unknown guard fixture mode".into()),
    }
    stdout.flush()?;
    if mode == "exit-after-release" {
        await_release(directory)?;
        std::process::exit(23);
    }
    let mut byte = [0];
    if std::io::stdin().read(&mut byte)? != 0 {
        return Err("Unexpected data on fixture lifetime pipe".into());
    }
    std::fs::write(directory.join("eof"), b"received")?;
    if mode == "restore-fails" {
        std::process::exit(24);
    }
    if mode == "hold-after-eof" {
        await_release(directory)?;
    }
    Ok(())
}
