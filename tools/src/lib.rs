mod bundling;
mod command;
mod installation;
mod signing;

pub use command::checked_command;
pub use tiny_switcher_common::{STOP, install_signal_handlers, state_lock};

pub fn run() -> anyhow::Result<()> {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    match arguments.as_slice() {
        [flag, directory] if flag == "--create-signing-p12" => {
            signing::create_p12(directory.as_ref())
        }
        [flag, directory, bundle, helpers @ ..] if flag == "--sign-bundle" => {
            signing::sign_bundle(directory.as_ref(), bundle.as_ref(), helpers)
        }
        [flag, bundle, names @ ..] if flag == "--verify-runtime" && !names.is_empty() => {
            for name in names {
                signing::verify_runtime(
                    &std::path::Path::new(bundle)
                        .join("Contents/MacOS")
                        .join(name),
                )?;
            }
            Ok(())
        }
        [flag, source, prefix] if flag == "--install-bundle" => {
            installation::install(source.as_ref(), prefix.as_ref())
        }
        [flag, prefix] if flag == "--uninstall-bundle" => installation::uninstall(prefix.as_ref()),
        [flag, root, bundle, executable, plist, helpers @ ..] if flag == "--prepare-bundle" => {
            bundling::prepare(
                root.as_ref(),
                bundle.as_ref(),
                executable.as_ref(),
                plist.as_ref(),
                helpers,
            )
        }
        [flag, root, staged, destination] if flag == "--publish-bundle" => {
            bundling::publish(root.as_ref(), staged.as_ref(), destination.as_ref())
        }
        _ => Err(anyhow::anyhow!(
            "Expected --create-signing-p12 <directory>, \
             --sign-bundle <directory> <bundle> [helper-name ...], \
             --verify-runtime <bundle> <executable-name> [helper-name ...], \
             --install-bundle <source> <prefix>, --uninstall-bundle <prefix>, \
             --prepare-bundle <build-root> <staged.app> <executable> <plist> [helper ...], or \
             --publish-bundle <build-root> <staged.app> <destination.app>"
        )),
    }
}
