//! Scalar primitive codec: every WIRE-SPEC §2 type in every selectable
//! integer format, plus the `Value` coercion helpers the model engine uses.
//! Writers are lenient about which `Value` variant carries an integer
//! (signed fields accept `Int` or in-range `UInt` and vice versa), matching
//! the other ports' number handling.

use crate::errors::*;
use crate::float16;
use crate::reader::WireReader;
use crate::types::{Endian, IntFormat, ScalarType, Value};
use crate::writer::WireWriter;

/// Extracts an i128 from an integral/bool value.
pub fn value_to_i128(v: &Value) -> Option<i128> {
    match v {
        Value::Int(i) => Some(*i as i128),
        Value::UInt(u) => Some(*u as i128),
        Value::Bool(b) => Some(if *b { 1 } else { 0 }),
        Value::Float16(bits) => Some(float16::f16_bits_to_f32(*bits) as i128),
        _ => None,
    }
}

/// Extracts a u64 from an integral value (sign-checked by callers).
pub fn value_to_i64(v: &Value) -> Option<i64> {
    value_to_i128(v).and_then(|x| i64::try_from(x).ok())
}

/// Extracts an f64 from a numeric value.
pub fn value_to_f64(v: &Value) -> Option<f64> {
    match v {
        Value::Int(i) => Some(*i as f64),
        Value::UInt(u) => Some(*u as f64),
        Value::Float(f) => Some(*f),
        Value::Float16(bits) => Some(float16::f16_bits_to_f64(*bits)),
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    }
}

fn range_err(value: i128, what: &str) -> ScribeError {
    ScribeError::format(format!("Value {value} is out of range for {what}."))
}

fn write_integral(w: &mut WireWriter, scalar: ScalarType, format: IntFormat, e: Endian, v: i128) -> Result<()> {
    match format {
        IntFormat::VarUInt32 => {
            if !(0..=u32::MAX as i128).contains(&v) {
                return Err(range_err(v, "varUInt32"));
            }
            w.write_var_uint32(v as u32);
        }
        IntFormat::VarInt32 | IntFormat::SevenBit => {
            if !(i32::MIN as i128..=i32::MAX as i128).contains(&v) {
                return Err(range_err(v, "varInt32"));
            }
            w.write_var_int32(v as i32);
        }
        IntFormat::UInt24 => {
            if !(0..=0xFF_FFFF).contains(&v) {
                return Err(range_err(v, "uint24"));
            }
            w.write_uint24(v as u32, e);
        }
        IntFormat::Int24 => {
            if !(-0x80_0000..=0x7F_FFFF).contains(&v) {
                return Err(range_err(v, "int24"));
            }
            w.write_int24(v as i32, e);
        }
        IntFormat::UInt48 => {
            if !(0..=(1i128 << 48) - 1).contains(&v) {
                return Err(range_err(v, "uint48"));
            }
            w.write_uint48(v as u64, e);
        }
        IntFormat::Int48 => {
            if!(-(1i128 << 47)..=(1i128 << 47) - 1).contains(&v) {
                return Err(range_err(v, "int48"));
            }
            w.write_int48(v as i64, e);
        }
        IntFormat::Default => match scalar {
            ScalarType::Byte => {
                if !(0..=255).contains(&v) {
                    return Err(range_err(v, "byte"));
                }
                w.write_u8(v as u8);
            }
            ScalarType::SByte => {
                if !(-128..=127).contains(&v) {
                    return Err(range_err(v, "sbyte"));
                }
                w.write_i8(v as i8);
            }
            ScalarType::Int16 => {
                if !(i16::MIN as i128..=i16::MAX as i128).contains(&v) {
                    return Err(range_err(v, "int16"));
                }
                w.write_i16(v as i16, e);
            }
            ScalarType::UInt16 => {
                if !(0..=u16::MAX as i128).contains(&v) {
                    return Err(range_err(v, "uint16"));
                }
                w.write_u16(v as u16, e);
            }
            ScalarType::Char => {
                if !(0..=0xFFFF).contains(&v) {
                    return Err(range_err(v, "char"));
                }
                w.write_u16(v as u16, e);
            }
            ScalarType::Int32 => {
                if !(i32::MIN as i128..=i32::MAX as i128).contains(&v) {
                    return Err(range_err(v, "int32"));
                }
                w.write_i32(v as i32, e);
            }
            ScalarType::UInt32 => {
                if !(0..=u32::MAX as i128).contains(&v) {
                    return Err(range_err(v, "uint32"));
                }
                w.write_u32(v as u32, e);
            }
            ScalarType::Int64 => {
                if !(i64::MIN as i128..=i64::MAX as i128).contains(&v) {
                    return Err(range_err(v, "int64"));
                }
                w.write_i64(v as i64, e);
            }
            ScalarType::UInt64 => {
                if v < 0 || v > u64::MAX as i128 {
                    return Err(range_err(v, "uint64"));
                }
                w.write_u64(v as u64, e);
            }
            _ => return Err(ScribeError::format("integer format on a non-integer scalar")),
        },
    }
    Ok(())
}

fn read_integral(r: &mut WireReader, scalar: ScalarType, format: IntFormat, e: Endian) -> Result<Value> {
    let signed_result = |v: i128| -> Value {
        match scalar {
            ScalarType::Byte | ScalarType::UInt16 | ScalarType::UInt32 | ScalarType::UInt64 => {
                Value::UInt(v as u64)
            }
            _ => Value::Int(v as i64),
        }
    };
    Ok(match format {
        IntFormat::VarUInt32 => signed_result(r.read_var_uint32()? as i128),
        IntFormat::VarInt32 | IntFormat::SevenBit => signed_result(r.read_var_int32()? as i128),
        IntFormat::UInt24 => signed_result(r.read_uint24(e)? as i128),
        IntFormat::Int24 => signed_result(r.read_int24(e)? as i128),
        IntFormat::UInt48 => signed_result(r.read_uint48(e)? as i128),
        IntFormat::Int48 => signed_result(r.read_int48(e)? as i128),
        IntFormat::Default => match scalar {
            ScalarType::Byte => Value::UInt(r.read_u8()? as u64),
            ScalarType::SByte => Value::Int(r.read_i8()? as i64),
            ScalarType::Int16 => Value::Int(r.read_i16(e)? as i64),
            ScalarType::UInt16 => Value::UInt(r.read_u16(e)? as u64),
            ScalarType::Char => Value::Int(r.read_u16(e)? as i64),
            ScalarType::Int32 => Value::Int(r.read_i32(e)? as i64),
            ScalarType::UInt32 => Value::UInt(r.read_u32(e)? as u64),
            ScalarType::Int64 => Value::Int(r.read_i64(e)?),
            ScalarType::UInt64 => Value::UInt(r.read_u64(e)?),
            _ => return Err(ScribeError::format("integer format on a non-integer scalar")),
        },
    })
}

/// Writes one scalar value.
pub fn write_scalar(w: &mut WireWriter, scalar: ScalarType, format: IntFormat, e: Endian, value: &Value) -> Result<()> {
    match scalar {
        ScalarType::Bool => {
            let b = match value {
                Value::Bool(b) => *b,
                other => value_to_i128(other).map(|v| v != 0).unwrap_or(false),
            };
            w.write_bool(b);
            Ok(())
        }
        ScalarType::Float16 => {
            match value {
                Value::Float16(bits) => w.write_f16_bits(*bits, e),
                other => {
                    let f = value_to_f64(other)
                        .ok_or_else(|| ScribeError::format("float16 member requires a numeric value"))?;
                    w.write_f16(f as f32, e);
                }
            }
            Ok(())
        }
        ScalarType::Float32 => {
            let f = value_to_f64(value)
                .ok_or_else(|| ScribeError::format("float32 member requires a numeric value"))?;
            w.write_f32(f as f32, e);
            Ok(())
        }
        ScalarType::Float64 => {
            // float64 SSE guard parity: non-finite values are rejected by the
            // JSON projection only; the binary wire stores the raw bits.
            let f = value_to_f64(value)
                .ok_or_else(|| ScribeError::format("float64 member requires a numeric value"))?;
            w.write_f64(f, e);
            Ok(())
        }
        ScalarType::Guid => match value {
            Value::Guid(g) => {
                w.write_guid(g);
                Ok(())
            }
            _ => Err(ScribeError::format("guid member requires a Guid value")),
        },
        ScalarType::Decimal => match value {
            Value::Decimal(d) => {
                w.write_decimal(d);
                Ok(())
            }
            other => {
                // Lenient: integers convert exactly.
                let i = value_to_i64(other)
                    .ok_or_else(|| ScribeError::format("decimal member requires a Decimal value"))?;
                w.write_decimal(&crate::decimal::ScribeDecimal::from_i64(i));
                Ok(())
            }
        },
        ScalarType::DateTime => {
            let ticks = match value {
                Value::DateTimeTicks(t) => *t,
                other => value_to_i64(other)
                    .ok_or_else(|| ScribeError::format("datetime member requires tick count"))?,
            };
            w.write_i64(ticks, e);
            Ok(())
        }
        ScalarType::TimeSpan => {
            let ticks = match value {
                Value::TimeSpanTicks(t) => *t,
                other => value_to_i64(other)
                    .ok_or_else(|| ScribeError::format("timespan member requires tick count"))?,
            };
            w.write_i64(ticks, e);
            Ok(())
        }
        ScalarType::DateTimeOffset => match value {
            Value::DateTimeOffset(d) => {
                w.write_datetime_offset(d, e);
                Ok(())
            }
            _ => Err(ScribeError::format("datetimeoffset member requires a DateTimeOffset value")),
        },
        ScalarType::Char => {
            // Accept Int(code), UInt(code), or a one-char Str.
            let code: i128 = match value {
                Value::Str(s) => {
                    let mut chars = s.chars();
                    match (chars.next(), chars.next()) {
                        (Some(c), None) => c as i128,
                        _ => return Err(ScribeError::format("char member requires a single character")),
                    }
                }
                other => value_to_i128(other)
                    .ok_or_else(|| ScribeError::format("char member requires a numeric value"))?,
            };
            write_integral(w, ScalarType::Char, format, e, code)
        }
        _ => {
            let v = value_to_i128(value)
                .ok_or_else(|| ScribeError::format("integral member requires a numeric value"))?;
            write_integral(w, scalar, format, e, v)
        }
    }
}

/// Reads one scalar value (canonical `Value` form).
pub fn read_scalar(r: &mut WireReader, scalar: ScalarType, format: IntFormat, e: Endian) -> Result<Value> {
    Ok(match scalar {
        ScalarType::Bool => Value::Bool(r.read_bool()?),
        ScalarType::Float16 => Value::Float16(r.read_f16_bits(e)?),
        ScalarType::Float32 => Value::Float(r.read_f32(e)? as f64),
        ScalarType::Float64 => Value::Float(r.read_f64(e)?),
        ScalarType::Guid => Value::Guid(r.read_guid()?),
        ScalarType::Decimal => Value::Decimal(r.read_decimal()?),
        ScalarType::DateTime => Value::DateTimeTicks(r.read_i64(e)?),
        ScalarType::TimeSpan => Value::TimeSpanTicks(r.read_i64(e)?),
        ScalarType::DateTimeOffset => Value::DateTimeOffset(r.read_datetime_offset(e)?),
        _ => read_integral(r, scalar, format, e)?,
    })
}

/// Writes an enum value (underlying integral type; canonical Int/UInt).
pub fn write_enum(w: &mut WireWriter, underlying: ScalarType, format: IntFormat, e: Endian, value: &Value) -> Result<()> {
    let v = value_to_i128(value)
        .ok_or_else(|| ScribeError::format("enum member requires a numeric value"))?;
    write_integral(w, underlying, format, e, v)
}

/// Reads an enum value as its canonical integral `Value`.
pub fn read_enum(r: &mut WireReader, underlying: ScalarType, format: IntFormat, e: Endian) -> Result<Value> {
    read_integral(r, underlying, format, e)
}
