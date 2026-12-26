//! GUID in .NET wire byte order (the first three components little-endian,
//! as written by `ScribeExtensions.WriteGuid` / `Guid.ToByteArray()`).

use crate::errors::*;
use std::fmt;

/// A 128-bit GUID stored as its 16 wire bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ScribeGuid(pub [u8; 16]);

impl ScribeGuid {
    /// The all-zero GUID.
    pub const ZERO: ScribeGuid = ScribeGuid([0u8; 16]);

    /// Wraps raw wire bytes.
    pub fn from_bytes(bytes: [u8; 16]) -> ScribeGuid {
        ScribeGuid(bytes)
    }

    /// The raw wire bytes.
    pub fn as_bytes(&self) -> &[u8; 16] {
        &self.0
    }

    /// Parses the canonical `"D"` form
    /// (`xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx`, optionally braced or
    /// parenthesized). Component endianness is reversed on parse, matching
    /// `Guid.Parse` followed by `ToByteArray()`.
    pub fn parse(text: &str) -> Result<ScribeGuid> {
        let mut s = text.trim();
        if (s.starts_with('{') && s.ends_with('}')) || (s.starts_with('(') && s.ends_with(')')) {
            s = &s[1..s.len() - 1];
        }
        let hex: String = s.chars().filter(|c| *c != '-').collect();
        if hex.len() != 32 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(ScribeError::format(format!("invalid GUID string '{text}'")));
        }
        let mut raw = [0u8; 16];
        for i in 0..16 {
            raw[i] = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16)
                .map_err(|_| ScribeError::format(format!("invalid GUID string '{text}'")))?;
        }
        Ok(ScribeGuid::from_canonical_bytes(raw))
    }

    /// Builds wire bytes from canonical-order bytes (text order 0..16).
    pub fn from_canonical_bytes(mut b: [u8; 16]) -> ScribeGuid {
        b[0..4].reverse();
        b[4..6].reverse();
        b[6..8].reverse();
        ScribeGuid(b)
    }

    /// Canonical-order bytes (text order).
    pub fn to_canonical_bytes(&self) -> [u8; 16] {
        let mut b = self.0;
        b[0..4].reverse();
        b[4..6].reverse();
        b[6..8].reverse();
        b
    }
}

impl fmt::Display for ScribeGuid {
    /// Formats the canonical `"D"` string (lowercase hex, hyphenated).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let b = self.to_canonical_bytes();
        write!(
            f,
            "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12], b[13],
            b[14], b[15]
        )
    }
}
