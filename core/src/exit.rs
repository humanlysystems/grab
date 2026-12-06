//! Process exit statuses (spec §12).

/// Exit status of one `grab` run. The numeric values are part of the frozen
/// CLI contract and must never change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ExitStatus {
    Success = 0,
    ItemsFailed = 1,
    Usage = 2,
    Engine = 3,
    TermsNotAccepted = 4,
    Interrupted = 130,
}

impl ExitStatus {
    pub const fn code(self) -> u8 {
        self as u8
    }
}

#[cfg(test)]
mod tests {
    use super::ExitStatus;

    #[test]
    fn codes_match_the_spec() {
        assert_eq!(ExitStatus::Success.code(), 0);
        assert_eq!(ExitStatus::ItemsFailed.code(), 1);
        assert_eq!(ExitStatus::Usage.code(), 2);
        assert_eq!(ExitStatus::Engine.code(), 3);
        assert_eq!(ExitStatus::TermsNotAccepted.code(), 4);
        assert_eq!(ExitStatus::Interrupted.code(), 130);
    }
}
