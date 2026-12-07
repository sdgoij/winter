//! `ConsoleArguments` — the console host's own command line.
//!
//! Ported from `ConsoleArguments.hpp` and `ConsoleArguments.cpp`. The host is
//! started with the console driver's server handle, the conpty streams' handles
//! or the client's command line, depending on how it was launched; this type
//! splits those apart.
//!
//! Handles stay numbers (`usize` for the streams, `u32` for the parsed server
//! and signal values) because this crate is portable. A handle is valid when it
//! is neither zero nor `INVALID_HANDLE_VALUE`, which is what `IsValidHandle`
//! tests upstream.
//!
//! `CommandLineToArgvW` is the one OS call the upstream file makes; the port
//! carries its documented rules so the crate stays portable and testable.

use types::HResult;

/// `--headless`.
const HEADLESS_ARG: &str = "--headless";
/// `--server`.
const SERVER_HANDLE_ARG: &str = "--server";
/// `--signal`.
const SIGNAL_HANDLE_ARG: &str = "--signal";
/// `0x`, the prefix a handle argument must carry.
const HANDLE_PREFIX: &str = "0x";
/// `--`, the explicit client command line.
const CLIENT_COMMANDLINE_ARG: &str = "--";
/// `-ForceV1`.
const FORCE_V1_ARG: &str = "-ForceV1";
/// `-ForceNoHandoff`.
const FORCE_NO_HANDOFF_ARG: &str = "-ForceNoHandoff";
/// `\??\`, the NT path leader skipped for historical reasons.
const FILEPATH_LEADER_PREFIX: &str = "\\??\\";
/// `--width`.
const WIDTH_ARG: &str = "--width";
/// `--height`.
const HEIGHT_ARG: &str = "--height";
/// `--inheritcursor`.
const INHERIT_CURSOR_ARG: &str = "--inheritcursor";
/// `--feature`.
const FEATURE_ARG: &str = "--feature";
/// `pty`, the one feature this build recognizes.
const FEATURE_PTY_ARG: &str = "pty";
/// `-Embedding`, the COM server launch.
const COM_SERVER_ARG: &str = "-Embedding";
/// `--textMeasurement`.
const TEXT_MEASUREMENT_ARG: &str = "--textMeasurement";
/// `--ambiguousIsWide`.
const AMBIGUOUS_IS_WIDE_ARG: &str = "--ambiguousIsWide";

/// `INVALID_HANDLE_VALUE`.
const INVALID_HANDLE_VALUE: usize = usize::MAX;

/// `IsValidHandle`: non-zero and not the invalid sentinel.
const fn is_valid_handle(handle: usize) -> bool {
    handle != 0 && handle != INVALID_HANDLE_VALUE
}

/// The host's parsed launch arguments.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConsoleArguments {
    commandline: String,
    client_commandline: String,
    vt_in_handle: usize,
    vt_out_handle: usize,
    text_measurement: String,
    ambiguous_is_wide: bool,
    force_no_handoff: bool,
    force_v1: bool,
    headless: bool,
    width: i16,
    height: i16,
    run_as_com_server: bool,
    create_server_handle: bool,
    server_handle: u32,
    signal_handle: u32,
    inherit_cursor: bool,
}

impl ConsoleArguments {
    /// `ConsoleArguments(commandline, hStdIn, hStdOut)`.
    pub fn new(commandline: impl Into<String>, vt_in_handle: usize, vt_out_handle: usize) -> Self {
        Self {
            commandline: commandline.into(),
            vt_in_handle,
            vt_out_handle,
            // Upstream's member initializer: without a `--server`/`0xN`
            // argument the host creates the server handle itself.
            create_server_handle: true,
            ..Self::default()
        }
    }

    /// `ParseCommandline`. An empty command line succeeds and changes nothing.
    pub fn parse_commandline(&mut self) -> HResult {
        if self.commandline.is_empty() {
            return HResult::S_OK;
        }

        let mut args = command_line_to_argv(&self.commandline);
        // Upstream starts at argv[1]: the program's own path is skipped.
        if !args.is_empty() {
            args.remove(0);
        }

        let mut result = HResult::S_OK;
        while !args.is_empty() {
            // Every branch consumes the token at the front, and none steps an
            // index, so the token under inspection is always the first one.
            let index = 0;
            let argument = args[index].clone();

            let status = if argument.starts_with(HANDLE_PREFIX) || argument == SERVER_HANDLE_ARG {
                // Accepted two ways: `--server 0x4` and the legacy `0x4`.
                let mut text = argument.clone();
                let mut outcome = if argument == SERVER_HANDLE_ARG {
                    match take_argument_value(&mut args, index) {
                        Ok(value) => {
                            text = value;
                            HResult::S_OK
                        }
                        Err(error) => error,
                    }
                } else {
                    args.remove(index);
                    HResult::S_OK
                };

                if outcome.is_success() {
                    outcome = parse_handle_argument(&text, &mut self.server_handle);
                    if outcome.is_success() {
                        self.create_server_handle = false;
                    }
                }
                outcome
            } else if argument == SIGNAL_HANDLE_ARG {
                match take_argument_value(&mut args, index) {
                    Ok(text) => parse_handle_argument(&text, &mut self.signal_handle),
                    Err(error) => error,
                }
            } else if argument == FORCE_V1_ARG {
                self.force_v1 = true;
                args.remove(index);
                HResult::S_OK
            } else if argument == FORCE_NO_HANDOFF_ARG {
                self.force_no_handoff = true;
                args.remove(index);
                HResult::S_OK
            } else if argument == COM_SERVER_ARG {
                self.run_as_com_server = true;
                args.remove(index);
                HResult::S_OK
            } else if argument.starts_with(FILEPATH_LEADER_PREFIX) {
                // The beginning of the command line, skipped for historical
                // reasons.
                args.remove(index);
                HResult::S_OK
            } else if argument == WIDTH_ARG {
                match take_argument_value(&mut args, index) {
                    Ok(text) => match parse_short(&text) {
                        Some(value) => {
                            self.width = value;
                            HResult::S_OK
                        }
                        None => HResult::E_INVALIDARG,
                    },
                    Err(error) => error,
                }
            } else if argument == HEIGHT_ARG {
                match take_argument_value(&mut args, index) {
                    Ok(text) => match parse_short(&text) {
                        Some(value) => {
                            self.height = value;
                            HResult::S_OK
                        }
                        None => HResult::E_INVALIDARG,
                    },
                    Err(error) => error,
                }
            } else if argument == FEATURE_ARG {
                handle_feature_value(&mut args, index)
            } else if argument == HEADLESS_ARG {
                self.headless = true;
                args.remove(index);
                HResult::S_OK
            } else if argument == INHERIT_CURSOR_ARG {
                self.inherit_cursor = true;
                args.remove(index);
                HResult::S_OK
            } else if argument == TEXT_MEASUREMENT_ARG {
                match take_argument_value(&mut args, index) {
                    Ok(text) => {
                        self.text_measurement = text;
                        HResult::S_OK
                    }
                    Err(error) => error,
                }
            } else if argument == AMBIGUOUS_IS_WIDE_ARG {
                self.ambiguous_is_wide = true;
                args.remove(index);
                HResult::S_OK
            } else if argument == CLIENT_COMMANDLINE_ARG {
                // Everything after this is the client's command line.
                result = self.take_client_commandline(&mut args, index, true);
                break;
            } else {
                // Anything else starts the client's command line.
                result = self.take_client_commandline(&mut args, index, false);
                break;
            };

            result = status;
            if !result.is_success() {
                break;
            }
        }

        // Upstream's `FAIL_FAST_IF(!args.empty())` on success: a successful
        // parse consumed every token.
        debug_assert!(!result.is_success() || args.is_empty());

        result
    }

    /// `_GetClientCommandline`: the remaining tokens, escaped and joined.
    fn take_client_commandline(&mut self, args: &mut Vec<String>, index: usize, skip_first: bool) -> HResult {
        if skip_first {
            debug_assert_eq!(args[index], CLIENT_COMMANDLINE_ARG);
            args.remove(index);
        }

        self.client_commandline.clear();
        for (position, argument) in args.iter().enumerate().skip(index) {
            if position > index {
                self.client_commandline.push(' ');
            }
            self.client_commandline.push_str(&escape_argument(argument));
        }
        args.drain(index..);

        HResult::S_OK
    }

    /// `HasVtHandles`: both conpty stream handles are usable.
    pub const fn has_vt_handles(&self) -> bool {
        is_valid_handle(self.vt_in_handle) && is_valid_handle(self.vt_out_handle)
    }

    /// `InConptyMode`: at least one conpty handle, or a signal handle.
    pub const fn in_conpty_mode(&self) -> bool {
        is_valid_handle(self.vt_in_handle) || is_valid_handle(self.vt_out_handle) || self.has_signal_handle()
    }

    /// `IsHeadless`.
    pub const fn is_headless(&self) -> bool {
        self.headless
    }

    /// `ShouldCreateServerHandle`.
    pub const fn should_create_server_handle(&self) -> bool {
        self.create_server_handle
    }

    /// `ShouldRunAsComServer`.
    pub const fn should_run_as_com_server(&self) -> bool {
        self.run_as_com_server
    }

    /// `GetServerHandle`.
    pub const fn server_handle(&self) -> usize {
        self.server_handle as usize
    }

    /// `GetVtInHandle`.
    pub const fn vt_in_handle(&self) -> usize {
        self.vt_in_handle
    }

    /// `GetVtOutHandle`.
    pub const fn vt_out_handle(&self) -> usize {
        self.vt_out_handle
    }

    /// `HasSignalHandle`.
    pub const fn has_signal_handle(&self) -> bool {
        self.signal_handle != 0
    }

    /// `GetSignalHandle`.
    pub const fn signal_handle(&self) -> usize {
        self.signal_handle as usize
    }

    /// `GetOriginalCommandLine`.
    pub fn original_command_line(&self) -> &str {
        &self.commandline
    }

    /// `GetClientCommandline`.
    pub fn client_commandline(&self) -> &str {
        &self.client_commandline
    }

    /// `GetTextMeasurement`.
    pub fn text_measurement(&self) -> &str {
        &self.text_measurement
    }

    /// `GetAmbiguousIsWide`.
    pub const fn ambiguous_is_wide(&self) -> bool {
        self.ambiguous_is_wide
    }

    /// `GetForceV1`.
    pub const fn force_v1(&self) -> bool {
        self.force_v1
    }

    /// `GetForceNoHandoff`.
    pub const fn force_no_handoff(&self) -> bool {
        self.force_no_handoff
    }

    /// `GetWidth`.
    pub const fn width(&self) -> i16 {
        self.width
    }

    /// `GetHeight`.
    pub const fn height(&self) -> i16 {
        self.height
    }

    /// Sets the initial window size, as `--width`/`--height` would.
    ///
    /// A pty host creates its console before the client connects, so the size
    /// the pty was asked for has to reach the console through the launch
    /// arguments: the client's own startup information would otherwise name its
    /// default, and the first paint would exceed the terminal's window.
    pub fn set_size(&mut self, width: i16, height: i16) {
        self.width = width;
        self.height = height;
    }

    /// `GetInheritCursor`.
    pub const fn inherit_cursor(&self) -> bool {
        self.inherit_cursor
    }
}

/// `s_GetArgumentValue`: the value after the flag at `index`. Both tokens are
/// removed, leaving `index` pointing at the next one.
fn take_argument_value(args: &mut Vec<String>, index: usize) -> Result<String, HResult> {
    if index + 1 >= args.len() {
        return Err(HResult::E_INVALIDARG);
    }

    args.remove(index);
    let value = args[index].clone();
    args.remove(index);

    Ok(value)
}

/// `s_HandleFeatureValue`: `--feature pty` is the only feature understood; an
/// unknown value and a missing value both fail.
fn handle_feature_value(args: &mut Vec<String>, index: usize) -> HResult {
    if index + 1 >= args.len() {
        return HResult::E_INVALIDARG;
    }

    args.remove(index);
    let value = &args[index];
    let result = if value == FEATURE_PTY_ARG {
        HResult::S_OK
    } else {
        HResult::E_INVALIDARG
    };
    args.remove(index);

    result
}

/// `s_ParseHandleArg`: an `0x`-prefixed hexadecimal value, parsed once.
fn parse_handle_argument(text: &str, current: &mut u32) -> HResult {
    if !text.starts_with(HANDLE_PREFIX) {
        return HResult::E_INVALIDARG;
    }
    if *current != 0 {
        return HResult::E_INVALIDARG;
    }

    // `wcstoul(.., 16)` reads the digits and stops at the first other character.
    let digits: String = text[HANDLE_PREFIX.len()..]
        .chars()
        .take_while(|character| character.is_ascii_hexdigit())
        .collect();
    let value = u32::from_str_radix(&digits, 16).unwrap_or(0);
    if value == 0 {
        return HResult::E_INVALIDARG;
    }

    *current = value;
    HResult::S_OK
}

/// `std::stoi` as the height and width arguments use it: leading whitespace and
/// a sign are accepted, trailing characters are not, and anything above
/// `SHORT_MAX` fails.
fn parse_short(text: &str) -> Option<i16> {
    let characters: Vec<char> = text.chars().collect();
    let mut position = 0;
    while position < characters.len() && characters[position].is_ascii_whitespace() {
        position += 1;
    }

    let start = position;
    if position < characters.len() && (characters[position] == '+' || characters[position] == '-') {
        position += 1;
    }
    let digits_start = position;
    while position < characters.len() && characters[position].is_ascii_digit() {
        position += 1;
    }
    if position == digits_start {
        return None;
    }

    let number: i64 = characters[start..position].iter().collect::<String>().parse().ok()?;
    if number > i64::from(i32::MAX) || number < i64::from(i32::MIN) {
        return None;
    }
    let value = number as i32;

    // Upstream's checks: the whole token must be the number, and the value must
    // fit a short's upper bound (a large negative value wraps, as it does there).
    if value > i32::from(i16::MAX) || position != characters.len() {
        return None;
    }

    Some(value as i16)
}

/// `EscapeArgument`: the inverse of the tokenizer below, used to rebuild the
/// client's command line.
fn escape_argument(argument: &str) -> String {
    if argument.is_empty() {
        return "\"\"".to_string();
    }

    let length = argument.chars().count();
    let mut needed = length;
    let mut has_space = false;
    for character in argument.chars() {
        match character {
            '"' | '\\' => needed += 1,
            ' ' | '\t' => has_space = true,
            _ => {}
        }
    }
    if has_space {
        needed += 2;
    }
    if needed == length {
        return argument.to_string();
    }

    let mut buffer = String::new();
    if has_space {
        buffer.push('"');
    }

    let mut slashes = 0;
    for character in argument.chars() {
        match character {
            '\\' => {
                slashes += 1;
                buffer.push('\\');
            }
            '"' => {
                while slashes > 0 {
                    buffer.push('\\');
                    slashes -= 1;
                }
                buffer.push('\\');
                buffer.push('"');
            }
            _ => {
                slashes = 0;
                buffer.push(character);
            }
        }
    }

    if has_space {
        while slashes > 0 {
            buffer.push('\\');
            slashes -= 1;
        }
        buffer.push('"');
    }

    buffer
}

/// `CommandLineToArgvW`, the documented post-2008 rules: whitespace separates
/// arguments, a quoted run is one argument, and a quote preceded by `2n`
/// backslashes is literal with `n` backslashes. `argv[0]` is special: if the
/// command line starts with a quote, the program name runs to the next quote.
fn command_line_to_argv(commandline: &str) -> Vec<String> {
    let characters: Vec<char> = commandline.chars().collect();
    let length = characters.len();
    let mut arguments = Vec::new();
    if length == 0 {
        return arguments;
    }

    let mut position = 0;
    let mut program = String::new();
    if characters[0] == '"' {
        position = 1;
        while position < length && characters[position] != '"' {
            program.push(characters[position]);
            position += 1;
        }
        if position < length {
            position += 1;
        }
    } else {
        while position < length && !matches!(characters[position], ' ' | '\t') {
            program.push(characters[position]);
            position += 1;
        }
    }
    arguments.push(program);

    loop {
        while position < length && matches!(characters[position], ' ' | '\t') {
            position += 1;
        }
        if position >= length {
            break;
        }

        let mut argument = String::new();
        let mut in_quotes = false;
        while position < length {
            let character = characters[position];

            if character == '\\' {
                let mut slashes = 0;
                while position < length && characters[position] == '\\' {
                    slashes += 1;
                    position += 1;
                }

                if position < length && characters[position] == '"' {
                    for _ in 0..slashes / 2 {
                        argument.push('\\');
                    }
                    if slashes % 2 == 1 {
                        argument.push('"');
                        position += 1;
                    }
                    // An even run leaves the quote for the next iteration, which
                    // toggles the quoted state as usual.
                } else {
                    for _ in 0..slashes {
                        argument.push('\\');
                    }
                }
                continue;
            }

            if character == '"' {
                in_quotes = !in_quotes;
                position += 1;
                continue;
            }

            if !in_quotes && matches!(character, ' ' | '\t') {
                break;
            }

            argument.push(character);
            position += 1;
        }

        arguments.push(argument);
    }

    arguments
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(commandline: &str) -> ConsoleArguments {
        let mut arguments = ConsoleArguments::new(commandline, 0, 0);
        assert_eq!(arguments.parse_commandline(), HResult::S_OK);
        arguments
    }

    #[test]
    fn the_program_name_is_dropped_and_the_client_line_follows() {
        assert_eq!(
            parsed("conhost.exe --headless this is the commandline").client_commandline(),
            "this is the commandline"
        );
    }

    #[test]
    fn a_quoted_client_line_keeps_its_quotes() {
        assert_eq!(
            parsed("conhost.exe \"this is the commandline\"").client_commandline(),
            "\"this is the commandline\""
        );
        assert_eq!(
            parsed("conhost.exe --headless \"--vtmode bar this is the commandline\"").client_commandline(),
            "\"--vtmode bar this is the commandline\""
        );
    }

    #[test]
    fn spaces_and_tabs_both_separate() {
        assert_eq!(
            parsed("conhost.exe --headless   --server    0x4       this      is the    commandline")
                .client_commandline(),
            "this is the commandline"
        );
        assert_eq!(
            parsed("conhost.exe --headless\tthis\tis\tthe\tcommandline").client_commandline(),
            "this is the commandline"
        );
    }

    #[test]
    fn backslashes_do_not_escape_spaces() {
        assert_eq!(
            parsed("conhost.exe --headless\\ foo\\ --outpipe\\ bar\\ this\\ is\\ the\\ commandline")
                .client_commandline(),
            "--headless\\ foo\\ --outpipe\\ bar\\ this\\ is\\ the\\ commandline"
        );
    }

    #[test]
    fn the_explicit_and_implicit_client_lines_agree() {
        assert_eq!(parsed("conhost.exe -- foo").client_commandline(), "foo");
        assert_eq!(parsed("conhost.exe foo").client_commandline(), "foo");
        assert_eq!(parsed("conhost.exe foo -- bar").client_commandline(), "foo -- bar");
        assert_eq!(
            parsed("conhost.exe console --vtmode foo foo -- bar").client_commandline(),
            "console --vtmode foo foo -- bar"
        );
        assert_eq!(
            parsed("conhost.exe -- --outpipe foo bar").client_commandline(),
            "--outpipe foo bar"
        );
    }

    #[test]
    fn a_bare_separator_is_an_empty_client_line() {
        assert_eq!(parsed("conhost.exe --").client_commandline(), "");
        assert_eq!(parsed("conhost.exe").client_commandline(), "");
    }

    #[test]
    fn the_legacy_and_parameterized_server_handle_agree() {
        for commandline in ["conhost.exe 0x4", "conhost.exe --server 0x4"] {
            let arguments = parsed(commandline);
            assert_eq!(arguments.server_handle(), 4, "{commandline}");
            assert!(!arguments.should_create_server_handle(), "{commandline}");
        }
    }

    #[test]
    fn a_second_server_handle_is_invalid() {
        for commandline in ["conhost.exe 0x4 0x8", "conhost.exe --server 0x4 --server 0x8"] {
            let mut arguments = ConsoleArguments::new(commandline, 0, 0);
            assert_eq!(arguments.parse_commandline(), HResult::E_INVALIDARG, "{commandline}");
        }
    }

    #[test]
    fn a_server_handle_without_a_value_is_invalid() {
        let mut arguments = ConsoleArguments::new("conhost.exe --server", 0, 0);

        assert_eq!(arguments.parse_commandline(), HResult::E_INVALIDARG);
    }

    #[test]
    fn the_switches_parse_alone_and_together() {
        assert!(parsed("conhost.exe -ForceV1").force_v1());
        assert!(parsed("conhost.exe 0x4 -ForceV1").force_v1());
        assert!(parsed("conhost.exe -ForceNoHandoff").force_no_handoff());
        assert!(parsed("conhost.exe 0x4 -ForceNoHandoff").force_no_handoff());
        assert!(parsed("conhost.exe -Embedding").should_run_as_com_server());
        assert!(parsed("conhost.exe --inheritcursor").inherit_cursor());
        assert!(parsed("conhost.exe --headless").is_headless());
        assert!(parsed("conhost.exe --ambiguousIsWide").ambiguous_is_wide());
    }

    #[test]
    fn a_force_v1_launch_still_creates_the_server_handle() {
        assert!(parsed("conhost.exe -ForceV1").should_create_server_handle());
    }

    #[test]
    fn a_path_leader_is_skipped() {
        let arguments = parsed("conhost.exe \\??\\C:\\Temp\\conhost.exe");

        assert_eq!(arguments.client_commandline(), "");
    }

    #[test]
    fn the_signal_handle_parses() {
        let arguments = parsed("conhost.exe --signal 0x8");

        assert!(arguments.has_signal_handle());
        assert_eq!(arguments.signal_handle(), 8);
        assert!(arguments.in_conpty_mode());
    }

    #[test]
    fn the_signal_handle_must_be_hexadecimal() {
        let mut arguments = ConsoleArguments::new("conhost.exe --signal 8", 0, 0);

        assert_eq!(arguments.parse_commandline(), HResult::E_INVALIDARG);
    }

    #[test]
    fn the_size_arguments_parse() {
        let arguments = parsed("conhost.exe --width 80 --height 25");

        assert_eq!(arguments.width(), 80);
        assert_eq!(arguments.height(), 25);
    }

    #[test]
    fn a_negative_height_parses() {
        assert_eq!(parsed("conhost.exe --height -5").height(), -5);
    }

    #[test]
    fn a_size_that_is_not_a_whole_number_is_invalid() {
        for commandline in [
            "conhost.exe --width 8foo",
            "conhost.exe --width foo",
            "conhost.exe --width 40000",
        ] {
            let mut arguments = ConsoleArguments::new(commandline, 0, 0);
            assert_eq!(arguments.parse_commandline(), HResult::E_INVALIDARG, "{commandline}");
        }
    }

    #[test]
    fn the_pty_feature_parses_and_an_unknown_one_does_not() {
        assert_eq!(parsed("conhost.exe --feature pty").client_commandline(), "");

        let mut arguments = ConsoleArguments::new("conhost.exe --feature other", 0, 0);
        assert_eq!(arguments.parse_commandline(), HResult::E_INVALIDARG);
    }

    #[test]
    fn the_text_measurement_and_ambiguous_switch_parse() {
        let arguments = parsed("conhost.exe --textMeasurement 1.25 --ambiguousIsWide");

        assert_eq!(arguments.text_measurement(), "1.25");
        assert!(arguments.ambiguous_is_wide());
    }

    #[test]
    fn the_stream_handles_decide_conpty_mode() {
        assert!(ConsoleArguments::new("", 4, 8).has_vt_handles());
        assert!(ConsoleArguments::new("", 4, 8).in_conpty_mode());
        assert!(!ConsoleArguments::new("", 0, 0).has_vt_handles());
        assert!(!ConsoleArguments::new("", 0, 0).in_conpty_mode());
        assert!(!ConsoleArguments::new("", INVALID_HANDLE_VALUE, 8).has_vt_handles());
        assert!(ConsoleArguments::new("", INVALID_HANDLE_VALUE, 8).in_conpty_mode());
    }

    #[test]
    fn an_empty_command_line_changes_nothing() {
        let mut arguments = ConsoleArguments::new("", 0, 0);

        assert_eq!(arguments.parse_commandline(), HResult::S_OK);
        assert_eq!(arguments.client_commandline(), "");
        assert!(arguments.should_create_server_handle());
    }

    #[test]
    fn the_tokenizer_reads_quoted_and_escaped_arguments() {
        assert_eq!(
            command_line_to_argv("program \"two words\" plain"),
            vec!["program", "two words", "plain"]
        );
        assert_eq!(
            command_line_to_argv("program \"a\\\"b\" c"),
            vec!["program", "a\"b", "c"]
        );
        assert_eq!(
            command_line_to_argv("program a\\\\\"b\" c"),
            vec!["program", "a\\b", "c"]
        );
        assert_eq!(command_line_to_argv("program a\\\\b"), vec!["program", "a\\\\b"]);
        assert_eq!(
            command_line_to_argv("\"program path\" arg"),
            vec!["program path", "arg"]
        );
    }

    #[test]
    fn an_empty_argument_escapes_to_a_pair_of_quotes() {
        assert_eq!(escape_argument(""), "\"\"");
        assert_eq!(escape_argument("plain"), "plain");
        assert_eq!(escape_argument("two words"), "\"two words\"");
        assert_eq!(escape_argument("a\"b"), "a\\\"b");
    }
}
