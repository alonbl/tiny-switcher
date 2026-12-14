mod command;
mod installation;
mod signing;

pub use command::checked_command;
pub use tiny_switcher::lifecycle::{STOP, install_signal_handlers, state_lock};

fn main() {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    let result = match arguments.as_slice() {
        [flag, directory] if flag == "--create-signing-p12" => {
            signing::create_p12(directory.as_ref())
        }
        [flag, directory, bundle, helpers @ ..] if flag == "--sign-bundle" => {
            signing::sign_bundle(directory.as_ref(), bundle.as_ref(), helpers)
        }
        [flag, source, prefix] if flag == "--install-bundle" => {
            installation::install(source.as_ref(), prefix.as_ref())
        }
        [flag, prefix] if flag == "--uninstall-bundle" => installation::uninstall(prefix.as_ref()),
        _ => Err(anyhow::anyhow!(
            "Expected --create-signing-p12 <directory>, \
             --sign-bundle <directory> <bundle> [helper-name ...], \
             --install-bundle <source> <prefix>, or --uninstall-bundle <prefix>"
        )),
    };
    if let Err(error) = result {
        eprintln!("tiny-switcher tools: {error:#}");
        std::process::exit(1);
    }
}
