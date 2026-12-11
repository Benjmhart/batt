//! cast (17.7).

use super::{Global, UserError};
use crate::cli::CastArgs;

pub fn run(_global: &Global, _args: &CastArgs) -> Result<(), UserError> {
    Err(UserError::not_implemented())
}
