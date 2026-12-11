//! save, restore (17.11).

use super::{Global, UserError};
use crate::cli::StateCommand;

pub fn run(_global: &Global, _args: &StateCommand) -> Result<(), UserError> {
    Err(UserError::not_implemented())
}
