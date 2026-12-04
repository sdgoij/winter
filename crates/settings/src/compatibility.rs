//! Compatibility switches.
//!
//! A visible behaviour can be genuinely ambiguous, and a program may have been
//! written against either reading. Each switch is a `[compatibility]` key, so a
//! user opts in explicitly rather than the application guessing.

use serde::{Deserialize, Serialize};

/// The compatibility switches in effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Compatibility {
    /// East Asian Ambiguous characters occupy two columns, as conhost's
    /// `--ambiguousIsWide` asks. When false they occupy one, the default.
    pub ambiguous_width: bool,
}

#[cfg(test)]
mod tests {
    use crate::parse;

    #[test]
    fn ambiguous_width_parses_from_the_compatibility_table() {
        let settings = parse("[compatibility]\nambiguous_width = true\n").expect("settings");
        assert!(settings.compatibility.ambiguous_width);
    }

    #[test]
    fn ambiguous_width_defaults_to_narrow() {
        let settings = parse("").expect("settings");
        assert!(!settings.compatibility.ambiguous_width);
    }
}
