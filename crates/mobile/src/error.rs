/// Why a handle command could not be completed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandleError {
    /// The handle was closed.
    Closed,
    /// The owner thread stopped before the command completed.
    OwnerStopped,
}
