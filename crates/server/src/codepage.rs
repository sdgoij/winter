//! Code-page conversion for the console API's narrow (`A`) entry points.
//!
//! The wide entry points carry UTF-16; the narrow ones carry bytes in the
//! console's code page. On Windows the conversion is `MultiByteToWideChar` and
//! `WideCharToMultiByte`; elsewhere (and for a build without the console host)
//! the fallback understands UTF-8 and treats anything else as Latin-1, which is
//! what the earlier byte-to-char mapping did.

/// Decodes `bytes` in `code_page`, replacing an invalid sequence.
pub fn decode(code_page: u32, bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    #[cfg(all(windows, feature = "conhost"))]
    if let Some(text) = decode_windows(code_page, bytes) {
        return text;
    }
    fallback_decode(code_page, bytes)
}

/// Encodes `text` in `code_page`, replacing an unmappable character with `?`.
pub fn encode(code_page: u32, text: &str) -> Vec<u8> {
    if text.is_empty() {
        return Vec::new();
    }
    #[cfg(all(windows, feature = "conhost"))]
    if let Some(bytes) = encode_windows(code_page, text) {
        return bytes;
    }
    fallback_encode(code_page, text)
}

/// `MultiByteToWideChar`, returning `None` when the call rejects the input.
#[cfg(all(windows, feature = "conhost"))]
#[allow(unsafe_code)]
fn decode_windows(code_page: u32, bytes: &[u8]) -> Option<String> {
    use windows_sys::Win32::Globalization::MultiByteToWideChar;

    let length = i32::try_from(bytes.len()).ok()?;
    // SAFETY: the pointers and lengths describe `bytes`/`wide`; the first call
    // is the documented size query with a null output buffer.
    let size = unsafe { MultiByteToWideChar(code_page, 0, bytes.as_ptr(), length, std::ptr::null_mut(), 0) };
    if size <= 0 {
        return None;
    }
    let mut wide = vec![0u16; size as usize];
    // SAFETY: `wide` holds `size` units and `bytes`/`length` are unchanged.
    let written = unsafe { MultiByteToWideChar(code_page, 0, bytes.as_ptr(), length, wide.as_mut_ptr(), size) };
    if written <= 0 {
        return None;
    }
    wide.truncate(written as usize);
    Some(String::from_utf16_lossy(&wide))
}

/// `WideCharToMultiByte`, returning `None` when the call rejects the input.
#[cfg(all(windows, feature = "conhost"))]
#[allow(unsafe_code)]
fn encode_windows(code_page: u32, text: &str) -> Option<Vec<u8>> {
    use windows_sys::Win32::Globalization::WideCharToMultiByte;

    let wide: Vec<u16> = text.encode_utf16().collect();
    let length = i32::try_from(wide.len()).ok()?;
    // SAFETY: the pointers and lengths describe `wide`/`bytes`; the first call
    // is the documented size query with a null output buffer.
    let size = unsafe {
        WideCharToMultiByte(
            code_page,
            0,
            wide.as_ptr(),
            length,
            std::ptr::null_mut(),
            0,
            std::ptr::null(),
            std::ptr::null_mut(),
        )
    };
    if size <= 0 {
        return None;
    }
    let mut bytes = vec![0u8; size as usize];
    // SAFETY: `bytes` holds `size` bytes and `wide`/`length` are unchanged.
    let written = unsafe {
        WideCharToMultiByte(
            code_page,
            0,
            wide.as_ptr(),
            length,
            bytes.as_mut_ptr(),
            size,
            std::ptr::null(),
            std::ptr::null_mut(),
        )
    };
    if written <= 0 {
        return None;
    }
    bytes.truncate(written as usize);
    Some(bytes)
}

fn fallback_decode(code_page: u32, bytes: &[u8]) -> String {
    if code_page == 65001 {
        String::from_utf8_lossy(bytes).into_owned()
    } else {
        bytes.iter().map(|byte| char::from(*byte)).collect()
    }
}

fn fallback_encode(code_page: u32, text: &str) -> Vec<u8> {
    if code_page == 65001 {
        text.as_bytes().to_vec()
    } else {
        text.chars()
            .map(|character| u8::try_from(u32::from(character)).unwrap_or(b'?'))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf8_round_trips() {
        let text = "héllo 中";
        let bytes = encode(65001, text);
        assert_eq!(decode(65001, &bytes), text);
    }

    #[test]
    fn an_empty_string_is_no_bytes() {
        assert!(encode(65001, "").is_empty());
        assert_eq!(decode(65001, &[]), "");
    }

    #[test]
    fn an_out_of_range_character_becomes_a_question_mark() {
        let bytes = encode(1252, "\u{4E2D}");
        assert_eq!(bytes, vec![b'?']);
    }
}
