use std::process::{Command, Output};
use std::sync::atomic::Ordering;

use crate::STOP;
use anyhow::{Context, Result, ensure};

pub fn checked_command(command: &mut Command) -> Result<Output> {
    ensure!(!STOP.load(Ordering::Relaxed), "Operation interrupted");
    let program = command.get_program().to_string_lossy().into_owned();
    let output = command
        .output()
        .with_context(|| format!("Cannot execute {program}"))?;
    ensure!(
        output.status.success(),
        "{program} failed ({}): {}",
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
    );
    ensure!(!STOP.load(Ordering::Relaxed), "Operation interrupted");
    Ok(output)
}
