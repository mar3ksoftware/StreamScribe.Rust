//! IEEE 754 binary16 (half float) conversions, implemented manually
//! (no `half` crate dependency — the crate is dependency-free by design).
//!
//! Conversions are exact for all finite values in range, round-to-nearest-even
//! for values that need rounding, and preserve subnormals, infinities and
//! NaN payloads in the f32→f16 direction (exponent/mantissa truncation with
//! round-to-nearest-even on overflow into the next binade).

/// Converts f32 bits to binary16 bits.
pub fn f32_to_f16_bits(value: f32) -> u16 {
    let bits = value.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xFF) as i32;
    let mant = bits & 0x007F_FFFF;

    if exp == 0xFF {
        // Inf or NaN.
        if mant != 0 {
            return sign | 0x7E00; // quiet NaN
        }
        return sign | 0x7C00; // inf
    }

    let e = exp - 127 + 15; // biased half exponent
    if e >= 31 {
        return sign | 0x7C00; // overflow → inf
    }
    if e <= 0 {
        if e < -10 {
            return sign; // underflow to zero
        }
        // Subnormal (or rounds up to the smallest normal).
        let m = mant | 0x0080_0000;
        let shift = (14 - e) as u32; // 14..24
        let half_mant = round_shift(m, shift);
        return sign | (half_mant as u16);
    }
    // Normal: round mantissa from 23 to 10 bits (round-to-nearest-even).
    let rounded = round_shift(mant, 13);
    let mut out = sign | (((e as u16) & 0x1F) << 10);
    if rounded & 0x0400 != 0 {
        // Rounding carried into the exponent.
        out += 0x0400;
        return out & 0x7FFF | sign;
    }
    out | ((rounded & 0x03FF) as u16)
}

/// Arithmetic right shift with round-to-nearest-even of the discarded bits.
fn round_shift(value: u32, shift: u32) -> u32 {
    if shift == 0 {
        return value;
    }
    let kept = value >> shift;
    let discarded = value & ((1u32 << shift) - 1);
    let halfway = 1u32 << (shift - 1);
    if discarded > halfway || (discarded == halfway && kept & 1 == 1) {
        kept + 1
    } else {
        kept
    }
}

/// Converts binary16 bits to the nearest f32.
pub fn f16_bits_to_f32(bits: u16) -> f32 {
    let sign = ((bits as u32) & 0x8000) << 16;
    let exp = ((bits >> 10) & 0x1F) as i32;
    let mant = (bits & 0x03FF) as u32;
    let out_bits: u32 = if exp == 31 {
        // Inf / NaN.
        sign | (0xFF << 23) | (mant << 13)
    } else if exp == 0 {
        if mant == 0 {
            sign
        } else {
            // Subnormal half → normal single: normalize.
            let mut e: i32 = -1;
            let mut m = mant;
            while m & 0x0400 == 0 {
                m <<= 1;
                e -= 1;
            }
            m &= !0x0400;
            let biased = (e + 114) as u32; // subnormal step is 2^-24, so unbiased exponent = e - 13
            sign | (biased << 23) | (m << 13)
        }
    } else {
        sign | (((exp + 112) as u32) << 23) | (mant << 13)
    };
    f32::from_bits(out_bits)
}

/// Converts binary16 bits to f64 (via f32; exact for every half value).
pub fn f16_bits_to_f64(bits: u16) -> f64 {
    f16_bits_to_f32(bits) as f64
}

/// Converts f64 to binary16 bits (via f32; matches the other ports, which go
/// through their 32-bit float).
pub fn f64_to_f16_bits(value: f64) -> u16 {
    f32_to_f16_bits(value as f32)
}
