//! `ReplyDataType`, what a queued console wait routine will reply with.
//!
//! Ported from `src/server/IWaitRoutine.h`.

/// The kind of reply a wait routine produces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplyDataType {
    /// A write, answered with the bytes it accepted.
    Write = 1,
    /// A read, answered with the input it collected.
    Read = 2,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_values_are_upstreams() {
        assert_eq!(ReplyDataType::Write as u8, 1);
        assert_eq!(ReplyDataType::Read as u8, 2);
    }
}
