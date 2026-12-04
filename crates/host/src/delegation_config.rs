//! `DelegationConfig` — which console and terminal a session may delegate to.
//!
//! Ported from `propslib/DelegationConfig.hpp` and `DelegationConfig.cpp`. The
//! registry keeps two GUID strings under `HKCU\Console\%%Startup`; together they
//! name the COM objects the stock console host may hand a session to — the
//! “default terminal application” mechanism.
//!
//! The port keeps the value-reading half (the pair and its kinds); listing the
//! installed packages and writing the keys need the WinRT app-extension catalog
//! and the registry writer, which live with the Windows host.

use crate::registry::{Value, Values};

/// The value that names the console object.
pub const DELEGATION_CONSOLE_VALUE: &str = "DelegationConsole";
/// The value that names the terminal object.
pub const DELEGATION_TERMINAL_VALUE: &str = "DelegationTerminal";

/// A GUID, `CLSID`/`IID` sized and laid out as Windows defines it.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Guid {
    /// The first eight hexadecimal digits.
    pub data1: u32,
    /// The next four.
    pub data2: u16,
    /// The next four.
    pub data3: u16,
    /// The final eight bytes, in order.
    pub data4: [u8; 8],
}

impl Guid {
    /// Parses `{xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx}`, with or without the
    /// braces. A malformed string is `None`.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.strip_prefix('{').unwrap_or(text);
        let text = text.strip_suffix('}').unwrap_or(text);
        let mut groups = text.split('-');

        let first = groups.next()?;
        let second = groups.next()?;
        let third = groups.next()?;
        if first.len() != 8 || second.len() != 4 || third.len() != 4 {
            return None;
        }
        let data1 = u32::from_str_radix(first, 16).ok()?;
        let data2 = u16::from_str_radix(second, 16).ok()?;
        let data3 = u16::from_str_radix(third, 16).ok()?;

        let mut data4 = [0u8; 8];
        let fourth = groups.next()?;
        let fifth = groups.next()?;
        if fourth.len() != 4 || fifth.len() != 12 || groups.next().is_some() {
            return None;
        }
        for (index, byte) in fourth.as_bytes().chunks(2).enumerate() {
            data4[index] = u8::from_str_radix(core::str::from_utf8(byte).ok()?, 16).ok()?;
        }
        for (index, byte) in fifth.as_bytes().chunks(2).enumerate() {
            data4[index + 2] = u8::from_str_radix(core::str::from_utf8(byte).ok()?, 16).ok()?;
        }

        Some(Self {
            data1,
            data2,
            data3,
            data4,
        })
    }
}

/// `CLSID_Conhost`, the stock console host.
pub const CLSID_CONHOST: Guid = Guid {
    data1: 0xb23d_10c0,
    data2: 0xe52e,
    data3: 0x411e,
    data4: [0x9d, 0x5b, 0xc0, 0x9f, 0xdf, 0x70, 0x9c, 0x7d],
};

/// `CLSID_WindowsTerminalConsole`.
pub const CLSID_WINDOWS_TERMINAL_CONSOLE: Guid = Guid {
    data1: 0x2eac_a947,
    data2: 0x7f5f,
    data3: 0x4cfa,
    data4: [0xba, 0x87, 0x8f, 0x7f, 0xbe, 0xef, 0xbe, 0x69],
};

/// `CLSID_WindowsTerminalTerminal`.
pub const CLSID_WINDOWS_TERMINAL_TERMINAL: Guid = Guid {
    data1: 0xe12c_ff52,
    data2: 0xa866,
    data3: 0x4c77,
    data4: [0x9a, 0x90, 0xf5, 0x70, 0xa7, 0xaa, 0x2c, 0x6b],
};

/// `CLSID_WindowsTerminalConsoleDev`, the preview channel's console object.
pub const CLSID_WINDOWS_TERMINAL_CONSOLE_DEV: Guid = Guid {
    data1: 0x1f9f_2bf5,
    data2: 0x5bc3,
    data3: 0x4f17,
    data4: [0xb0, 0xe6, 0x91, 0x24, 0x13, 0xf1, 0xf4, 0x51],
};

/// `CLSID_WindowsTerminalTerminalDev`, the preview channel's terminal object.
pub const CLSID_WINDOWS_TERMINAL_TERMINAL_DEV: Guid = Guid {
    data1: 0x051f_34ee,
    data2: 0xc1fd,
    data3: 0x4b19,
    data4: [0xaf, 0x75, 0x9b, 0xa5, 0x46, 0x48, 0x43, 0x4c],
};

/// `DelegationPairKind`: what a pair of CLSIDs means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DelegationPairKind {
    /// Not looked up yet.
    Undecided,
    /// Let Windows decide.
    Default,
    /// The stock console host.
    Conhost,
    /// A third-party console and terminal.
    Custom,
}

/// `DelegationConfig::DelegationPair`: the console and terminal a session may
/// delegate to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DelegationPair {
    /// What the two ids mean together.
    pub kind: DelegationPairKind,
    /// The console object.
    pub console: Guid,
    /// The terminal object.
    pub terminal: Guid,
}

impl DelegationPair {
    /// `DefaultDelegationPair`.
    pub const DEFAULT: Self = Self {
        kind: DelegationPairKind::Default,
        console: Guid {
            data1: 0,
            data2: 0,
            data3: 0,
            data4: [0; 8],
        },
        terminal: Guid {
            data1: 0,
            data2: 0,
            data3: 0,
            data4: [0; 8],
        },
    };

    /// `ConhostDelegationPair`.
    pub const CONHOST: Self = Self {
        kind: DelegationPairKind::Conhost,
        console: CLSID_CONHOST,
        terminal: CLSID_CONHOST,
    };

    /// `TerminalDelegationPair`, the Windows Terminal pair.
    pub const TERMINAL: Self = Self {
        kind: DelegationPairKind::Custom,
        console: CLSID_WINDOWS_TERMINAL_CONSOLE,
        terminal: CLSID_WINDOWS_TERMINAL_TERMINAL,
    };

    /// Whether the lookup has not run.
    pub const fn is_undecided(&self) -> bool {
        matches!(self.kind, DelegationPairKind::Undecided)
    }

    /// Whether Windows decides.
    pub const fn is_default(&self) -> bool {
        matches!(self.kind, DelegationPairKind::Default)
    }

    /// Whether the stock host serves the session.
    pub const fn is_conhost(&self) -> bool {
        matches!(self.kind, DelegationPairKind::Conhost)
    }

    /// Whether a third party serves the session.
    pub const fn is_custom(&self) -> bool {
        matches!(self.kind, DelegationPairKind::Custom)
    }
}

/// `DelegationConfig::s_GetDelegationPair` over an already-open
/// `HKCU\Console\%%Startup` key.
///
/// A pair with either id left at the all-zero default is `Default`; either id
/// naming the stock host makes it `Conhost`; anything else is `Custom`.
pub fn delegation_pair(values: &dyn Values) -> DelegationPair {
    let default = Guid {
        data1: 0,
        data2: 0,
        data3: 0,
        data4: [0; 8],
    };
    let mut ids = [default, default];

    for (slot, name) in ids
        .iter_mut()
        .zip([DELEGATION_CONSOLE_VALUE, DELEGATION_TERMINAL_VALUE])
    {
        if let Some(Value::String(text)) = values.value(name)
            && let Some(guid) = Guid::parse(&text)
        {
            *slot = guid;
        }
    }

    if ids[0] == default || ids[1] == default {
        return DelegationPair::DEFAULT;
    }
    if ids[0] == CLSID_CONHOST || ids[1] == CLSID_CONHOST {
        return DelegationPair::CONHOST;
    }

    DelegationPair {
        kind: DelegationPairKind::Custom,
        console: ids[0],
        terminal: ids[1],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::registry::Map;

    const CONHOST_TEXT: &str = "{B23D10C0-E52E-411E-9D5B-C09FDF709C7D}";
    const CONSOLE_TEXT: &str = "{2EACA947-7F5F-4CFA-BA87-8F7FBEEFBE69}";
    const TERMINAL_TEXT: &str = "{E12CFF52-A866-4C77-9A90-F570A7AA2C6B}";
    const CONSOLE_DEV_TEXT: &str = "{1F9F2BF5-5BC3-4F17-B0E6-912413F1F451}";
    const TERMINAL_DEV_TEXT: &str = "{051F34EE-C1FD-4B19-AF75-9BA54648434C}";

    #[test]
    fn a_guid_parses_with_and_without_braces() {
        assert_eq!(Guid::parse(CONHOST_TEXT), Some(CLSID_CONHOST));
        assert_eq!(Guid::parse("b23d10c0-e52e-411e-9d5b-c09fdf709c7d"), Some(CLSID_CONHOST));
    }

    #[test]
    fn the_preview_clsids_parse_too() {
        assert_eq!(Guid::parse(CONSOLE_DEV_TEXT), Some(CLSID_WINDOWS_TERMINAL_CONSOLE_DEV));
        assert_eq!(
            Guid::parse(TERMINAL_DEV_TEXT),
            Some(CLSID_WINDOWS_TERMINAL_TERMINAL_DEV)
        );
    }

    #[test]
    fn a_malformed_guid_does_not_parse() {
        assert_eq!(Guid::parse("{B23D10C0}"), None);
        assert_eq!(Guid::parse("{B23D10C0-E52E-411E-9D5B-C09FDF709C7}"), None);
        assert_eq!(Guid::parse("not a guid"), None);
        assert_eq!(Guid::parse(""), None);
        assert_eq!(Guid::parse("{B23D10C0-E52E-411E-9D5B-C09FDF709C7D-0}"), None);
        assert_eq!(Guid::parse("{B23D10C0-E52E-411E-9D5B-C09FDF709CZZ}"), None);
    }

    #[test]
    fn a_missing_pair_is_the_default() {
        assert_eq!(delegation_pair(&Map::new()), DelegationPair::DEFAULT);
    }

    #[test]
    fn either_id_being_the_default_makes_the_pair_default() {
        let values = Map::new().string(DELEGATION_CONSOLE_VALUE, CONSOLE_TEXT);

        assert_eq!(delegation_pair(&values), DelegationPair::DEFAULT);
    }

    #[test]
    fn the_stock_host_on_either_side_makes_the_pair_conhost() {
        let values = Map::new()
            .string(DELEGATION_CONSOLE_VALUE, CONHOST_TEXT)
            .string(DELEGATION_TERMINAL_VALUE, TERMINAL_TEXT);

        assert_eq!(delegation_pair(&values), DelegationPair::CONHOST);
    }

    #[test]
    fn a_third_party_pair_is_custom() {
        let values = Map::new()
            .string(DELEGATION_CONSOLE_VALUE, CONSOLE_TEXT)
            .string(DELEGATION_TERMINAL_VALUE, TERMINAL_TEXT);

        assert_eq!(delegation_pair(&values), DelegationPair::TERMINAL);
    }

    #[test]
    fn a_malformed_value_stays_default() {
        let values = Map::new()
            .string(DELEGATION_CONSOLE_VALUE, "garbage")
            .string(DELEGATION_TERMINAL_VALUE, TERMINAL_TEXT);

        assert_eq!(delegation_pair(&values), DelegationPair::DEFAULT);
    }

    #[test]
    fn a_value_of_the_wrong_type_stays_default() {
        let values = Map::new()
            .dword("DelegationConsole", 0x1234)
            .string(DELEGATION_TERMINAL_VALUE, TERMINAL_TEXT);

        assert_eq!(delegation_pair(&values), DelegationPair::DEFAULT);
    }

    #[test]
    fn the_pair_predicates_name_their_kind() {
        assert!(DelegationPair::DEFAULT.is_default());
        assert!(DelegationPair::CONHOST.is_conhost());
        assert!(DelegationPair::TERMINAL.is_custom());
        assert!(!DelegationPair::TERMINAL.is_undecided());
    }
}
