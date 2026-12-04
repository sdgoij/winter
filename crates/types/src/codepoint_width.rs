//! `codepoint_width` — Unicode character width detection for terminal rendering.
//!
//! Ported from CodepointWidthDetector and GlyphWidth in the Windows Terminal C++ codebase.

use core::sync::atomic::{AtomicBool, Ordering};

/// Whether East Asian Ambiguous characters occupy two columns.
///
/// conhost's `CodepointWidthDetector` is a singleton configured once from the
/// `--ambiguousIsWide` launch flag; the port mirrors that with a process-wide
/// flag read by `codepoint_width`.
static AMBIGUOUS_IS_WIDE: AtomicBool = AtomicBool::new(false);

/// Sets whether East Asian Ambiguous characters are wide, as
/// `--ambiguousIsWide` does.
pub fn set_ambiguous_is_wide(wide: bool) {
    AMBIGUOUS_IS_WIDE.store(wide, Ordering::Relaxed);
}

/// Returns whether East Asian Ambiguous characters are treated as wide.
pub fn ambiguous_is_wide() -> bool {
    AMBIGUOUS_IS_WIDE.load(Ordering::Relaxed)
}

/// Returns the display width of a Unicode scalar value (code point).
///
/// Terminal characters typically have a width of 0 (non-spacing marks),
/// 1 (most Latin, CJK, etc.), or 2 (some CJK and emoji characters).
///
/// Uses the unicode-width algorithm as a reference:
/// - Control characters, combining marks: width 0
/// - Most Latin, Greek, Cyrillic, Arabic: width 1
/// - Most CJK, Korean, Japanese: width 2
/// - Certain emoji: width 0, 1, or 2
///
/// East Asian Ambiguous characters are width 1 unless [`set_ambiguous_is_wide`]
/// has been called, in which case they widen to 2.
#[inline]
pub fn codepoint_width(cp: u32) -> u8 {
    codepoint_width_with(cp, ambiguous_is_wide())
}

/// Returns the display width of `cp`, treating East Asian Ambiguous characters
/// as wide when `ambiguous_is_wide` is set.
#[inline]
pub fn codepoint_width_with(cp: u32, ambiguous_is_wide: bool) -> u8 {
    let width = narrow_width(cp);
    if ambiguous_is_wide && width == 1 && is_east_asian_ambiguous(cp) {
        2
    } else {
        width
    }
}

/// The width before the ambiguous setting is applied.
fn narrow_width(cp: u32) -> u8 {
    // The overwhelming majority of terminal output is ASCII; keep it out of
    // the range match below.
    if cp < 0x20 {
        return 0;
    }
    if cp < 0x7F {
        return 1;
    }

    match cp {
        // CJK Unified Ideographs and extensions
        0x1100..=0x115F |   // Hangul Jamo
        0x2E80..=0x2EFF |   // CJK Radicals Supplement
        0x2F00..=0x2FDF |   // Kangxi Radicals
        0x3000..=0x303F |   // CJK Symbols and Punctuation (includes fullwidth)
        0x3040..=0x309F |   // Hiragana
        0x30A0..=0x30FF |   // Katakana
        0x3100..=0x312F |   // Bopomofo
        0x3130..=0x318F |   // Hangul Compatibility Jamo
        0x3190..=0x319F |   // Ideographic Description Characters
        0x31A0..=0x31BF |   // Bopomofo Extended
        0x3200..=0x32FF |   // Enclosed CJK Letters and Months
        0x3300..=0x33FF |   // CJK Compatibility
        0x3400..=0x4DBF |   // CJK Unified Ideographs Extension A
        0x4E00..=0x9FFF |   // CJK Unified Ideographs
        0xF900..=0xFAFF |   // CJK Compatibility Ideographs
        0x20000..=0x2FFFF => // CJK Unified Ideographs Extension B
        2,

        // Halfwidth Katakana (fullwidth variants)
        0xFF00..=0xFF60 => 2,

        // Other wide characters
        0x1100..=0x11FF |   // Hangul Jamo (repeated for clarity)
        0xA000..=0xA48F |   // Yi Syllables
        0xAC00..=0xD7AF |   // Hangul Syllables
        0x1F000..=0x1F02F | // Mahjong Tiles
        0x1F200..=0x1F2FF | // Enclosed Ideographic Supplement
        0x1F300..=0x1F64F | // Misc Symbols and Pictographs, Emoticons
        0x1F680..=0x1F6FF | // Transport and Map Symbols
        0x1F900..=0x1F9FF | // Supplemental Symbols and Pictographs
        0x1FA70..=0x1FAFF | // Symbols and Pictographs Extended-A
        0xF0000..=0xFFFFF => 2,

        // Combining marks and zero-width characters
        0x0300..=0x036F |   // Combining Diacritical Marks
        0x1AB0..=0x1AFF |   // Combining Diacritical Marks Extended
        0x1DC0..=0x1DFF |   // Combining Diacritical Marks Supplement
        0x20D0..=0x20FF |   // Combining Diacritical Marks for Symbols
        0xFE00..=0xFE0F |   // Variation Selectors
        0xE0100..=0xE01EF => 0, // Variation Selectors Supplement

        // Control characters and space
        0x0000..=0x001F |   // C0 Controls
        0x007F..=0x009F |   // C1 Controls
        0x200B..=0x200F |   // Zero-width spaces
        0x2028..=0x202F |   // Directional formatting
        0x2060..=0x206F => 0,

        // Most other characters are width 1
        _ => 1,
    }
}

/// Returns the display width of a `char`.
pub fn char_width(c: char) -> u8 {
    codepoint_width(c as u32)
}

/// Whether `cp` has Unicode East Asian Width property `Ambiguous`.
///
/// The table is the ranges that appear in terminal output: Latin-1 symbols,
/// Greek and Cyrillic, punctuation, arrows and mathematical operators, and the
/// box-drawing, block and geometric-shape blocks. A codepoint already measured
/// as wide or zero here is never reached, because only width-1 codepoints are
/// widened.
fn is_east_asian_ambiguous(cp: u32) -> bool {
    matches!(cp,
        0x00A1 | 0x00A4 | 0x00A7..=0x00A8 | 0x00AA | 0x00AD..=0x00AE
            | 0x00B0..=0x00B4 | 0x00B6..=0x00BA | 0x00BC..=0x00BF | 0x00C6
            | 0x00D0 | 0x00D7..=0x00D8 | 0x00DE..=0x00E1 | 0x00E6
            | 0x00E8..=0x00EA | 0x00EC..=0x00ED | 0x00F0 | 0x00F2..=0x00F3
            | 0x00F7..=0x00FA | 0x00FC | 0x00FE
            | 0x0391..=0x03A1 | 0x03A3..=0x03A9 | 0x03B1..=0x03C1 | 0x03C3..=0x03C9
            | 0x0401 | 0x0410..=0x044F | 0x0451
            | 0x2010 | 0x2013..=0x2016 | 0x2018..=0x2019 | 0x201C..=0x201D
            | 0x2020..=0x2022 | 0x2024..=0x2027 | 0x2030 | 0x2032..=0x2033
            | 0x2035 | 0x203B | 0x203E | 0x20AC
            | 0x2103 | 0x2105 | 0x2109 | 0x2113 | 0x2116 | 0x2121..=0x2122
            | 0x2126 | 0x212B | 0x2153..=0x2154 | 0x215B..=0x215E
            | 0x2160..=0x216B | 0x2170..=0x2179 | 0x2189
            | 0x2190..=0x2199 | 0x21D2 | 0x21D4 | 0x21E7
            | 0x2200 | 0x2202..=0x2203 | 0x2207..=0x2208 | 0x220B | 0x220F
            | 0x2211 | 0x2215 | 0x221A | 0x221D..=0x2220 | 0x2223 | 0x2225
            | 0x2227..=0x222C | 0x222E | 0x2234..=0x2237 | 0x223C..=0x223D
            | 0x2248 | 0x224C | 0x2252 | 0x2260..=0x2261 | 0x2264..=0x2267
            | 0x226A..=0x226B | 0x226E..=0x226F | 0x2282..=0x2283
            | 0x2286..=0x2287 | 0x2295 | 0x2299 | 0x22A5 | 0x22BF
            | 0x2460..=0x24E9 | 0x24EB..=0x254B | 0x2550..=0x2573
            | 0x2580..=0x258F | 0x2592..=0x2595 | 0x25A0..=0x25A1
            | 0x25A3..=0x25A9 | 0x25B2..=0x25B3 | 0x25B6..=0x25B7
            | 0x25BC..=0x25BD | 0x25C0..=0x25C1 | 0x25C6..=0x25C8 | 0x25CB
            | 0x25CE..=0x25D1 | 0x25E2..=0x25E5 | 0x25EF
            | 0x2605..=0x2606 | 0x2609 | 0x260E..=0x260F | 0x2614..=0x2615
            | 0x261C | 0x261E | 0x2640 | 0x2642 | 0x2660..=0x2661
            | 0x2663..=0x2665 | 0x2667..=0x266A | 0x266C..=0x266D | 0x266F
            | 0x273D | 0x2776..=0x277F
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_ascii_width() {
        assert_eq!(codepoint_width('A' as u32), 1);
        assert_eq!(codepoint_width('a' as u32), 1);
        assert_eq!(codepoint_width('0' as u32), 1);
        assert_eq!(codepoint_width(' ' as u32), 1);
    }

    #[test]
    fn test_cjk_width() {
        assert_eq!(codepoint_width('中' as u32), 2);
        assert_eq!(codepoint_width('日' as u32), 2);
        assert_eq!(codepoint_width('あ' as u32), 2);
    }

    #[test]
    fn test_combining_mark_width() {
        // Combining acute accent
        assert_eq!(codepoint_width(0x0301), 0);
    }

    #[test]
    fn test_control_width() {
        assert_eq!(codepoint_width(0x0000), 0);
        assert_eq!(codepoint_width(0x001F), 0);
        assert_eq!(codepoint_width(0x007F), 0);
        assert_eq!(codepoint_width(0x007E), 1);
    }

    #[test]
    fn test_emoji_width() {
        // Pictographic emoji present as double width; the whole plane used to
        // be listed as zero width, which drew every emoji in one cell.
        assert_eq!(codepoint_width('🙂' as u32), 2);
        assert_eq!(codepoint_width('🚀' as u32), 2);
        assert_eq!(codepoint_width('🌍' as u32), 2);
        // Variation selectors still have no width of their own.
        assert_eq!(codepoint_width(0xFE0F), 0);
    }

    #[test]
    fn test_char_width() {
        assert_eq!(char_width('A'), 1);
        assert_eq!(char_width('中'), 2);
    }

    #[test]
    fn ambiguous_characters_widen_only_when_asked() {
        // Greek alpha, box drawing and an arrow are East Asian Ambiguous.
        for cp in ['α' as u32, '─' as u32, '→' as u32, '¡' as u32] {
            assert_eq!(codepoint_width_with(cp, false), 1, "U+{cp:04X} is narrow by default");
            assert_eq!(
                codepoint_width_with(cp, true),
                2,
                "U+{cp:04X} is wide when ambiguous is wide"
            );
        }

        // Unambiguous characters keep their width either way.
        assert_eq!(codepoint_width_with('A' as u32, true), 1);
        assert_eq!(codepoint_width_with('中' as u32, true), 2);
        assert_eq!(codepoint_width_with(0x0301, true), 0);
    }
}

#[cfg(test)]
mod proptests {
    use proptest::prelude::*;

    use super::*;

    /// Well-known codepoints from the unicode-width crate for testing.
    /// Each tuple is (codepoint, expected width).
    const UNICODE_WIDTH_SAMPLES: &[(u32, u8)] = &[
        // ASCII
        (0x0041, 1), // 'A'
        (0x0061, 1), // 'a'
        (0x0030, 1), // '0'
        (0x0020, 1), // ' '
        // CJK
        (0x4E2D, 2), // '中'
        (0x65E5, 2), // '日'
        (0x3042, 2), // 'あ'
        (0x30A1, 2), // 'ア'
        // Hangul
        (0xAC00, 2), // '가'
        // Combining marks (width 0)
        (0x0301, 0), // Combining acute accent
        (0x0300, 0), // Combining grave accent
        // Control characters (width 0)
        (0x0000, 0), // NUL
        (0x001F, 0), // Unit separator
        (0x007F, 0), // DEL
        // Zero-width spaces (width 0)
        (0x200B, 0), // Zero-width space
        (0x200C, 0), // Zero-width non-joiner
        // Other wide characters
        (0xFF41, 2), // Fullwidth 'A'
        (0xFF01, 2), // Fullwidth '！'
        // Latin extended (width 1)
        (0x00E9, 1), // 'é'
        (0x00DF, 1), // 'ß'
        // Greek (width 1)
        (0x0391, 1), // 'Α'
        (0x03B1, 1), // 'α'
        // Cyrillic (width 1)
        (0x0410, 1), // 'А'
        (0x0430, 1), // 'а'
    ];

    #[test]
    fn test_matches_unicode_width_samples() {
        // Test against known unicode-width crate reference values
        for &(cp, expected) in UNICODE_WIDTH_SAMPLES {
            assert_eq!(
                codepoint_width(cp),
                expected,
                "codepoint U+{:04X} should have width {}, got {}",
                cp,
                expected,
                codepoint_width(cp)
            );
        }
    }

    proptest! {
        #[test]
        fn test_width_is_valid(cp in any::<u32>()) {
            // Width should always be 0, 1, or 2
            let w = codepoint_width(cp);
            prop_assert!(w == 0 || w == 1 || w == 2);
        }

        #[test]
        fn test_control_chars_have_zero_width(cp in any::<u32>()) {
            // C0 and C1 control characters should have width 0
            if (0x0000..=0x001F).contains(&cp) || (0x007F..=0x009F).contains(&cp) {
                prop_assert_eq!(codepoint_width(cp), 0u8);
            }
        }
    }
}
