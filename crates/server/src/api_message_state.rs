//! `CONSOLE_API_STATE`, the read and write position of one console API message.
//!
//! Ported from `src/server/ApiMessageState.h`. Upstream also keeps raw pointers
//! to the message's input and output buffers in this struct; here the message
//! owns those buffers, so the state tracks only the sizes and offsets into them.

/// Where one console API message is in reading its request and writing its
/// reply.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ApiMessageState {
    /// How many bytes of the reply have been written to the output buffer.
    pub write_offset: u32,
    /// How many bytes of the request have been read from the input buffer.
    pub read_offset: u32,
    /// The size of the input buffer, zero before it is read.
    pub input_buffer_size: u32,
    /// The size of the output buffer, zero before it is allocated.
    pub output_buffer_size: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_message_is_at_zero() {
        let state = ApiMessageState::default();
        assert_eq!(state.write_offset, 0);
        assert_eq!(state.read_offset, 0);
        assert_eq!(state.input_buffer_size, 0);
        assert_eq!(state.output_buffer_size, 0);
    }

    #[test]
    fn the_offsets_and_sizes_are_independent() {
        let state = ApiMessageState {
            write_offset: 8,
            read_offset: 16,
            input_buffer_size: 4096,
            output_buffer_size: 512,
        };
        assert_eq!(state.write_offset, 8);
        assert_eq!(state.read_offset, 16);
        assert_eq!(state.input_buffer_size, 4096);
        assert_eq!(state.output_buffer_size, 512);
    }
}
