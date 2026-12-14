fn main() {
    if let Err(error) = tiny_switcher_tools::run() {
        eprintln!("tiny-switcher tools: {error:#}");
        std::process::exit(1);
    }
}
