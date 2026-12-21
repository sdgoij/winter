//! Extracts the sequences a console's written output must pass through.
//!
//! Ported from the pass-through requirement of ADR 055: an image protocol
//! (sixel `DCS`, kitty `APC`) is not console text, and neither is the
//! working-directory report (ConEmu's `OSC 9;9`). The host forwards those raw
//! sequences to the terminal's pty unchanged and draws nothing into the screen
//! buffer, so the terminal's own parser sees the bytes it expects (ADRs 108,
//! 121).
//!
//! A query (`CSI c`, the size reports, XTSMGRAPHICS, ...) is forwarded too:
//! the terminal is the only party that may answer it (ADR 099), so the host
//! must not consume it into its own screen buffer.
//!
//! Upstream's newer `VtEngine` gets the sequences from its adapter and writes
//! them in stream order. The in-process host receives the client's output
//! through `WriteConsole`, so this splits each write before it reaches the
//! buffer. A sequence may straddle two writes; the state machine keeps the
//! unfinished bytes until the terminator.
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
    /// Inside an `OSC` string, accumulating.
    Osc,
    /// Inside an `OSC` string, an `ESC` arrived; only `\` ends it.
    OscEscape,
    /// Inside a `CSI` sequence, accumulating until its final byte.
    Csi,
}

/// The prefix of the working-directory report, ConEmu's `OSC 9;9`.
const WORKING_DIRECTORY: &[u8] = b"\x1b]9;9;";

/// Splits written text into console text and sequences to forward.
#[derive(Debug, Default, Clone)]
pub struct Passthrough {
    state: State,
    /// The bytes of an unfinished or recognised sequence.
    pending: Vec<u8>,
}

impl Passthrough {
    /// Creates a scanner at the start of the stream.
    pub fn new() -> Self {
        Self::default()
    }

    /// Splits `text`, returning the console text and any complete sequences.
    ///
    /// An unfinished sequence stays buffered for the next call; nothing is
    /// emitted until its terminator arrives. An `OSC` other than the working
    /// directory is returned as text, so the console still parses it.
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
                    } else if character == ']' {
                        self.push_byte(character);
                        self.state = State::Osc;
                    } else if character == '[' {
                        self.push_byte(character);
                        self.state = State::Csi;
                    } else {
                        // Not a forwarded sequence; both bytes are ordinary text.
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
                State::Osc => {
                    self.push_byte(character);
                    if character == '\x07' {
                        self.finish_osc(&mut ordinary, &mut sequences);
                    } else if character == '\x1b' {
                        self.state = State::OscEscape;
                    }
                }
                State::OscEscape => {
                    if character == '\\' {
                        self.push_byte(character);
                        self.finish_osc(&mut ordinary, &mut sequences);
                    } else if character == '\x1b' {
                        // A second ESC keeps looking for the `\`.
                    } else {
                        self.push_byte(character);
                        self.state = State::Osc;
                    }
                }
                State::Csi => {
                    if character == '\x1b' {
                        // A new ESC aborts the unfinished CSI; the console sees
                        // the bytes it had received before the new sequence.
                        ordinary.push_str(&String::from_utf8_lossy(&self.pending));
                        self.pending.clear();
                        self.begin_escape();
                    } else if is_csi_parameter(character) {
                        self.push_byte(character);
                    } else if is_csi_final(character) {
                        self.push_byte(character);
                        if is_terminal_query(&self.pending) {
                            sequences.append(&mut self.pending);
                        } else {
                            ordinary.push_str(&String::from_utf8_lossy(&self.pending));
                            self.pending.clear();
                        }
                        self.state = State::Text;
                    } else {
                        ordinary.push_str(&String::from_utf8_lossy(&self.pending));
                        self.pending.clear();
                        ordinary.push(character);
                        self.state = State::Text;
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

    /// Ends an OSC string, forwarding a working-directory report and returning
    /// every other string to the console as text.
    fn finish_osc(&mut self, ordinary: &mut String, sequences: &mut Vec<u8>) {
        if self.pending.starts_with(WORKING_DIRECTORY) {
            sequences.append(&mut self.pending);
        } else {
            ordinary.push_str(&String::from_utf8_lossy(&self.pending));
            self.pending.clear();
        }
        self.state = State::Text;
    }

    fn begin_escape(&mut self) {
        self.pending.clear();
        self.pending.push(0x1b);
        self.state = State::Escape;
    }

    fn push_byte(&mut self, character: char) {
        // Sequence payloads are ASCII; anything wider is encoded as UTF-8
        // rather than truncated so the terminal still sees a self-consistent
        // stream.
        if let Ok(byte) = u8::try_from(u32::from(character)) {
            self.pending.push(byte);
        } else {
            let mut buffer = [0u8; 4];
            self.pending
                .extend_from_slice(character.encode_utf8(&mut buffer).as_bytes());
        }
    }
}

/// Whether `character` is a CSI parameter or intermediate byte.
fn is_csi_parameter(character: char) -> bool {
    (0x20..=0x3f).contains(&u32::from(character))
}

/// Whether `character` ends a CSI sequence.
fn is_csi_final(character: char) -> bool {
    (0x40..=0x7e).contains(&u32::from(character))
}

/// Whether a complete CSI sequence is a query the connected terminal answers.
///
/// Only requests that do not change console state are forwarded; everything
/// else stays with the host's own parser.
fn is_terminal_query(sequence: &[u8]) -> bool {
    let Some(body) = sequence.strip_prefix(b"\x1b[") else {
        return false;
    };
    let Some((&final_byte, prefix)) = body.split_last() else {
        return false;
    };
    let (private, rest) = match prefix.first() {
        Some(&byte @ (b'?' | b'>' | b'=' | b'<')) => (Some(byte), &prefix[1..]),
        _ => (None, prefix),
    };

    match (final_byte, private) {
        // DA1, DA2 and DA3.
        (b'c', None) | (b'c', Some(b'>')) | (b'c', Some(b'=')) if is_parameters(rest) => true,
        // DSR, DECXCPR and the printer/status reports.
        (b'n', None) | (b'n', Some(b'?')) if is_parameters(rest) => true,
        // Window manipulation reports: text area pixels, cell size, text area cells.
        (b't', None) if is_parameters(rest) => matches!(first_parameter(rest), Some(14 | 16 | 18)),
        // XTSMGRAPHICS.
        (b'S', Some(b'?')) if is_parameters(rest) => true,
        // DECREQTPARM.
        (b'x', None) if is_parameters(rest) => true,
        // Kitty keyboard protocol flags.
        (b'u', Some(b'?')) if is_parameters(rest) => true,
        // DECRQM.
        (b'p', None) | (b'p', Some(b'?')) if rest.strip_suffix(b"$").is_some_and(is_parameters) => true,
        _ => false,
    }
}

/// Whether `bytes` is an empty or `;`/`:`-separated numeric parameter list.
fn is_parameters(bytes: &[u8]) -> bool {
    bytes
        .iter()
        .all(|byte| byte.is_ascii_digit() || matches!(byte, b';' | b':'))
}

/// The first numeric parameter, if the list begins with one.
fn first_parameter(parameters: &[u8]) -> Option<u32> {
    let first = parameters.split(|&byte| byte == b';').next()?;
    std::str::from_utf8(first).ok()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIXEL: &str = "\x1bPq#0;2;0;0;0#0~~@@\x1b\\";
    const KITTY: &str = "\x1b_Ga=T,f=32,s=1,v=1;iVBORw0KGgo=\x1b\\";
    const DIRECTORY: &str = "\x1b]9;9;\"C:\\work\"\x07";

    #[test]
    fn ordinary_text_is_unchanged() {
        let mut scanner = Passthrough::new();

        let (text, sequences) = scanner.process("hello");

        assert_eq!(text, "hello");
        assert!(sequences.is_empty());
        assert!(!scanner.is_buffering());
    }

    #[test]
    fn a_sixel_sequence_leaves_the_text_and_reaches_the_sequences() {
        let mut scanner = Passthrough::new();

        let (text, sequences) = scanner.process(&format!("ab{SIXEL}cd"));

        assert_eq!(text, "abcd");
        assert_eq!(sequences, SIXEL.as_bytes());
    }

    #[test]
    fn a_kitty_apc_is_forwarded() {
        let mut scanner = Passthrough::new();

        let (text, sequences) = scanner.process(KITTY);

        assert!(text.is_empty());
        assert_eq!(sequences, KITTY.as_bytes());
    }

    #[test]
    fn a_sequence_split_across_writes_is_joined() {
        let mut scanner = Passthrough::new();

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
        let mut scanner = Passthrough::new();

        let (text, sequences) = scanner.process("\x1b[31mred");

        assert_eq!(text, "\x1b[31mred");
        assert!(sequences.is_empty());
    }

    #[test]
    fn a_straddling_escape_decides_on_the_next_write() {
        let mut scanner = Passthrough::new();

        let (first_text, first) = scanner.process("x\x1b");
        let (second_text, second) = scanner.process("[1mq");

        assert_eq!(first_text, "x");
        assert!(first.is_empty());
        assert_eq!(second_text, "\x1b[1mq");
        assert!(second.is_empty());
    }

    #[test]
    fn a_working_directory_report_is_forwarded() {
        let mut scanner = Passthrough::new();

        let (text, sequences) = scanner.process(&format!("abc{DIRECTORY}def"));

        assert_eq!(text, "abcdef");
        assert_eq!(sequences, DIRECTORY.as_bytes());
    }

    #[test]
    fn a_working_directory_report_ends_with_st() {
        let mut scanner = Passthrough::new();
        let report = "\x1b]9;9;C:\\work\x1b\\";

        let (text, sequences) = scanner.process(report);

        assert!(text.is_empty());
        assert_eq!(sequences, report.as_bytes());
    }

    #[test]
    fn a_split_working_directory_report_is_joined() {
        let mut scanner = Passthrough::new();

        let (first_text, first) = scanner.process("a\x1b]9;9;\"C:");
        assert_eq!(first_text, "a");
        assert!(first.is_empty());

        let (second_text, second) = scanner.process("\\work\"\x07b");
        assert_eq!(second_text, "b");
        assert_eq!(second, DIRECTORY.as_bytes());
    }

    #[test]
    fn another_osc_is_left_for_the_console() {
        let mut scanner = Passthrough::new();
        let title = "\x1b]0;a title\x07";

        let (text, sequences) = scanner.process(title);

        assert_eq!(text, title);
        assert!(sequences.is_empty());
    }

    #[test]
    fn tmplay_probe_queries_are_forwarded_in_order() {
        let mut scanner = Passthrough::new();
        let probe = "\x1b[?1;1;0S\x1b[14t\x1b[16t\x1b[18t\x1b[c";

        let (text, sequences) = scanner.process(probe);

        assert!(text.is_empty(), "the queries are not console text: {text:?}");
        assert_eq!(sequences, probe.as_bytes());
    }

    #[test]
    fn a_query_split_across_writes_is_forwarded_whole() {
        let mut scanner = Passthrough::new();

        let (first_text, first) = scanner.process("a\x1b[?1;");
        assert_eq!(first_text, "a");
        assert!(first.is_empty());
        assert!(scanner.is_buffering());

        let (second_text, second) = scanner.process("1;0S");
        assert!(second_text.is_empty());
        assert_eq!(second, b"\x1b[?1;1;0S");
    }

    #[test]
    fn a_non_query_csi_stays_console_text() {
        let mut scanner = Passthrough::new();
        let operations = "\x1b[31m\x1b[2J\x1b[8;24;80t\x1b[?25l";

        let (text, sequences) = scanner.process(operations);

        assert_eq!(text, operations);
        assert!(sequences.is_empty());
    }

    #[test]
    fn the_other_capability_queries_are_forwarded() {
        let mut scanner = Passthrough::new();
        let queries = "\x1b[6n\x1b[?25$p\x1b[?u\x1b[>c\x1b[x";

        let (text, sequences) = scanner.process(queries);

        assert!(text.is_empty(), "{text:?}");
        assert_eq!(sequences, queries.as_bytes());
    }
}
