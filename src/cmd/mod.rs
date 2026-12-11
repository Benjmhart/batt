//! One module per command group; each later story owns its file.

use std::io::Write;
use std::process::ExitCode;

pub mod cast;
pub mod config;
pub mod control;
pub mod info;
pub mod queue;
pub mod scan;
pub mod site;
pub mod state;
pub mod subs;

/// The options before the command, passed to every command.
#[derive(Debug)]
pub struct Global {
    /// `-d NAME_OR_IP` as given; `None` when absent or empty, so a command can tell it from a config default.
    pub device: Option<String>,
}

/// A command's failure: printed as `Error: <message>.`, exit 1.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct UserError(pub String);

impl UserError {
    pub fn not_implemented() -> Self {
        Self("not implemented yet".into())
    }
}

/// The device a command talks to: `-d`, else the config default, through the aliases (catt's order).
/// `None`: neither is set (the command then takes the first device found). An unreadable config is
/// an error, as in catt, rather than a silent fall back to some other device.
pub fn select_device(global: &Global) -> Result<Option<String>, UserError> {
    use batt::config::{Config, config_path};
    // No home folder means no config file (catt's expanduser never fails), so `-d <ip>` still works.
    let config = match config_path() {
        Ok(path) => Config::load(&path)?,
        Err(_) => Config::parse("")?,
    };
    Ok(batt::config::resolve(global.device.as_deref(), &config))
}

/// The only place a user error is formatted.
pub fn fail(err: &UserError) -> ExitCode {
    // A closed stderr is no reason to panic: the exit code still says it failed.
    let _ = writeln!(std::io::stderr(), "Error: {err}.");
    ExitCode::FAILURE
}
