//! Extracts DCS and APC strings from the console's written output.
//!
//! Ported from the pass-through requirement of ADR 055: an image protocol
//! (sixel `DCS`, kitty `APC`) is not console text. The host forwards the raw
//! sequence to the terminal's pty unchanged and draws nothing into the screen
//! buffer, so the terminal's own image parser sees the bytes it expects.
//!
//! Upstream's newer `VtEngine` gets the sequences from its adapter and writes
//! them in stream order. The in-process host receives the client's output
//! through `WriteConsole`, so this splits each write before it reaches the
//! buffer. A sequence may straddle two writes; the state machine keeps the
//! unfinished bytes until the terminating `ESC \`.
//!
//! This module is portable and has no platform dependency.

/// The scanner's position in the written stream.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum State {
    /// Ordinary text.
    #[default]
    Text,
    /// An `ESC` arrived; the next character decides whether it opens a string.
    Escape,
    /// Inside a `DCS`/`APC` string, accumulating.
    InString,
    /// Inside a string, an `ESC` arrived; only `\` ends it.
    InStringEscape,
}

/// Splits written text into console text and image sequences.
#[derive(Debug, Default, Clone)]
pub struct ImagePassthrough {
    state: State,
    /// The bytes of an unfinished or recognised DCS/APC string.
    pending: Vec<u8>,
}

impl ImagePassthrough {
    /// Creates a scanner at the start of the stream.
    pub fn new() -> Self {
        Self::default()
    }

    /// Splits `text`, returning the console text and any complete sequences.
    ///
    /// An unfinished sequence stays buffered for the next call; nothing is
    /// emitted until its terminator arrives.
    pub fn process(&mut self, text: &str) -> (String, Vec<u8>) {
        let mut ordinary = String::with_capacity(text.len());
        let mut sequences = Vec::new();

        for character in text.chars() {
            match self.state {
                State::Text => {
                    if character == '\x1b' {
                        self.begin_escape();
                    } else {
                        ordinary.push(character);
                    }
                }
                State::Escape => {
                    if character == 'P' || character == '_' {
                        // `ESC P` is DCS, `ESC _` is APC.
                        self.push_byte(character);
                        self.state = State::InString;
                    } else {
                        // Not an image sequence; both bytes are ordinary text.
                        ordinary.push('\x1b');
                        ordinary.push(character);
                        self.pending.clear();
                        self.state = State::Text;
                    }
                }
                State::InString => {
                    if character == '\x1b' {
                        self.push_byte(character);
                        self.state = State::InStringEscape;
                    } else {
                        self.push_byte(character);
                    }
                }
                State::InStringEscape => {
                    if character == '\\' {
                        self.push_byte(character);
                        sequences.append(&mut self.pending);
                        self.state = State::Text;
                    } else if character == '\x1b' {
                        // A second ESC keeps looking for the `\`.
                    } else {
                        // The ESC was data; keep scanning for a real terminator.
                        self.push_byte(character);
                        self.state = State::InString;
                    }
                }
            }
        }

        (ordinary, sequences)
    }

    /// Whether a sequence is still waiting for its terminator.
    pub fn is_buffering(&self) -> bool {
        self.state != State::Text
    }

    fn begin_escape(&mut self) {
        self.pending.clear();
        self.pending.push(0x1b);
        self.state = State::Escape;
    }

    fn push_byte(&mut self, character: char) {
        // Image payloads are ASCII; anything wider is encoded as UTF-8 rather
        // than truncated so the terminal still sees a self-consistent stream.
        if let Ok(byte) = u8::try_from(u32::from(character)) {
            self.pending.push(byte);
        } else {
            let mut buffer = [0u8; 4];
            self.pending
                .extend_from_slice(character.encode_utf8(&mut buffer).as_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIXEL: &str = "\x1bPq#0;2;0;0;0#0~~@@\x1b\\";
    const KITTY: &str = "\x1b_Ga=T,f=32,s=1,v=1;iVBORw0KGgo=\x1b\\";

    #[test]
    fn ordinary_text_is_unchanged() {
        let mut scanner = ImagePassthrough::new();

        let (text, sequences) = scanner.process("hello");

        assert_eq!(text, "hello");
        assert!(sequences.is_empty());
        assert!(!scanner.is_buffering());
    }

    #[test]
    fn a_sixel_sequence_leaves_the_text_and_reaches_the_sequences() {
        let mut scanner = ImagePassthrough::new();

        let (text, sequences) = scanner.process(&format!("ab{SIXEL}cd"));

        assert_eq!(text, "abcd");
        assert_eq!(sequences, SIXEL.as_bytes());
    }

    #[test]
    fn a_kitty_apc_is_forwarded() {
        let mut scanner = ImagePassthrough::new();

        let (text, sequences) = scanner.process(KITTY);

        assert!(text.is_empty());
        assert_eq!(sequences, KITTY.as_bytes());
    }

    #[test]
    fn a_sequence_split_across_writes_is_joined() {
        let mut scanner = ImagePassthrough::new();

        let (first_text, first) = scanner.process("a\x1bPq#0");
        assert_eq!(first_text, "a");
        assert!(first.is_empty());
        assert!(scanner.is_buffering(), "the sequence is not finished yet");

        let (second_text, second) = scanner.process("~~\x1b\\b");
        assert_eq!(second_text, "b");
        assert_eq!(second, b"\x1bPq#0~~\x1b\\");
    }

    #[test]
    fn an_escape_that_opens_nothing_is_text() {
        let mut scanner = ImagePassthrough::new();

        let (text, sequences) = scanner.process("\x1b[31mred");

        assert_eq!(text, "\x1b[31mred");
        assert!(sequences.is_empty());
    }

    #[test]
    fn a_straddling_escape_decides_on_the_next_write() {
        let mut scanner = ImagePassthrough::new();

        let (first_text, first) = scanner.process("x\x1b");
        let (second_text, second) = scanner.process("[1mq");

        assert_eq!(first_text, "x");
        assert!(first.is_empty());
        assert_eq!(second_text, "\x1b[1mq");
        assert!(second.is_empty());
    }
}
