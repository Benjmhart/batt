//! pause, play, play_toggle, skip, stop, rewind, ffwd, seek, volume, volumeup, volumedown, volumemute (17.5).

use super::{Global, UserError};
use crate::cli::ControlCommand;

pub fn run(_global: &Global, _args: &ControlCommand) -> Result<(), UserError> {
    Err(UserError::not_implemented())
}
