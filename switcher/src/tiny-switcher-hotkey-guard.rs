fn main() {
    let result = if std::env::args_os().len() == 1 {
        tiny_switcher::hotkey_guard::run()
    } else {
        Err(anyhow::anyhow!("Expected no arguments"))
    };
    if let Err(error) = result {
        eprintln!("tiny-switcher hotkey guard: {error:#}");
        std::process::exit(1);
    }
}
