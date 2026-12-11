//! subs (17.8).

use super::{Global, UserError};
use crate::cli::SubsArgs;

pub fn run(_global: &Global, _args: &SubsArgs) -> Result<(), UserError> {
    Err(UserError::not_implemented())
}
