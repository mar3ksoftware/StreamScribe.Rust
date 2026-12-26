//! 32/64-bit pack/unpack helpers (LSB-first, mirroring .NET `BitPack`).

use crate::errors::*;

/// Mask with the low `count` bits set (wrapping for count ≥ 32, like .NET).
pub fn mask_u32(count: u32) -> u32 {
    if count >= 32 {
        u32::MAX
    } else {
        (1u32 << count) - 1
    }
}

/// Mask with the low `count` bits set (wrapping for count ≥ 64).
pub fn mask_u64(count: u32) -> u64 {
    if count >= 64 {
        u64::MAX
    } else {
        (1u64 << count) - 1
    }
}

fn check32(offset: u32, count: u32) -> Result<()> {
    if offset + count > 32 {
        return Err(ScribeError::format(format!(
            "Field width {count} at offset {offset} exceeds the 32-bit unit."
        )));
    }
    Ok(())
}

fn check64(offset: u32, count: u32) -> Result<()> {
    if offset + count > 64 {
        return Err(ScribeError::format(format!(
            "Field width {count} at offset {offset} exceeds the 64-bit unit."
        )));
    }
    Ok(())
}

/// Extracts `count` bits at `offset` from a 32-bit word.
pub fn get_bits(raw: u32, offset: u32, count: u32) -> Result<u32> {
    check32(offset, count)?;
    Ok((raw >> offset) & mask_u32(count))
}

/// Extracts `count` bits at `offset` from a 64-bit word.
pub fn get_bits64(raw: u64, offset: u32, count: u32) -> Result<u64> {
    check64(offset, count)?;
    Ok((raw >> offset) & mask_u64(count))
}

/// Inserts `field` at `offset` (width `count`) in a 32-bit word (value masked).
pub fn set_bits(raw: u32, offset: u32, count: u32, field: u32) -> Result<u32> {
    check32(offset, count)?;
    Ok((raw & !(mask_u32(count) << offset)) | ((field & mask_u32(count)) << offset))
}

/// Inserts `field` at `offset` (width `count`) in a 64-bit word.
pub fn set_bits64(raw: u64, offset: u32, count: u32, field: u64) -> Result<u64> {
    check64(offset, count)?;
    Ok((raw & !(mask_u64(count) << offset)) | ((field & mask_u64(count)) << offset))
}

/// Extracts a sign-extended `count`-bit field from a 32-bit word.
pub fn get_signed_bits(raw: u32, offset: u32, count: u32) -> Result<i32> {
    let v = get_bits(raw, offset, count)? as i64;
    if count >= 1 && v >= (1i64 << (count - 1)) {
        Ok((v - (1i64 << count)) as i32)
    } else {
        Ok(v as i32)
    }
}

/// Extracts a sign-extended `count`-bit field from a 64-bit word.
pub fn get_signed_bits64(raw: u64, offset: u32, count: u32) -> Result<i64> {
    let v = get_bits64(raw, offset, count)? as i128;
    if count >= 1 && v >= (1i128 << (count - 1)) {
        Ok((v - (1i128 << count)) as i64)
    } else {
        Ok(v as i64)
    }
}

/// Inserts a signed field (two's complement truncated to `count` bits).
pub fn set_signed_bits(raw: u32, offset: u32, count: u32, field: i32) -> Result<u32> {
    set_bits(raw, offset, count, field as u32)
}

/// Inserts a signed field (two's complement truncated to `count` bits).
pub fn set_signed_bits64(raw: u64, offset: u32, count: u32, field: i64) -> Result<u64> {
    set_bits64(raw, offset, count, field as u64)
}

/// Packs `(value, width)` fields LSB-first into a 32-bit word.
pub fn pack_u32(fields: &[(u32, u32)]) -> Result<u32> {
    let mut raw: u32 = 0;
    let mut offset = 0u32;
    for &(value, width) in fields {
        raw = set_bits(raw, offset, width, value)?;
        offset += width;
    }
    Ok(raw)
}

/// Packs `(value, width)` fields LSB-first into a 64-bit word.
pub fn pack_u64(fields: &[(u64, u32)]) -> Result<u64> {
    let mut raw: u64 = 0;
    let mut offset = 0u32;
    for &(value, width) in fields {
        raw = set_bits64(raw, offset, width, value)?;
        offset += width;
    }
    Ok(raw)
}

/// Unpacks LSB-first fields of the given widths from a 32-bit word.
pub fn unpack_u32(raw: u32, widths: &[u32]) -> Result<Vec<u32>> {
    let mut out = Vec::with_capacity(widths.len());
    let mut offset = 0u32;
    for &width in widths {
        out.push(get_bits(raw, offset, width)?);
        offset += width;
    }
    Ok(out)
}

/// Unpacks LSB-first fields of the given widths from a 64-bit word.
pub fn unpack_u64(raw: u64, widths: &[u32]) -> Result<Vec<u64>> {
    let mut out = Vec::with_capacity(widths.len());
    let mut offset = 0u32;
    for &width in widths {
        out.push(get_bits64(raw, offset, width)?);
        offset += width;
    }
    Ok(out)
}
