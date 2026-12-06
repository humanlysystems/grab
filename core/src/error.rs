//! Error type shared by the value parsers.

use thiserror::Error;

/// A flag or config value that does not match its allowed form.
///
/// The message names what was being parsed, repeats the offending text and
/// says what was expected, so callers can print it unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("invalid {what} '{value}': {expected}")]
pub struct InvalidValue {
    pub what: &'static str,
    pub value: String,
    pub expected: &'static str,
}

impl InvalidValue {
    pub(crate) fn new(what: &'static str, value: &str, expected: &'static str) -> Self {
        Self {
            what,
            value: value.to_owned(),
            expected,
        }
    }
}
