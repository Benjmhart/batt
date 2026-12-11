//! cast_site (17.12).

use super::{Global, UserError};
use crate::cli::SiteArgs;

pub fn run(_global: &Global, _args: &SiteArgs) -> Result<(), UserError> {
    Err(UserError::not_implemented())
}
