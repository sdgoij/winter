//! URLs in a row of text, for ctrl+click.
//!
//! Detection is deliberately small: a scheme-bearing URL (`https://`,
//! `http://`, `ftps://`, `ftp://`, `file://`, `mailto:`) or a `www.` host. A
//! bare domain (`example.com`) is not detected, because in a terminal it is
//! indistinguishable from a filename or a package name, and a false positive
//! would turn an ordinary ctrl+click into an accident.
//!
//! Rows are addressed in cells, not bytes or characters: a wide character takes
//! two columns, so a [`Link`]'s `start` and `end` are the inclusive cell columns
//! a shell compares with the pointer's cell.
//!
//! A URL that wraps onto the next row is found on neither row. Joining the rows
//! would need the buffer's wrap flags, which a row of text does not carry, and
//! a URL long enough to wrap is rare next to the cost of guessing wrongly.

use types::codepoint_width::char_width;

/// The schemes a URL may start with, longest first so `https://` wins over
/// `http://` and `ftps://` over `ftp://`.
const SCHEMES: [&str; 6] = ["https://", "http://", "ftps://", "ftp://", "file://", "mailto:"];

/// A URL and the cells it covers on one row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    /// The first cell the URL covers, inclusive.
    pub start: i32,
    /// The last cell the URL covers, inclusive.
    pub end: i32,
    /// The URL to open, with `https://` added to a `www.` host.
    pub url: String,
}

impl Link {
    /// Whether `column` is one of the cells this link covers.
    pub const fn contains(&self, column: i32) -> bool {
        self.start <= column && column <= self.end
    }
}

/// Every URL in `text`, left to right.
pub fn links(text: &str) -> Vec<Link> {
    let chars: Vec<char> = text.chars().collect();
    let mut found = Vec::new();
    let mut index = 0;
    while index < chars.len() {
        let Some((prefix, web)) = start_at(&chars, index) else {
            index += 1;
            continue;
        };

        let mut end = index + prefix;
        while end < chars.len() && !terminates(chars[end]) {
            end += 1;
        }
        let end = trim(&chars, index, end);

        // A scheme with nothing after it (`https://` on its own) is not a link.
        if end > index + prefix {
            let first = column(&chars, index);
            let width: i32 = chars[index..end]
                .iter()
                .map(|character| i32::from(char_width(*character)))
                .sum();
            if width > 0 {
                let mut url: String = chars[index..end].iter().collect();
                if web {
                    url.insert_str(0, "https://");
                }
                found.push(Link {
                    start: first,
                    end: first + width - 1,
                    url,
                });
            }
        }
        index = end.max(index + 1);
    }
    found
}

/// The link covering `column`, if one does.
pub fn at(text: &str, column: i32) -> Option<Link> {
    if column < 0 {
        return None;
    }
    links(text).into_iter().find(|link| link.contains(column))
}

/// The prefix length at `index` and whether `https://` must be prepended, or
/// `None` when no link starts here.
fn start_at(chars: &[char], index: usize) -> Option<(usize, bool)> {
    // A URL does not begin in the middle of another word: `xhttps://` is text,
    // while `(https://` and `"https://` are links.
    if index > 0 {
        let before = chars[index - 1];
        if before.is_ascii_alphanumeric() || matches!(before, '.' | '/' | '_' | '-' | ':') {
            return None;
        }
    }

    for scheme in SCHEMES {
        if starts_with(chars, index, scheme) {
            return Some((scheme.chars().count(), false));
        }
    }
    if starts_with(chars, index, "www.") && host_has_dot(chars, index + 4) {
        return Some((4, true));
    }
    None
}

/// Whether `pattern` follows `index`, ignoring ASCII case.
fn starts_with(chars: &[char], index: usize, pattern: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    index + pattern.len() <= chars.len()
        && chars[index..index + pattern.len()]
            .iter()
            .zip(&pattern)
            .all(|(actual, expected)| actual.eq_ignore_ascii_case(expected))
}

/// Whether a `www.` host has another dot before its path, so `www.example.com`
/// is a link and `www.local` is not.
fn host_has_dot(chars: &[char], start: usize) -> bool {
    let mut index = start;
    while index < chars.len() && !terminates(chars[index]) {
        match chars[index] {
            '/' | '?' | '#' | ':' | ')' | ']' | '}' => return false,
            '.' => return true,
            _ => {}
        }
        index += 1;
    }
    false
}

/// Whether `character` ends a URL rather than continuing it.
fn terminates(character: char) -> bool {
    character.is_whitespace() || matches!(character, '"' | '\'' | '`' | '<' | '>' | '|' | '\\')
}

/// Drops the sentence punctuation a URL does not own.
///
/// A closing bracket is kept when it is balanced inside the URL, so a wiki link
/// like `…/Foo_(bar)` survives while the parenthesis in `(https://x)` does not.
fn trim(chars: &[char], start: usize, mut end: usize) -> usize {
    while end > start {
        match chars[end - 1] {
            '.' | ',' | ';' | ':' | '!' | '?' | '"' | '\'' => end -= 1,
            close @ (')' | ']' | '}') => {
                let open = match close {
                    ')' => '(',
                    ']' => '[',
                    _ => '{',
                };
                if unbalanced(chars, start, end, open, close) {
                    end -= 1;
                } else {
                    break;
                }
            }
            _ => break,
        }
    }
    end
}

/// Whether `chars[start..end]` closes `close` more often than it opens `open`.
fn unbalanced(chars: &[char], start: usize, end: usize, open: char, close: char) -> bool {
    let mut depth: i32 = 0;
    for character in &chars[start..end] {
        if *character == open {
            depth += 1;
        } else if *character == close {
            depth -= 1;
        }
    }
    depth < 0
}

/// The cell column `index` starts at.
fn column(chars: &[char], index: usize) -> i32 {
    chars[..index]
        .iter()
        .map(|character| i32::from(char_width(*character)))
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(link: &Link) -> (i32, i32) {
        (link.start, link.end)
    }

    #[test]
    fn a_bare_https_url_is_the_whole_row() {
        let found = links("https://example.com/path");

        assert_eq!(found.len(), 1);
        assert_eq!(span(&found[0]), (0, 23));
        assert_eq!(found[0].url, "https://example.com/path");
    }

    #[test]
    fn a_url_in_a_sentence_starts_at_its_cell() {
        let found = links("see https://example.com now");

        assert_eq!(found.len(), 1);
        assert_eq!(span(&found[0]), (4, 22));
    }

    #[test]
    fn trailing_punctuation_is_not_part_of_the_url() {
        assert_eq!(links("go to https://example.com.")[0].url, "https://example.com");
        assert_eq!(links("(https://example.com)")[0].url, "https://example.com");
        assert_eq!(links("https://example.com, really")[0].url, "https://example.com");
        assert_eq!(links("https://example.com!")[0].url, "https://example.com");
    }

    #[test]
    fn a_balanced_closing_bracket_belongs_to_the_url() {
        let found = links("https://en.wikipedia.org/wiki/Foo_(bar)");

        assert_eq!(found[0].url, "https://en.wikipedia.org/wiki/Foo_(bar)");
    }

    #[test]
    fn a_www_host_gets_a_scheme() {
        let found = links("www.example.com/a?b=c");

        assert_eq!(found.len(), 1);
        assert_eq!(found[0].url, "https://www.example.com/a?b=c");
    }

    #[test]
    fn a_www_word_without_another_dot_is_not_a_link() {
        assert!(links("www.local").is_empty());
        assert!(links("www.foo/bar").is_empty());
    }

    #[test]
    fn other_schemes_are_recognised() {
        assert_eq!(links("ftp://host/file")[0].url, "ftp://host/file");
        assert_eq!(links("file:///tmp/x")[0].url, "file:///tmp/x");
        assert_eq!(links("mailto:a@b.example")[0].url, "mailto:a@b.example");
    }

    #[test]
    fn a_scheme_is_matched_ignoring_case() {
        assert_eq!(links("HTTPS://EXAMPLE.COM")[0].url, "HTTPS://EXAMPLE.COM");
    }

    #[test]
    fn a_scheme_with_nothing_after_it_is_not_a_link() {
        assert!(links("https://").is_empty());
        assert!(links("http:// then text").is_empty());
    }

    #[test]
    fn a_scheme_inside_a_word_is_not_a_link() {
        assert!(links("xhttps://example.com").is_empty());
        assert!(links("a.https://example.com").is_empty());
        assert_eq!(links("(https://example.com)").len(), 1);
    }

    #[test]
    fn two_urls_are_found_in_order() {
        let found = links("https://one.example and https://two.example");

        assert_eq!(found.len(), 2);
        assert_eq!(found[0].url, "https://one.example");
        assert_eq!(found[1].url, "https://two.example");
        assert_eq!(found[1].start, 24);
    }

    #[test]
    fn columns_count_a_wide_character_as_two() {
        let found = links("中 https://a.example");

        assert_eq!(span(&found[0]), (3, 19));
    }

    #[test]
    fn at_finds_only_the_cells_the_url_covers() {
        let row = "say https://example.com!";

        assert_eq!(at(row, 3).map(|link| link.url), None);
        assert_eq!(at(row, 4).map(|link| link.url), Some("https://example.com".to_string()));
        assert_eq!(
            at(row, 22).map(|link| link.url),
            Some("https://example.com".to_string())
        );
        assert_eq!(at(row, 23).map(|link| link.url), None);
        assert_eq!(at(row, -1), None);
    }

    #[test]
    fn text_without_a_url_has_no_links() {
        assert!(links("").is_empty());
        assert!(links("no links here, just 1.2.3.4 and a/b").is_empty());
    }
}
