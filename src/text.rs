//! String encoding/decoding for the four wire text encodings (WIRE-SPEC §4).
//!
//! - UTF-8: standard.
//! - ASCII: .NET encodes with replacement fallback for non-ASCII; the ports
//!   mask to 7 bits on encode. Decoding yields the byte as a char.
//! - Latin-1: code points 0–255 ↔ single bytes; higher code points are
//!   masked to their low byte on encode (matching the other ports).
//! - UTF-16LE/BE: surrogate pairs handled via `char::encode_utf16` /
//!   `char::decode_utf16` (lone surrogates become U+FFFD on decode).

use crate::errors::*;
use crate::types::{Endian, ScribeTextEncoding};

/// Encodes `s` in the given encoding/byte order.
pub fn encode_string(s: &str, encoding: ScribeTextEncoding, endian: Endian) -> Vec<u8> {
    match encoding {
        ScribeTextEncoding::Utf8 => s.as_bytes().to_vec(),
        ScribeTextEncoding::Ascii => s.bytes().map(|b| b & 0x7F).collect(),
        ScribeTextEncoding::Latin1 => s.chars().map(|c| (c as u32 & 0xFF) as u8).collect(),
        ScribeTextEncoding::Utf16Le | ScribeTextEncoding::Utf16Be => {
            let mut out = Vec::with_capacity(s.len() * 2);
            for unit in s.encode_utf16() {
                push_u16(&mut out, unit, endian);
            }
            out
        }
    }
}

/// Decodes bytes in the given encoding/byte order.
pub fn decode_string(bytes: &[u8], encoding: ScribeTextEncoding, endian: Endian) -> Result<String> {
    match encoding {
        ScribeTextEncoding::Utf8 => String::from_utf8(bytes.to_vec())
            .map_err(|e| ScribeError::format(format!("invalid UTF-8 string payload: {e}"))),
        ScribeTextEncoding::Ascii | ScribeTextEncoding::Latin1 => {
            Ok(bytes.iter().map(|b| *b as char).collect())
        }
        ScribeTextEncoding::Utf16Le | ScribeTextEncoding::Utf16Be => {
            if bytes.len() % 2 != 0 {
                return Err(ScribeError::format("UTF-16 payload has an odd byte count"));
            }
            let units: Vec<u16> = bytes
                .chunks_exact(2)
                .map(|c| read_u16(c, endian))
                .collect();
            Ok(String::from_utf16_lossy(&units))
        }
    }
}

fn push_u16(out: &mut Vec<u8>, v: u16, endian: Endian) {
    match endian {
        Endian::Little => out.extend_from_slice(&v.to_le_bytes()),
        Endian::Big => out.extend_from_slice(&v.to_be_bytes()),
    }
}

fn read_u16(b: &[u8], endian: Endian) -> u16 {
    match endian {
        Endian::Little => u16::from_le_bytes([b[0], b[1]]),
        Endian::Big => u16::from_be_bytes([b[0], b[1]]),
    }
}
