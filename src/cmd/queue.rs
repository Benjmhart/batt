//! add, remove, clear (17.10).

use super::{Global, UserError};
use crate::cli::QueueCommand;

pub fn run(_global: &Global, _args: &QueueCommand) -> Result<(), UserError> {
    Err(UserError::not_implemented())
}
