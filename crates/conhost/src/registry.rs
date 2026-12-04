//! Reading the delegation pair from `HKCU\Console\%%Startup`.
//!
//! `host::delegation_config` parses the pair; this is the registry `Values`
//! source it reads, which the portable crate has no Windows implementation of.
//! The two values are `REG_SZ` GUIDs, exactly as `DelegationConfig.cpp` reads
//! them.

use host::delegation_config::{DelegationPair, delegation_pair};
use host::registry::{Value, Values};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, REG_SZ, RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
};

/// The `HKCU\Console\%%Startup` key the delegation pair lives under.
pub struct StartupKey {
    key: HKEY,
}

impl StartupKey {
    /// Opens the key, or `None` when it does not exist.
    pub fn open() -> Option<Self> {
        let path = wide("Console\\%%Startup");
        let mut key: HKEY = core::ptr::null_mut();
        // SAFETY: the path is null-terminated and `key` is a valid out slot.
        let status = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, path.as_ptr(), 0, KEY_READ, &mut key) };
        (status == 0 && !key.is_null()).then_some(Self { key })
    }
}

impl Drop for StartupKey {
    fn drop(&mut self) {
        // SAFETY: `key` was opened in `open` and is closed exactly once.
        unsafe { RegCloseKey(self.key) };
    }
}

impl Values for StartupKey {
    fn value(&self, name: &str) -> Option<Value> {
        let name = wide(name);
        let mut kind = 0u32;
        let mut size = 0u32;

        // A query with a null buffer returns the value's size.
        // SAFETY: `name` is null-terminated and the out-pointers are valid.
        let status = unsafe {
            RegQueryValueExW(
                self.key,
                name.as_ptr(),
                core::ptr::null(),
                &mut kind,
                core::ptr::null_mut(),
                &mut size,
            )
        };
        if status != 0 || kind != REG_SZ || size == 0 || !size.is_multiple_of(2) {
            return None;
        }

        let mut bytes = vec![0u8; size as usize];
        // SAFETY: `bytes` holds `size` bytes, as the size query reported.
        let status = unsafe {
            RegQueryValueExW(
                self.key,
                name.as_ptr(),
                core::ptr::null(),
                &mut kind,
                bytes.as_mut_ptr(),
                &mut size,
            )
        };
        if status != 0 {
            return None;
        }

        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .take_while(|unit| *unit != 0)
            .collect();
        Some(Value::String(String::from_utf16_lossy(&units)))
    }
}

/// The delegation pair the registry names, or the default when the key is
/// absent.
pub fn delegation() -> DelegationPair {
    StartupKey::open().map_or_else(|| DelegationPair::DEFAULT, |key| delegation_pair(&key as &dyn Values))
}

/// A NUL-terminated UTF-16 string.
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(core::iter::once(0)).collect()
}
