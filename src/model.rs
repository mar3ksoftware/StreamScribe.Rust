//! Model definitions and the serialize/deserialize walk (WIRE-SPEC §§1, 6, 8,
//! 10, 12): fields in ascending order, bit groups, When-gated members,
//! trailing Optionals, PadAfter, depth/length caps.

use crate::bitfields::*;
use crate::errors::*;
use crate::reader::WireReader;
use crate::typed::{read_typed, write_typed, TypedEnv};
use crate::types::*;
use crate::when::*;
use crate::writer::WireWriter;
use std::collections::HashSet;

/// Fields sorted by (order, bitOffset).
pub fn sort_fields(fields: &[FieldDef]) -> Vec<FieldDef> {
    let mut out: Vec<FieldDef> = fields.to_vec();
    out.sort_by(|a, b| {
        a.order
            .cmp(&b.order)
            .then(a.bit_offset.unwrap_or(0).cmp(&b.bit_offset.unwrap_or(0)))
    });
    out
}

/// Groups consecutive same-order bit fields (a group is a bit group when it
/// has >1 member or its single member carries a bit width).
pub fn group_fields(fields: &[FieldDef]) -> Vec<Vec<FieldDef>> {
    let mut groups: Vec<Vec<FieldDef>> = Vec::new();
    for field in fields {
        let joins_last = groups
            .last()
            .map(|g: &Vec<FieldDef>| g[0].order == field.order && field.bit_width.is_some())
            .unwrap_or(false);
        if joins_last {
            groups.last_mut().unwrap().push(field.clone());
        } else {
            groups.push(vec![field.clone()]);
        }
    }
    groups
}

fn is_bit_group(group: &[FieldDef]) -> bool {
    group.len() > 1 || group[0].bit_width.is_some()
}

fn validate_type_ready(t: &TypeOptions, label: &str) -> Result<()> {
    match &t.kind {
        TypeKind::Scalar(_) | TypeKind::Str | TypeKind::Bytes => Ok(()),
        TypeKind::Model(_) => Ok(()),
        TypeKind::Union(_) => Ok(()),
        TypeKind::Enum(_) => Ok(()),
        TypeKind::Array(element) => validate_type_ready(element, &format!("{label}[]")),
        TypeKind::Custom => {
            if t.converter.is_none() && t.converter_name.is_none() {
                Err(ScribeError::format(format!("{label}: type 'custom' needs a converter.")))
            } else {
                Ok(())
            }
        }
    }
}

/// Validates a model definition (names, bit groups, When sources), sorts its
/// fields, and returns the definition to pass to serialize/deserialize.
pub fn define_model(def: ModelDef) -> Result<ModelDef> {
    if def.name.is_empty() {
        return Err(ScribeError::format("defineModel expects { name, fields: [...] }."));
    }
    let fields = sort_fields(&def.fields);
    let mut names: HashSet<&str> = HashSet::new();
    let sorted_model = ModelDef { fields: fields.clone(), ..def.clone() };
    for field in &fields {
        if !names.insert(field.name.as_str()) {
            return Err(ScribeError::format(format!(
                "Duplicate member name '{}' in model '{}'.",
                field.name, def.name
            )));
        }
        validate_type_ready(&field.ty, &field.name)?;
        if field.when.is_some() {
            let condition = parse_when(field, &sorted_model)?;
            let source_order = sorted_model
                .field(&condition.source)
                .map(|f| f.order)
                .unwrap_or(0);
            if source_order >= field.order {
                return Err(ScribeError::format(format!(
                    "When on member '{}' refers to '{}', which must have a lower order.",
                    field.name, condition.source
                )));
            }
        }
    }
    for group in group_fields(&fields) {
        let order = group[0].order;
        if group.len() > 1 {
            for field in &group {
                if field.bit_width.is_none() {
                    // A whole member joining a bit group: the only legal
                    // multi-member same-order group is all-bit-fields. Mixed
                    // groups arise when a non-bit field shares the order.
                    return Err(ScribeError::format(format!(
                        "Order {order} in model '{}' mixes bit fields with whole members.",
                        def.name
                    )));
                }
                validate_bit_field(field, &def.name)?;
            }
            let endian0 = resolve_endian(&group[0].ty, &def);
            for field in &group {
                if resolve_endian(&field.ty, &def) != endian0 {
                    return Err(ScribeError::format(format!(
                        "Bit group at order {order} in model '{}' mixes endiannesses.",
                        def.name
                    )));
                }
            }
        } else if group[0].bit_width.is_some() {
            validate_bit_field(&group[0], &def.name)?;
        }
    }
    // Mixed bit/whole at one order (e.g. [whole@5, bit@5]): group_fields puts
    // the bit field alone or after the whole; detect directly.
    {
        let mut i = 0;
        while i < fields.len() {
            let order = fields[i].order;
            let mut j = i + 1;
            while j < fields.len() && fields[j].order == order {
                j += 1;
            }
            if j - i > 1 {
                let any_bit = fields[i..j].iter().any(|f| f.bit_width.is_some());
                let any_whole = fields[i..j].iter().any(|f| f.bit_width.is_none());
                if any_bit && any_whole {
                    return Err(ScribeError::format(format!(
                        "Order {order} in model '{}' mixes bit fields with whole members.",
                        def.name
                    )));
                }
            }
            i = j;
        }
    }
    // Duplicate whole-member orders.
    let mut seen: HashSet<u32> = HashSet::new();
    for group in group_fields(&fields) {
        if is_bit_group(&group) {
            continue;
        }
        if !seen.insert(group[0].order) {
            return Err(ScribeError::format(format!(
                "Duplicate order {} in model '{}'.",
                group[0].order, def.name
            )));
        }
    }
    Ok(ModelDef { fields, ..def })
}

fn write_field(
    writer: &mut WireWriter,
    field: &FieldDef,
    row: &Row,
    model: &ModelDef,
    ctx: &CodecContext,
) -> Result<()> {
    if let Some(_when) = &field.when {
        let condition = parse_when(field, model)?;
        if !evaluate_when(&condition, row) {
            return Ok(());
        }
    }
    let env = TypedEnv {
        endian: resolve_endian(&field.ty, model),
        prefix: resolve_prefix(&field.ty, model),
    };
    let value = row_get(row, &field.name).cloned().unwrap_or(Value::Null);
    write_typed(writer, &field.ty, &value, env, ctx, Some(row), Some(field))?;
    if field.pad_after > 0 {
        writer.write_padding(field.pad_after);
    }
    Ok(())
}

/// Writes a whole model value to a writer (depth-checked).
pub fn write_model(writer: &mut WireWriter, model: &ModelDef, row: &Row, ctx: &CodecContext) -> Result<()> {
    if ctx.depth > ctx.options.max_depth {
        return Err(ScribeError::format(format!(
            "Model '{}' exceeds the maximum nesting depth of {}.",
            model.name, ctx.options.max_depth
        )));
    }
    for group in group_fields(&sort_fields(&model.fields)) {
        if is_bit_group(&group) {
            write_bit_group(writer, &group, row, model)?;
        } else {
            write_field(writer, &group[0], row, model, ctx)?;
        }
    }
    Ok(())
}

/// Serializes a row against a model definition to wire bytes.
pub fn serialize(model: &ModelDef, row: &Row) -> Result<Vec<u8>> {
    serialize_with_options(model, row, ScribeOptions::default())
}

/// Serializes with explicit caps.
pub fn serialize_with_options(model: &ModelDef, row: &Row, options: ScribeOptions) -> Result<Vec<u8>> {
    let mut writer = WireWriter::new();
    let ctx = CodecContext { options, depth: 0 };
    write_model(&mut writer, model, row, &ctx)?;
    Ok(writer.into_bytes())
}

/// Serializes into an existing `WireWriter` at its current end.
pub fn write_object(writer: &mut WireWriter, model: &ModelDef, row: &Row, options: ScribeOptions) -> Result<()> {
    let ctx = CodecContext { options, depth: 0 };
    write_model(writer, model, row, &ctx)
}

/// Exact wire size (serializes into a scratch buffer and measures; allocates
/// the payload once — documented divergence from .NET's counting pass).
pub fn serialized_size(model: &ModelDef, row: &Row) -> Result<usize> {
    Ok(serialize(model, row)?.len())
}

/// Reads a whole model value from a reader (depth-checked).
pub fn read_model(reader: &mut WireReader, model: &ModelDef, ctx: &CodecContext) -> Result<Row> {
    if ctx.depth > ctx.options.max_depth {
        return Err(ScribeError::format(format!(
            "Model '{}' exceeds the maximum nesting depth of {}.",
            model.name, ctx.options.max_depth
        )));
    }
    let mut row: Row = Vec::new();
    let groups = group_fields(&sort_fields(&model.fields));
    let mut gi = 0;
    while gi < groups.len() {
        let group = &groups[gi];
        if is_bit_group(group) {
            read_bit_group(reader, group, model, &mut row)?;
            gi += 1;
            continue;
        }
        let field = &group[0];
        if field.when.is_some() {
            let condition = parse_when(field, model)?;
            if !evaluate_when(&condition, &row) {
                row.push((field.name.clone(), default_value_for(&field.ty)));
                gi += 1;
                continue;
            }
        }
        if field.optional && reader.at_end() {
            for rest_group in &groups[gi..] {
                for rest in rest_group {
                    row.push((rest.name.clone(), default_value_for(&rest.ty)));
                }
            }
            break;
        }
        let env = TypedEnv {
            endian: resolve_endian(&field.ty, model),
            prefix: resolve_prefix(&field.ty, model),
        };
        let value = read_typed(reader, &field.ty, env, ctx, Some(&row), Some(field))?;
        row.push((field.name.clone(), value));
        if field.pad_after > 0 {
            reader.skip(field.pad_after)?;
        }
        gi += 1;
    }
    Ok(row)
}

/// Deserializes wire bytes against a model definition.
pub fn deserialize(model: &ModelDef, bytes: &[u8]) -> Result<Row> {
    deserialize_with_options(model, bytes, ScribeOptions::default())
}

/// Deserializes with explicit caps (the reader cap comes from `options`).
pub fn deserialize_with_options(model: &ModelDef, bytes: &[u8], options: ScribeOptions) -> Result<Row> {
    let mut reader = WireReader::with_cap(bytes, options.max_array_length);
    read_object(&mut reader, model, options)
}

/// Deserializes from an existing reader at its current cursor.
pub fn read_object(reader: &mut WireReader, model: &ModelDef, options: ScribeOptions) -> Result<Row> {
    let ctx = CodecContext { options, depth: 0 };
    read_model(reader, model, &ctx)
}
