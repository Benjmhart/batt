//! status, info (17.6).

use super::{Global, UserError};
use crate::cli::InfoCommand;

pub fn run(_global: &Global, _args: &InfoCommand) -> Result<(), UserError> {
    Err(UserError::not_implemented())
}
