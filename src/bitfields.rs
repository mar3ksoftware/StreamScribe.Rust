//! Bit-packed field groups (WIRE-SPEC §6): members sharing one order pack
//! into a single 8/16/32/64-bit unit at their offsets, range-checked against
//! their signedness.

use crate::errors::*;
use crate::primitives::value_to_i128;
use crate::reader::WireReader;
use crate::types::*;
use crate::writer::WireWriter;

/// The scalar a bit field is packed as (enum → underlying; bool → bool).
pub fn bitfield_scalar(field: &FieldDef) -> ScalarType {
    match &field.ty.kind {
        TypeKind::Scalar(s) => *s,
        TypeKind::Enum(def) => def.underlying,
        _ => ScalarType::Int32,
    }
}

fn is_bool_field(field: &FieldDef) -> bool {
    matches!(field.ty.kind, TypeKind::Scalar(ScalarType::Bool))
}

fn unit_bits(group: &[FieldDef]) -> u32 {
    let mut max_end = 0u32;
    for f in group {
        max_end = max_end.max(f.bit_offset.unwrap_or(0) + f.bit_width.unwrap_or(0));
    }
    if max_end <= 8 {
        8
    } else if max_end <= 16 {
        16
    } else if max_end <= 32 {
        32
    } else {
        64
    }
}

/// Packs a group of same-order bit fields into one unit and writes it.
pub fn write_bit_group(writer: &mut WireWriter, group: &[FieldDef], row: &Row, model: &ModelDef) -> Result<()> {
    let endian = resolve_endian(&group[0].ty, model);
    let mut unit: u64 = 0;
    for field in group {
        let width = field.bit_width.unwrap_or(0);
        let offset = field.bit_offset.unwrap_or(0);
        let value = row_get(row, &field.name);
        let raw: i128 = if is_bool_field(field) {
            match value {
                Some(Value::Bool(b)) => {
                    if *b {
                        1
                    } else {
                        0
                    }
                }
                Some(other) => value_to_i128(other).unwrap_or(0),
                None => 0,
            }
        } else {
            let scalar = bitfield_scalar(field);
            let raw = value_to_i128(value.unwrap_or(&Value::Null)).ok_or_else(|| {
                ScribeError::format(format!("Bit field '{}' requires an integral value.", field.name))
            })?;
            if scalar.is_integral() && matches!(scalar, ScalarType::SByte | ScalarType::Int16 | ScalarType::Int32 | ScalarType::Int64) {
                let min = -(1i128 << (width - 1));
                let max = (1i128 << (width - 1)) - 1;
                if raw < min || raw > max {
                    return Err(ScribeError::format(format!(
                        "Bit field '{}' value {raw} does not fit in {width} signed bit(s).",
                        field.name
                    )));
                }
            } else {
                let max = if width >= 128 { i128::MAX } else { (1i128 << width) - 1 };
                if raw < 0 || raw > max {
                    return Err(ScribeError::format(format!(
                        "Bit field '{}' value {raw} does not fit in {width} unsigned bit(s).",
                        field.name
                    )));
                }
            }
            raw
        };
        let masked = (raw as u64) & if width >= 64 { u64::MAX } else { (1u64 << width) - 1 };
        unit |= masked << offset;
    }
    match unit_bits(group) {
        8 => writer.write_u8(unit as u8),
        16 => writer.write_u16(unit as u16, endian),
        32 => writer.write_u32(unit as u32, endian),
        _ => writer.write_u64(unit, endian),
    }
    Ok(())
}

/// Reads one packed unit and distributes its members into `row`
/// (sign-extending signed members).
pub fn read_bit_group(reader: &mut WireReader, group: &[FieldDef], model: &ModelDef, row: &mut Row) -> Result<()> {
    let endian = resolve_endian(&group[0].ty, model);
    let unit: u64 = match unit_bits(group) {
        8 => reader.read_u8()? as u64,
        16 => reader.read_u16(endian)? as u64,
        32 => reader.read_u32(endian)? as u64,
        _ => reader.read_u64(endian)?,
    };
    for field in group {
        let width = field.bit_width.unwrap_or(0);
        let offset = field.bit_offset.unwrap_or(0);
        let mask: u64 = if width >= 64 { u64::MAX } else { (1u64 << width) - 1 };
        let mut raw: i128 = ((unit >> offset) & mask) as i128;
        let scalar = bitfield_scalar(field);
        if !is_bool_field(field)
            && matches!(scalar, ScalarType::SByte | ScalarType::Int16 | ScalarType::Int32 | ScalarType::Int64)
            && width >= 1
            && raw >= (1i128 << (width - 1))
        {
            raw -= 1i128 << width;
        }
        let value = if is_bool_field(field) {
            Value::Bool(raw != 0)
        } else if matches!(scalar, ScalarType::Byte | ScalarType::UInt16 | ScalarType::UInt32 | ScalarType::UInt64) {
            Value::UInt(raw as u64)
        } else {
            Value::Int(raw as i64)
        };
        row.push((field.name.clone(), value));
    }
    Ok(())
}

/// Validates a bit-field member's offset/width and option combination.
pub fn validate_bit_field(field: &FieldDef, model_name: &str) -> Result<()> {
    let width = field.bit_width.unwrap_or(0);
    let offset = field.bit_offset.unwrap_or(0);
    if width < 1 || offset + width > 64 {
        return Err(ScribeError::format(format!(
            "Bit field '{}' in model '{model_name}' has invalid offset/width ({offset}+{width}).",
            field.name
        )));
    }
    if is_bool_field(field) && width != 1 {
        return Err(ScribeError::format(format!(
            "Bit field '{}' in model '{model_name}': bool bit fields are exactly 1 bit.",
            field.name
        )));
    }
    if field.optional || field.count_from.is_some() || field.when.is_some() || field.pad_after != 0 {
        return Err(ScribeError::format(format!(
            "Bit field '{}' in model '{model_name}' takes no optional/CountFrom/When/PadAfter options.",
            field.name
        )));
    }
    Ok(())
}
