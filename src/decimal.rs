//! The .NET `decimal` wire type: a 96-bit unsigned mantissa scaled by
//! 10^-`scale` (scale 0–28) with a sign flag — exactly the four 32-bit words
//! `ScribeWire` writes (`lo, mid, hi, flags`, flags: sign at bit 31, scale in
//! bits 16–23). The mantissa fits in a `u128` (max 2^96 − 1 ≈ 7.9e28).

use crate::errors::*;
use std::fmt;

/// Largest mantissa (2^96 − 1).
pub const MAX_MANTISSA: u128 = (1u128 << 96) - 1;

/// A .NET-compatible decimal value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ScribeDecimal {
    /// The 96-bit mantissa (magnitude, before scale/sign).
    pub mantissa: u128,
    /// Scale: number of fractional decimal digits (0–28).
    pub scale: u8,
    /// True when negative.
    pub negative: bool,
}

impl ScribeDecimal {
    /// Zero with scale 0.
    pub const ZERO: ScribeDecimal = ScribeDecimal { mantissa: 0, scale: 0, negative: false };

    /// Builds from the four wire words.
    pub fn from_bits(lo: u32, mid: u32, hi: u32, flags: u32) -> ScribeDecimal {
        let mantissa = (lo as u128) | ((mid as u128) << 32) | ((hi as u128) << 64);
        let scale = ((flags >> 16) & 0xFF) as u8;
        let negative = flags & 0x8000_0000 != 0;
        ScribeDecimal { mantissa, scale, negative }
    }

    /// The four wire words (lo, mid, hi, flags).
    pub fn to_bits(&self) -> (u32, u32, u32, u32) {
        let lo = self.mantissa as u32;
        let mid = (self.mantissa >> 32) as u32;
        let hi = (self.mantissa >> 64) as u32;
        let flags = ((self.scale as u32) << 16) | if self.negative { 0x8000_0000 } else { 0 };
        (lo, mid, hi, flags)
    }

    /// Builds from a signed integer (scale 0).
    pub fn from_i64(v: i64) -> ScribeDecimal {
        ScribeDecimal {
            mantissa: v.unsigned_abs() as u128,
            scale: 0,
            negative: v < 0,
        }
    }

    /// Builds from a mantissa/scale/sign triple (validated).
    pub fn new(mantissa: u128, scale: u8, negative: bool) -> Result<ScribeDecimal> {
        if scale > 28 {
            return Err(ScribeError::format("decimal scale out of range (0-28)"));
        }
        if mantissa > MAX_MANTISSA {
            return Err(ScribeError::format("decimal mantissa out of range"));
        }
        Ok(ScribeDecimal { mantissa, scale, negative: negative && mantissa != 0 })
    }

    /// Parses a decimal string such as `"123.450"`, `"-0.001"` or `"1.2e3"`.
    /// Trailing scale is preserved (like .NET): `"1.230"` keeps scale 3.
    pub fn parse(text: &str) -> Result<ScribeDecimal> {
        parse_decimal(text)
    }

    /// The plain (non-exponent) string form, preserving scale.
    pub fn to_plain_string(&self) -> String {
        let mut digits = self.mantissa.to_string();
        let scale = self.scale as usize;
        if scale > 0 {
            while digits.len() <= scale {
                digits.insert(0, '0');
            }
            let split = digits.len() - scale;
            digits.insert(split, '.');
        }
        if self.negative && self.mantissa != 0 {
            format!("-{digits}")
        } else {
            digits
        }
    }

    /// Converts to the nearest f64.
    pub fn to_f64(&self) -> f64 {
        let v = self.mantissa as f64 / 10f64.powi(self.scale as i32);
        if self.negative { -v } else { v }
    }
}

impl fmt::Display for ScribeDecimal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.to_plain_string())
    }
}

/// Parses a decimal string (see [`ScribeDecimal::parse`]).
pub fn parse_decimal(text: &str) -> Result<ScribeDecimal> {
    let s = text.trim();
    if s.is_empty() {
        return Err(ScribeError::format("cannot parse empty decimal string"));
    }
    let (negative, rest) = if let Some(r) = s.strip_prefix('-') {
        (true, r)
    } else if let Some(r) = s.strip_prefix('+') {
        (false, r)
    } else {
        (false, s)
    };
    // Split mantissa / exponent.
    let (mant_part, exp_part) = match rest.split_once(['e', 'E']) {
        Some((m, e)) => (m, Some(e)),
        None => (rest, None),
    };
    let exponent: i32 = match exp_part {
        Some(e) => e.parse().map_err(|_| ScribeError::format(format!("invalid decimal exponent in '{text}'")))?,
        None => 0,
    };
    let (int_part, frac_part) = match mant_part.split_once('.') {
        Some((i, f)) => (i, f),
        None => (mant_part, ""),
    };
    if int_part.is_empty() && frac_part.is_empty() {
        return Err(ScribeError::format(format!("invalid decimal string '{text}'")));
    }
    if !int_part.bytes().all(|b| b.is_ascii_digit()) || !frac_part.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ScribeError::format(format!("invalid decimal string '{text}'")));
    }
    let mut digits = String::with_capacity(int_part.len() + frac_part.len());
    digits.push_str(int_part);
    digits.push_str(frac_part);
    let digits = digits.trim_start_matches('0');
    let digits = if digits.is_empty() { "0" } else { digits };
    let mut mantissa: u128 = 0;
    for b in digits.bytes() {
        mantissa = mantissa
            .checked_mul(10)
            .and_then(|m| m.checked_add((b - b'0') as u128))
            .ok_or_else(|| ScribeError::format(format!("decimal value out of range: '{text}'")))?;
    }
    let mut scale: i32 = frac_part.len() as i32 - exponent;
    // Strip leading zeros effect: scale counts digits after the point in the
    // ORIGINAL text (before zero-trimming), matching .NET parse behavior for
    // ordinary inputs like "0.001" (scale 3).
    if mantissa == 0 {
        scale = scale.max(0);
        return Ok(ScribeDecimal {
            mantissa: 0,
            scale: scale.min(28) as u8,
            negative: false,
        });
    }
    if scale < 0 {
        // Positive exponent beyond the fraction: multiply up.
        let mul = (-scale) as usize;
        for _ in 0..mul {
            mantissa = mantissa
                .checked_mul(10)
                .ok_or_else(|| ScribeError::format(format!("decimal value out of range: '{text}'")))?;
        }
        scale = 0;
    }
    if mantissa > MAX_MANTISSA {
        return Err(ScribeError::format(format!("decimal value out of range: '{text}'")));
    }
    if scale > 28 {
        // Round half-even at 28 fractional digits (matches .NET for inputs
        // with excess precision; ordinary port concern is goldens, which are
        // exact).
        let drop = (scale - 28) as usize;
        let divisor = 10u128.pow(drop as u32);
        let q = mantissa / divisor;
        let r = mantissa % divisor;
        let half = divisor / 2;
        let rounded = if r > half || (r == half && q % 2 == 1) { q + 1 } else { q };
        mantissa = rounded;
        scale = 28;
        if mantissa > MAX_MANTISSA {
            return Err(ScribeError::format(format!("decimal value out of range: '{text}'")));
        }
    }
    Ok(ScribeDecimal {
        mantissa,
        scale: scale as u8,
        negative: negative && mantissa != 0,
    })
}
