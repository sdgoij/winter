//! An extension's persisted state: a small, capped map of strings kept in a
//! file of its own.
//!
//! Storage is opt-in (`[capabilities] storage = true`), because an extension
//! that writes anything persistable is a different trust level from one that
//! only reads the screen (ADR 090). Every dimension is capped — the key, the
//! value, the number of entries and their total — so one extension cannot fill
//! the disk or grow without bound.
//!
//! Reads are served from the map loaded when the engine started; a write is
//! queued with the extension's other calls and applied after its handler
//! returns, as every other write is. The file is rewritten after each applied
//! write, so a crash keeps the last completed change.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

/// The longest key, in bytes.
pub const KEY_MAX: usize = 64;

/// The largest value, in bytes.
pub const VALUE_MAX: usize = 16 * 1024;

/// How many entries one extension may keep.
pub const ENTRIES_MAX: usize = 256;

/// The largest total of every value, in bytes.
pub const TOTAL_MAX: usize = 256 * 1024;

/// The file the entries are written to, under the extension's data directory.
const FILE: &str = "storage.json";

/// An extension's persisted state, and where it is written.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Storage {
    /// The committed entries.
    entries: BTreeMap<String, String>,
    /// The file the entries are written to, when the extension opted in.
    path: Option<PathBuf>,
}

impl Storage {
    /// A storage that refuses every read and write, for an extension that did
    /// not request the capability.
    pub fn disabled() -> Self {
        Self::default()
    }

    /// Reads the state at `path`, answering the reason it was discarded when the
    /// file is unreadable, corrupt or over the caps.
    ///
    /// A missing file is empty state, not an error: an extension writes its
    /// first key into a directory that may not exist yet.
    pub fn load(path: PathBuf) -> (Self, Option<String>) {
        let mut storage = Self {
            entries: BTreeMap::new(),
            path: Some(path.clone()),
        };
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return (storage, None),
            Err(error) => {
                return (storage, Some(format!("storage {}: {error}", path.display())));
            }
        };
        let entries: BTreeMap<String, String> = match serde_json::from_slice(&bytes) {
            Ok(entries) => entries,
            Err(error) => {
                return (storage, Some(format!("storage {}: {error}", path.display())));
            }
        };
        if let Err(message) = check_entries(&entries) {
            return (storage, Some(format!("storage {}: {message}", path.display())));
        }
        storage.entries = entries;
        (storage, None)
    }

    /// Reads the state kept under `root/<id>/`.
    pub fn load_for(root: &std::path::Path, id: &str) -> (Self, Option<String>) {
        Self::load(root.join(id).join(FILE))
    }

    /// Whether the manifest asked for storage and the shell named a directory.
    pub fn enabled(&self) -> bool {
        self.path.is_some()
    }

    /// The value `key` holds.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.entries.get(key).map(String::as_str)
    }

    /// Checks a write against the capability and the caps without applying it.
    ///
    /// The primitive calls this before it queues the write, so a refused write is
    /// reported to the handler rather than logged after it returns.
    pub fn check(&self, key: &str, value: &str) -> Result<(), String> {
        self.require()?;
        if key.is_empty() {
            return Err("a storage key must not be empty".to_string());
        }
        if key.len() > KEY_MAX {
            return Err(format!("a storage key must be at most {KEY_MAX} bytes"));
        }
        if value.len() > VALUE_MAX {
            return Err(format!("a storage value must be at most {VALUE_MAX} bytes"));
        }
        if !self.entries.contains_key(key) && self.entries.len() >= ENTRIES_MAX {
            return Err(format!("storage holds at most {ENTRIES_MAX} keys"));
        }
        let replaced = self.entries.get(key).map_or(0, |old| old.len());
        let total = self.total().saturating_sub(replaced).saturating_add(value.len());
        if total > TOTAL_MAX {
            return Err(format!("storage holds at most {TOTAL_MAX} bytes"));
        }
        Ok(())
    }

    /// Applies a checked write and rewrites the file.
    pub fn set(&mut self, key: &str, value: &str) -> Result<(), String> {
        self.check(key, value)?;
        self.entries.insert(key.to_string(), value.to_string());
        self.save()
    }

    /// Removes `key` and rewrites the file; a missing key is not an error.
    pub fn remove(&mut self, key: &str) -> Result<(), String> {
        self.require()?;
        if self.entries.remove(key).is_some() {
            self.save()?;
        }
        Ok(())
    }

    /// The refusal a shell gives an extension that did not opt in.
    fn require(&self) -> Result<(), String> {
        if self.enabled() {
            Ok(())
        } else {
            Err("the manifest does not request storage".to_string())
        }
    }

    /// The bytes every value holds together.
    fn total(&self) -> usize {
        self.entries.values().map(String::len).sum()
    }

    /// Writes the entries, replacing the file in one rename so a reader never
    /// sees half a document.
    fn save(&self) -> Result<(), String> {
        let Some(path) = &self.path else {
            return Err("the manifest does not request storage".to_string());
        };
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).map_err(|error| format!("storage {}: {error}", dir.display()))?;
        }
        let bytes =
            serde_json::to_vec(&self.entries).map_err(|error| format!("storage {}: {error}", path.display()))?;
        let temporary = path.with_extension("json.tmp");
        fs::write(&temporary, &bytes).map_err(|error| format!("storage {}: {error}", temporary.display()))?;
        fs::rename(&temporary, path).map_err(|error| format!("storage {}: {error}", path.display()))?;
        Ok(())
    }
}

/// Checks a document read from disk against the same caps a write obeys.
fn check_entries(entries: &BTreeMap<String, String>) -> Result<(), String> {
    if entries.len() > ENTRIES_MAX {
        return Err(format!("storage holds more than {ENTRIES_MAX} keys"));
    }
    let mut total = 0usize;
    for (key, value) in entries {
        if key.is_empty() {
            return Err("a storage key is empty".to_string());
        }
        if key.len() > KEY_MAX {
            return Err(format!("a storage key is longer than {KEY_MAX} bytes"));
        }
        if value.len() > VALUE_MAX {
            return Err(format!("a storage value is longer than {VALUE_MAX} bytes"));
        }
        total = total.saturating_add(value.len());
    }
    if total > TOTAL_MAX {
        return Err(format!("storage holds more than {TOTAL_MAX} bytes"));
    }
    Ok(())
}

/// The file name `Storage` writes, for a test that reads it back.
#[cfg(test)]
const fn file() -> &'static str {
    FILE
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state_at(dir: &std::path::Path) -> Storage {
        Storage::load(dir.join(file())).0
    }

    #[test]
    fn entries_round_trip_through_the_file() {
        let temp = tempfile::tempdir().expect("temp");
        let mut first = state_at(temp.path());
        first.set("note", "hello").expect("write");
        first.set("theme", "dark").expect("write");
        first.remove("theme").expect("remove");

        let (second, warning) = Storage::load(temp.path().join(file()));
        assert_eq!(warning, None);
        assert_eq!(second.get("note"), Some("hello"));
        assert_eq!(second.get("theme"), None);
    }

    #[test]
    fn a_missing_file_is_empty_state() {
        let temp = tempfile::tempdir().expect("temp");
        let (storage, warning) = Storage::load(temp.path().join(file()));
        assert_eq!(warning, None);
        assert!(storage.enabled());
        assert_eq!(storage.get("note"), None);
    }

    #[test]
    fn a_corrupt_file_is_discarded_with_the_reason() {
        let temp = tempfile::tempdir().expect("temp");
        fs::write(temp.path().join(file()), b"not json").expect("write");
        let (storage, warning) = Storage::load(temp.path().join(file()));
        assert!(warning.is_some_and(|message| message.contains("storage")));
        assert_eq!(storage.get("note"), None);
    }

    #[test]
    fn the_caps_refuse_a_long_key_value_count_or_total() {
        let temp = tempfile::tempdir().expect("temp");
        let mut storage = state_at(temp.path());

        assert!(storage.check("", "v").is_err());
        assert!(storage.check(&"k".repeat(KEY_MAX + 1), "v").is_err());
        assert!(storage.check("k", &"v".repeat(VALUE_MAX + 1)).is_err());

        for index in 0..ENTRIES_MAX {
            storage
                .set(&format!("key{index}"), "v")
                .unwrap_or_else(|error| panic!("{index}: {error}"));
        }
        assert!(storage.check("one-more", "v").is_err());

        let mut full = state_at(temp.path());
        for index in 0..=TOTAL_MAX / VALUE_MAX {
            if full.set(&format!("k{index}"), &"v".repeat(VALUE_MAX)).is_err() {
                break;
            }
        }
        assert!(full.check("k999", &"v".repeat(VALUE_MAX)).is_err());
    }

    #[test]
    fn a_disabled_storage_refuses_reads_and_writes() {
        let mut storage = Storage::disabled();
        assert!(!storage.enabled());
        assert!(storage.get("k").is_none());
        assert!(storage.check("k", "v").is_err());
        assert!(storage.set("k", "v").is_err());
        assert!(storage.remove("k").is_err());
    }
}
