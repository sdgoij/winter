//! `IWaitRoutine` — what a queued console request calls back when it can be
//! served.
//!
//! Ported from `src/server/IWaitRoutine.h`. A read or write that cannot be
//! served immediately is queued with a routine that knows how to finish it once
//! input or room arrives.
//!
//! Upstream's `MigrateUserBuffersOnTransitionToBackgroundWait` is not part of
//! the port's contract: the wait block owns its [`ApiMessage`] and the message
//! owns its buffers, so there are no stray pointers to update when the wait
//! moves to the background. `GetScreenBuffer` is also absent until the screen
//! buffer's removal (`SCREEN_INFORMATION::s_Remove`, ADR 012) is ported.

use types::{InputRecord, NtStatus, ReplyDataType, WaitTerminationReason};

use crate::api_message::ApiMessage;

/// The callback a queued console operation provides.
pub trait IWaitRoutine {
    /// The kind of reply this routine produces.
    fn reply_type(&self) -> ReplyDataType;

    /// Whether this is a raw character read.
    ///
    /// A raw read belongs to a client that has taken the console out of line
    /// input, so its input takes precedence over a shell's pending line read.
    fn is_raw_read(&self) -> bool {
        false
    }

    /// `Notify`. Attempts to finish the request.
    ///
    /// Returns `Some(status)` when the reply is ready, and `None` when the
    /// request must keep waiting. `num_bytes`, `control_key_state` and
    /// `output_events` are the reply's fields; a routine fills the ones its
    /// request carries.
    fn notify(
        &mut self,
        message: &mut ApiMessage,
        reason: WaitTerminationReason,
        is_unicode: bool,
        num_bytes: &mut usize,
        control_key_state: &mut u32,
        output_events: &mut Vec<InputRecord>,
    ) -> Option<NtStatus>;
}
