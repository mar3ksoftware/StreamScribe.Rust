//! Typed-value codec: strings/blobs framing, collections, nested models,
//! unions and custom converters (WIRE-SPEC §§4–5, 7, 9, 11). Nested model
//! traversal delegates to the model engine in [`crate::model`].

use crate::converters::resolve_named_converter;
use crate::errors::*;
use crate::model::{read_model, write_model};
use crate::primitives::{read_scalar, value_to_i64, write_scalar};
use crate::reader::WireReader;
use crate::text;
use crate::types::*;
use crate::writer::WireWriter;

/// Defaults a member inherits when it does not specify its own: byte order
/// and string/bytes/collection length prefix.
#[derive(Debug, Clone, Copy)]
pub struct TypedEnv {
    /// Effective byte order.
    pub endian: Endian,
    /// Effective length prefix.
    pub prefix: ScribeLengthPrefix,
}

fn resolve_converter(t: &TypeOptions, field: Option<&FieldDef>, label: &str) -> Result<Option<std::sync::Arc<dyn ScribeConverter>>> {
    if let Some(c) = &t.converter {
        return Ok(Some(c.clone()));
    }
    if let Some(f) = field {
        if let Some(name) = &f.ty.converter_name {
            let field_type = type_name_of(t);
            return Ok(Some(resolve_named_converter(name, field_type.as_deref(), &f.name)?));
        }
    }
    let _ = label;
    Ok(None)
}

/// The schema type name of a field type (for named-converter type pinning).
pub fn type_name_of(t: &TypeOptions) -> Option<String> {
    Some(match &t.kind {
        TypeKind::Scalar(s) => s.as_str().to_string(),
        TypeKind::Str => "string".to_string(),
        TypeKind::Bytes => "bytes".to_string(),
        TypeKind::Enum(_) => "enum".to_string(),
        TypeKind::Model(_) => "model".to_string(),
        TypeKind::Union(_) => "union".to_string(),
        TypeKind::Array(_) => "array".to_string(),
        TypeKind::Custom => "custom".to_string(),
    })
}

fn owner_count(owner: Option<&Row>, source: &str) -> Option<i64> {
    owner.and_then(|r| row_get(r, source)).and_then(value_to_i64)
}

/// Writes one typed value according to its type options.
pub fn write_typed(
    writer: &mut WireWriter,
    t: &TypeOptions,
    value: &Value,
    env: TypedEnv,
    ctx: &CodecContext,
    owner: Option<&Row>,
    field: Option<&FieldDef>,
) -> Result<()> {
    let endian = t.endian.unwrap_or(env.endian);
    let label = field.map(|f| format!("member '{}'", f.name)).unwrap_or_else(|| "element".to_string());

    if let Some(converter) = resolve_converter(t, field, &label)? {
        let cctx = ConverterContext { endian, options: ctx.options };
        return converter.write(writer, value, &cctx);
    }

    match &t.kind {
        TypeKind::Str => {
            let s = match value {
                Value::Str(s) => s.clone(),
                Value::Null => String::new(),
                other => format!("{other:?}"),
            };
            let encoding = t.text_encoding.unwrap_or(ScribeTextEncoding::Utf8);
            let payload = text::encode_string(&s, encoding, endian);
            write_framed(writer, &payload, t, env, endian, owner, field, &label)
        }
        TypeKind::Bytes => {
            let payload: &[u8] = match value {
                Value::Bytes(b) => b,
                Value::Null => &[],
                _ => return Err(ScribeError::format(format!("{label} expects a Bytes value"))),
            };
            write_framed(writer, payload, t, env, endian, owner, field, &label)
        }
        TypeKind::Array(element) => {
            let items: &[Value] = match value {
                Value::List(items) => items,
                Value::Null => &[],
                _ => return Err(ScribeError::format(format!("{label} expects a List value"))),
            };
            let effective_prefix = t.length_prefix.unwrap_or(env.prefix);
            if let Some(f) = field {
                if let Some(fixed) = f.ty.fixed_length {
                    if items.len() != fixed {
                        return Err(ScribeError::format(format!(
                            "{label} expects exactly {fixed} elements but has {}.",
                            items.len()
                        )));
                    }
                } else if let Some(source) = &f.count_from {
                    let expected = owner_count(owner, source).unwrap_or(0);
                    if expected < 0 || expected as usize != items.len() {
                        return Err(ScribeError::format(format!(
                            "{label} CountFrom '{source}' is {expected} but the array has {} element(s).",
                            items.len()
                        )));
                    }
                } else {
                    writer.write_length_prefix(items.len(), effective_prefix, endian)?;
                }
            } else {
                writer.write_length_prefix(items.len(), effective_prefix, endian)?;
            }
            let elem_env = TypedEnv { endian, prefix: effective_prefix };
            for item in items {
                write_typed(writer, element, item, elem_env, ctx, None, None)?;
            }
            Ok(())
        }
        TypeKind::Model(model) => {
            let row_value = match value {
                Value::Model(r) => r,
                _ => return Err(ScribeError::format(format!("{label} expects a nested model value"))),
            };
            write_model(writer, model, row_value, &ctx.deeper())
        }
        TypeKind::Union(union) => {
            let (tag, case_row) = match value {
                Value::Union { tag, value } => (*tag, (**value).clone()),
                _ => return Err(ScribeError::format(format!("{label} expects a union value"))),
            };
            let case_model = union.case(tag).ok_or_else(|| {
                ScribeError::format(format!("{label}: unknown union tag {tag} for union '{}'.", union.name))
            })?;
            writer.write_var_uint32(tag);
            write_model(writer, case_model, &case_row, &ctx.deeper())
        }
        TypeKind::Custom => Err(ScribeError::format(format!("{label}: type 'custom' needs a converter"))),
        TypeKind::Scalar(scalar) => write_scalar(writer, *scalar, t.format, endian, value),
        TypeKind::Enum(def) => crate::primitives::write_enum(writer, def.underlying, t.format, endian, value),
    }
}

#[allow(clippy::too_many_arguments)]
fn write_framed(
    writer: &mut WireWriter,
    payload: &[u8],
    t: &TypeOptions,
    env: TypedEnv,
    endian: Endian,
    owner: Option<&Row>,
    field: Option<&FieldDef>,
    label: &str,
) -> Result<()> {
    if let Some(f) = field {
        if let Some(fixed) = f.ty.fixed_length {
            let n = payload.len().min(fixed);
            writer.write_bytes(&payload[..n]);
            for _ in n..fixed {
                writer.write_u8(0);
            }
            return Ok(());
        }
        if let Some(source) = &f.count_from {
            let expected = owner_count(owner, source).unwrap_or(0);
            if expected < 0 || expected as usize != payload.len() {
                return Err(ScribeError::format(format!(
                    "{label} CountFrom '{source}' is {expected} but the payload has {} byte(s).",
                    payload.len()
                )));
            }
            writer.write_bytes(payload);
            return Ok(());
        }
    }
    let prefix = t.length_prefix.unwrap_or(env.prefix);
    writer.write_length_prefix(payload.len(), prefix, endian)?;
    writer.write_bytes(payload);
    Ok(())
}

/// Reads one typed value written by [`write_typed`].
pub fn read_typed(
    reader: &mut WireReader,
    t: &TypeOptions,
    env: TypedEnv,
    ctx: &CodecContext,
    owner: Option<&Row>,
    field: Option<&FieldDef>,
) -> Result<Value> {
    let endian = t.endian.unwrap_or(env.endian);
    let label = field.map(|f| format!("member '{}'", f.name)).unwrap_or_else(|| "element".to_string());

    if let Some(converter) = resolve_converter(t, field, &label)? {
        let cctx = ConverterContext { endian, options: ctx.options };
        return converter.read(reader, &cctx);
    }

    match &t.kind {
        TypeKind::Str => {
            let encoding = t.text_encoding.unwrap_or(ScribeTextEncoding::Utf8);
            if let Some(fixed) = field.and_then(|f| f.ty.fixed_length) {
                let payload = reader.read_bytes(fixed)?;
                return Ok(Value::Str(decode_fixed_text(&payload, encoding)));
            }
            let count = read_count(reader, t, env, endian, owner, field, &label)?;
            let payload = reader.read_bytes(count)?;
            Ok(Value::Str(text::decode_string(&payload, encoding, endian)?))
        }
        TypeKind::Bytes => {
            if let Some(fixed) = field.and_then(|f| f.ty.fixed_length) {
                return Ok(Value::Bytes(reader.read_bytes(fixed)?));
            }
            let count = read_count(reader, t, env, endian, owner, field, &label)?;
            Ok(Value::Bytes(reader.read_bytes(count)?))
        }
        TypeKind::Array(element) => {
            let effective_prefix = t.length_prefix.unwrap_or(env.prefix);
            let count: usize = if let Some(fixed) = field.and_then(|f| f.ty.fixed_length) {
                fixed
            } else if let Some(f) = field {
                if let Some(source) = &f.count_from {
                    let c = owner_count(owner, source);
                    match c {
                        Some(v) if v >= 0 => v as usize,
                        _ => {
                            return Err(ScribeError::format(format!(
                                "{label} CountFrom '{source}' is not a valid count ({:?}).",
                                c
                            )))
                        }
                    }
                } else {
                    reader.read_length_prefix(effective_prefix, endian)?
                }
            } else {
                reader.read_length_prefix(effective_prefix, endian)?
            };
            let elem_env = TypedEnv { endian, prefix: effective_prefix };
            let mut out = Vec::with_capacity(count.min(1024));
            for _ in 0..count {
                out.push(read_typed(reader, element, elem_env, ctx, None, None)?);
            }
            Ok(Value::List(out))
        }
        TypeKind::Model(model) => Ok(Value::Model(read_model(reader, model, &ctx.deeper())?)),
        TypeKind::Union(union) => {
            let tag = reader.read_var_uint32()?;
            let case_model = union.case(tag).ok_or_else(|| {
                ScribeError::format(format!("Unknown union tag {tag} for union '{}'.", union.name))
            })?;
            let case_model = case_model.clone();
            let value = read_model(reader, &case_model, &ctx.deeper())?;
            Ok(Value::Union { tag, value: Box::new(value) })
        }
        TypeKind::Custom => Err(ScribeError::format(format!("{label}: type 'custom' needs a converter"))),
        TypeKind::Scalar(scalar) => read_scalar(reader, *scalar, t.format, endian),
        TypeKind::Enum(def) => crate::primitives::read_enum(reader, def.underlying, t.format, endian),
    }
}

fn read_count(
    reader: &mut WireReader,
    t: &TypeOptions,
    env: TypedEnv,
    endian: Endian,
    owner: Option<&Row>,
    field: Option<&FieldDef>,
    label: &str,
) -> Result<usize> {
    if let Some(f) = field {
        if let Some(source) = &f.count_from {
            return match owner_count(owner, source) {
                Some(v) if v >= 0 => Ok(v as usize),
                other => Err(ScribeError::format(format!(
                    "{label} CountFrom '{source}' is not a valid count ({other:?})."
                ))),
            };
        }
    }
    let prefix = t.length_prefix.unwrap_or(env.prefix);
    if prefix == ScribeLengthPrefix::None {
        return Err(ScribeError::format(format!(
            "{label} uses ScribeLengthPrefix.None without FixedLength/CountFrom; its length cannot be framed."
        )));
    }
    reader.read_length_prefix(prefix, endian)
}

/// Fixed-length string decode: cut at the first NUL byte/code-unit
/// (mirrors the .NET backend; zero padding is not part of the string).
pub fn decode_fixed_text(bytes: &[u8], encoding: ScribeTextEncoding) -> String {
    match encoding {
        ScribeTextEncoding::Utf16Le | ScribeTextEncoding::Utf16Be => {
            let endian = if encoding == ScribeTextEncoding::Utf16Le {
                Endian::Little
            } else {
                Endian::Big
            };
            let mut end = bytes.len() & !1;
            let mut i = 0;
            while i + 1 < bytes.len() {
                if bytes[i] == 0 && bytes[i + 1] == 0 {
                    end = i;
                    break;
                }
                i += 2;
            }
            if end == 0 {
                String::new()
            } else {
                text::decode_string(&bytes[..end], encoding, endian).unwrap_or_default()
            }
        }
        _ => {
            let cut = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
            text::decode_string(&bytes[..cut], encoding, Endian::Little).unwrap_or_default()
        }
    }
}
