fn main() {
    let result = if std::env::args_os().len() == 1 {
        tiny_switcher::run()
    } else {
        Err(anyhow::anyhow!("Expected no arguments"))
    };
    if let Err(error) = result {
        eprintln!("tiny-switcher: {error:#}");
        std::process::exit(1);
    }
}
