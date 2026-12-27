//! Debug tooling mirroring .NET `ScribeDebug`: wire baselines
//! (`dump_baseline`/`verify_baseline`/`baselines_match`) and `inspect`, the
//! annotated hex-dump that decodes bytes member by member with byte spans,
//! plus its structured form [`inspect_entries`].

use crate::converters::resolve_named_converter;
use crate::errors::*;
use crate::layout::LayoutTarget;
use crate::model::sort_fields;
use crate::primitives::{read_scalar, value_to_i64};
use crate::reader::WireReader;
use crate::times;
use crate::typed::decode_fixed_text;
use crate::types::*;
use crate::when::*;
use std::collections::{BTreeMap, HashMap, HashSet};

const BASELINE_HEADER_1: &str =
    "# StreamScribe wire baseline v1. Lines: 'Type.Member: Order' and 'Type#tag: Case'.";
const BASELINE_HEADER_2: &str =
    "# Regenerate with ScribeDebug.DumpBaseline() only for intentional protocol changes and review the diff.";

#[derive(Default)]
struct BaselineEntry {
    members: BTreeMap<String, i64>,
    cases: Vec<(i64, String)>,
}

fn parse_baseline(text: &str) -> Result<HashMap<String, BaselineEntry>> {
    let mut result: HashMap<String, BaselineEntry> = HashMap::new();
    for (i, raw_line) in text.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let colon = match line.rfind(':') {
            Some(c) => c,
            None => {
                return Err(ScribeError::format(format!(
                    "Malformed baseline line {}: '{line}'.",
                    i + 1
                )))
            }
        };
        let left = line[..colon].trim();
        let right = line[colon + 1..].trim();
        if let Some(hash) = left.find('#') {
            let union_name = &left[..hash];
            let tag: i64 = match left[hash + 1..].trim().parse() {
                Ok(v) => v,
                Err(_) => {
                    return Err(ScribeError::format(format!(
                        "Malformed baseline line {}: '{line}'.",
                        i + 1
                    )))
                }
            };
            if right.is_empty() {
                return Err(ScribeError::format(format!(
                    "Malformed baseline line {}: '{line}'.",
                    i + 1
                )));
            }
            result
                .entry(union_name.to_string())
                .or_default()
                .cases
                .push((tag, right.to_string()));
        } else {
            let dot = match left.rfind('.') {
                Some(d) => d,
                None => {
                    return Err(ScribeError::format(format!(
                        "Malformed baseline line {}: '{line}'.",
                        i + 1
                    )))
                }
            };
            let order: i64 = match right.parse() {
                Ok(v) => v,
                Err(_) => {
                    return Err(ScribeError::format(format!(
                        "Malformed baseline line {}: '{line}'.",
                        i + 1
                    )))
                }
            };
            let type_name = &left[..dot];
            let member_name = &left[dot + 1..];
            result
                .entry(type_name.to_string())
                .or_default()
                .members
                .insert(member_name.to_string(), order);
        }
    }
    Ok(result)
}

fn nested_plans_of(t: &TypeOptions, out: &mut Vec<LayoutTarget>) {
    match &t.kind {
        TypeKind::Model(m) => out.push(LayoutTarget::Model((**m).clone())),
        TypeKind::Union(u) => out.push(LayoutTarget::Union((**u).clone())),
        TypeKind::Array(element) => nested_plans_of(element, out),
        _ => {}
    }
}

fn collect_baseline_plans(roots: &[LayoutTarget]) -> Vec<LayoutTarget> {
    let mut ordered: Vec<LayoutTarget> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut queue: Vec<LayoutTarget> = Vec::new();
    let try_add = |plan: LayoutTarget, ordered: &mut Vec<LayoutTarget>, queue: &mut Vec<LayoutTarget>, seen: &mut HashSet<String>| {
        if seen.insert(plan.name().to_string()) {
            ordered.push(plan.clone());
            queue.push(plan);
        }
    };
    for root in roots {
        try_add(root.clone(), &mut ordered, &mut queue, &mut seen);
    }
    let mut head = 0;
    while head < queue.len() {
        let current = queue[head].clone();
        head += 1;
        match &current {
            LayoutTarget::Union(union) => {
                for (_tag, case_model) in &union.cases {
                    try_add(
                        LayoutTarget::Model((**case_model).clone()),
                        &mut ordered,
                        &mut queue,
                        &mut seen,
                    );
                }
            }
            LayoutTarget::Model(model) => {
                for field in &model.fields {
                    let mut nested = Vec::new();
                    nested_plans_of(&field.ty, &mut nested);
                    for plan in nested {
                        try_add(plan, &mut ordered, &mut queue, &mut seen);
                    }
                }
            }
        }
    }
    ordered
}

/// Dumps the wire baseline for protocol entry points: one sorted line per
/// member (`Type.Member: Order`) and per union case (`Type#tag: Case`), with
/// nested and case types followed transitively. LF endings, no trailing
/// newline.
pub fn dump_baseline(roots: &[LayoutTarget]) -> String {
    let mut ordered = collect_baseline_plans(roots);
    ordered.sort_by(|a, b| a.name().cmp(b.name()));
    let mut lines: Vec<String> = vec![
        BASELINE_HEADER_1.to_string(),
        BASELINE_HEADER_2.to_string(),
    ];
    for plan in &ordered {
        match plan {
            LayoutTarget::Union(union) => {
                let mut cases = union.cases.clone();
                cases.sort_by_key(|(tag, _)| *tag);
                for (tag, case_model) in &cases {
                    lines.push(format!("{}#{}: {}", union.name, tag, case_model.name));
                }
            }
            LayoutTarget::Model(model) => {
                let mut members = sort_fields(&model.fields);
                members.sort_by(|a, b| a.order.cmp(&b.order).then(a.name.cmp(&b.name)));
                for member in &members {
                    lines.push(format!("{}.{}: {}", model.name, member.name, member.order));
                }
            }
        }
    }
    lines.join("\n")
}

fn format_cases(cases: &BTreeMap<i64, String>) -> String {
    cases
        .iter()
        .map(|(tag, name)| format!("{tag}:{name}"))
        .collect::<Vec<_>>()
        .join(",")
}

/// Verifies a checked-in baseline against the current models. Removing a
/// type or member, renumbering, changing a union case set, or adding a
/// required member throws; adding an optional member and new model types
/// are allowed.
pub fn verify_baseline(baseline_text: &str, roots: &[LayoutTarget]) -> Result<()> {
    let baseline = parse_baseline(baseline_text)?;
    let mut current: HashMap<String, LayoutTarget> = HashMap::new();
    for plan in collect_baseline_plans(roots) {
        current.insert(plan.name().to_string(), plan);
    }
    let mut problems: Vec<String> = Vec::new();
    for (type_name, base_entry) in &baseline {
        let plan = match current.get(type_name) {
            Some(p) => p,
            None => {
                problems.push(format!(
                    "Type '{type_name}' is in the baseline but no longer reachable from the protocol roots."
                ));
                continue;
            }
        };
        let fields: &[FieldDef] = match plan {
            LayoutTarget::Model(m) => &m.fields,
            LayoutTarget::Union(_) => &[],
        };
        for (member_name, base_order) in &base_entry.members {
            match fields.iter().find(|f| &f.name == member_name) {
                None => problems.push(format!(
                    "Member '{type_name}.{member_name}' was removed (baseline order {base_order})."
                )),
                Some(member) if member.order as i64 != *base_order => problems.push(format!(
                    "Member '{type_name}.{member_name}' moved from order {base_order} to {}. Renumbering breaks the wire format.",
                    member.order
                )),
                _ => {}
            }
        }
        for member in fields {
            if !base_entry.members.contains_key(&member.name) && !member.optional {
                problems.push(format!(
                    "Member '{type_name}.{}' (order {}) is new and required. Only optional members may be added.",
                    member.name, member.order
                ));
            }
        }
        let mut base_cases: BTreeMap<i64, String> = BTreeMap::new();
        for (tag, name) in &base_entry.cases {
            base_cases.insert(*tag, name.clone());
        }
        let mut current_cases: BTreeMap<i64, String> = BTreeMap::new();
        if let LayoutTarget::Union(union) = plan {
            for (tag, case_model) in &union.cases {
                current_cases.insert(*tag as i64, case_model.name.clone());
            }
        }
        if base_cases != current_cases {
            problems.push(format!(
                "Union '{type_name}' changed case set (baseline [{}], now [{}]). Case changes break the wire format.",
                format_cases(&base_cases),
                format_cases(&current_cases)
            ));
        }
    }
    if !problems.is_empty() {
        return Err(ScribeError::format(format!(
            "Wire baseline drift detected:\n- {}",
            problems.join("\n- ")
        )));
    }
    Ok(())
}

/// Checks whether two saved baselines record the same member orders and
/// union case sets (ignores line order and comments).
pub fn baselines_match(expected: &str, actual: &str) -> Result<bool> {
    let left = parse_baseline(expected)?;
    let right = parse_baseline(actual)?;
    if left.len() != right.len() {
        return Ok(false);
    }
    for (type_name, entry) in &left {
        let other = match right.get(type_name) {
            Some(o) => o,
            None => return Ok(false),
        };
        if entry.members.len() != other.members.len() {
            return Ok(false);
        }
        for (member, order) in &entry.members {
            if other.members.get(member) != Some(order) {
                return Ok(false);
            }
        }
        let mut a_cases = entry.cases.clone();
        let mut b_cases = other.cases.clone();
        a_cases.sort();
        b_cases.sort();
        if a_cases != b_cases {
            return Ok(false);
        }
    }
    Ok(true)
}

// ---------------------------------------------------------------------------
// Inspect walk.
// ---------------------------------------------------------------------------

const MAX_INSPECT_LINES: usize = 20000;
const MAX_INSPECT_HEX_BYTES: usize = 16;
const MAX_INSPECT_PREVIEW_CHARS: usize = 48;

/// One structured row of an inspect walk.
#[derive(Debug, Clone, PartialEq)]
pub struct ScribeInspectEntry {
    /// Byte offset where this entry starts, or -1 for markers.
    pub offset: i64,
    /// End offset (exclusive), or -1 for markers.
    pub end_offset: i64,
    /// Dotted member path (empty only for the cap marker).
    pub path: String,
    /// Encoding description; markers carry the note without angle brackets.
    pub description: String,
    /// Decoded-value preview exactly as the text dump renders it.
    pub preview: Option<String>,
    /// Whether this entry is a marker rather than a decoded member.
    pub is_marker: bool,
}

fn clr_short(s: ScalarType) -> &'static str {
    match s {
        ScalarType::Bool => "Boolean",
        ScalarType::Byte => "Byte",
        ScalarType::SByte => "SByte",
        ScalarType::Int16 => "Int16",
        ScalarType::UInt16 => "UInt16",
        ScalarType::Char => "Char",
        ScalarType::Int32 => "Int32",
        ScalarType::UInt32 => "UInt32",
        ScalarType::Int64 => "Int64",
        ScalarType::UInt64 => "UInt64",
        ScalarType::Float16 => "Half",
        ScalarType::Float32 => "Single",
        ScalarType::Float64 => "Double",
        ScalarType::Guid => "Guid",
        ScalarType::DateTime => "DateTime",
        ScalarType::TimeSpan => "TimeSpan",
        ScalarType::DateTimeOffset => "DateTimeOffset",
        ScalarType::Decimal => "Decimal",
    }
}

fn format_name_of(format: IntFormat) -> &'static str {
    match format {
        IntFormat::Default => "Default",
        IntFormat::UInt24 => "UInt24",
        IntFormat::Int24 => "Int24",
        IntFormat::UInt48 => "UInt48",
        IntFormat::Int48 => "Int48",
        IntFormat::VarUInt32 => "VarUInt32",
        IntFormat::VarInt32 => "VarInt32",
        IntFormat::SevenBit => "SevenBit",
    }
}

fn prefix_name(prefix: ScribeLengthPrefix) -> &'static str {
    match prefix {
        ScribeLengthPrefix::VarUInt32 => "VarUInt32",
        ScribeLengthPrefix::U8 => "U8",
        ScribeLengthPrefix::U16 => "U16",
        ScribeLengthPrefix::U32 => "U32",
        ScribeLengthPrefix::None => "None",
    }
}

fn encoding_name_of(encoding: ScribeTextEncoding) -> &'static str {
    match encoding {
        ScribeTextEncoding::Utf8 => "Utf8",
        ScribeTextEncoding::Ascii => "Ascii",
        ScribeTextEncoding::Latin1 => "Latin1",
        ScribeTextEncoding::Utf16Le => "Utf16",
        ScribeTextEncoding::Utf16Be => "Utf16BE",
    }
}

fn endian_name(endian: Endian) -> &'static str {
    if endian.is_little() {
        "Little"
    } else {
        "Big"
    }
}

fn truncate_preview(text: &str) -> String {
    if text.chars().count() > MAX_INSPECT_PREVIEW_CHARS {
        let cut: String = text.chars().take(MAX_INSPECT_PREVIEW_CHARS).collect();
        format!("{cut}…")
    } else {
        text.to_string()
    }
}

fn hex_preview(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return "<empty>".to_string();
    }
    let shown = bytes.len().min(8);
    let mut hex = String::new();
    for b in &bytes[..shown] {
        hex.push_str(&format!("{b:02x}"));
    }
    if bytes.len() > 8 {
        hex.push('…');
    }
    hex
}

fn format_float(f: f64) -> String {
    // Mirrors the ports' JS-style rendering for ordinary values.
    if f == f.trunc() && f.is_finite() && f.abs() < 1e21 {
        format!("{}", f as i64)
    } else {
        format!("{f}")
    }
}

fn preview_value(value: &Value, hint: Option<ScalarType>) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Bytes(b) => truncate_preview(&format!("byte[{}] {}", b.len(), hex_preview(b))),
        Value::Str(s) => {
            if matches!(hint, Some(ScalarType::Decimal) | Some(ScalarType::Guid) | Some(ScalarType::Char)) {
                truncate_preview(s)
            } else {
                let escaped = s.replace('\\', "\\\\").replace('"', "\\\"");
                format!("\"{}\"", truncate_preview(&escaped))
            }
        }
        Value::Bool(b) => {
            if *b {
                "True".to_string()
            } else {
                "False".to_string()
            }
        }
        Value::Int(i) => {
            if hint == Some(ScalarType::TimeSpan) {
                truncate_preview(&times::format_timespan_ticks(*i))
            } else if hint == Some(ScalarType::DateTime) {
                truncate_preview(&times::format_datetime_ticks(*i))
            } else if hint == Some(ScalarType::Char) {
                match char::from_u32(*i as u32) {
                    Some(c) => truncate_preview(&c.to_string()),
                    None => truncate_preview(&i.to_string()),
                }
            } else {
                truncate_preview(&i.to_string())
            }
        }
        Value::UInt(u) => truncate_preview(&u.to_string()),
        Value::Float(f) => truncate_preview(&format_float(*f)),
        Value::Float16(bits) => truncate_preview(&format_float(crate::float16::f16_bits_to_f64(*bits))),
        Value::Guid(g) => truncate_preview(&g.to_string()),
        Value::Decimal(d) => truncate_preview(&d.to_plain_string()),
        Value::DateTimeTicks(t) => truncate_preview(&times::format_datetime_ticks(*t)),
        Value::TimeSpanTicks(t) => truncate_preview(&times::format_timespan_ticks(*t)),
        Value::DateTimeOffset(dto) => {
            let local = times::format_datetime_ticks(dto.clock_ticks());
            let sign = if dto.offset_minutes < 0 { '-' } else { '+' };
            let abs = (dto.offset_minutes as i32).abs();
            truncate_preview(&format!("{local}{sign}{:02}:{:02}", abs / 60, abs % 60))
        }
        Value::Model(_) => truncate_preview("<model>"),
        Value::List(_) => truncate_preview("<list>"),
        Value::Union { .. } => truncate_preview("<union>"),
        Value::Custom(_) => truncate_preview("<custom>"),
    }
}

struct FatalInspect(ScribeError);

struct InspectWalk<'a> {
    reader: &'a mut WireReader,
    data: &'a [u8],
    options: ScribeOptions,
    output: String,
    entries: Vec<ScribeInspectEntry>,
    lines: usize,
    capped: bool,
}

impl<'a> InspectWalk<'a> {
    fn hex_span(&self, start: usize, end: usize) -> String {
        let from = start.min(self.data.len());
        let to = end.min(self.data.len());
        if to <= from {
            return String::new();
        }
        let slice = &self.data[from..to];
        let shown = slice.len().min(MAX_INSPECT_HEX_BYTES);
        let mut hex = String::new();
        for b in &slice[..shown] {
            hex.push_str(&format!("{b:02x}"));
        }
        if slice.len() > MAX_INSPECT_HEX_BYTES {
            hex.push('…');
        }
        hex
    }

    fn cap(&mut self) {
        self.capped = true;
        self.output.push_str("<... truncated: too many entries>\n");
        self.entries.push(ScribeInspectEntry {
            offset: -1,
            end_offset: -1,
            path: String::new(),
            description: "truncated: too many entries".to_string(),
            preview: None,
            is_marker: true,
        });
    }

    fn line(&mut self, start: usize, end: usize, path: &str, description: &str, preview: Option<String>) {
        if self.capped {
            return;
        }
        if self.lines >= MAX_INSPECT_LINES {
            self.cap();
            return;
        }
        self.lines += 1;
        self.entries.push(ScribeInspectEntry {
            offset: start as i64,
            end_offset: end as i64,
            path: path.to_string(),
            description: description.to_string(),
            preview: preview.clone(),
            is_marker: false,
        });
        let mut text = format!("{:04x}..{:04x}  {} : {}", start, end, path, description);
        if let Some(p) = &preview {
            text.push_str(&format!(" = {p}"));
        }
        let hex = self.hex_span(start, end);
        if !hex.is_empty() {
            text.push_str(&format!("  | {hex}"));
        }
        self.output.push_str(&text);
        self.output.push('\n');
    }

    fn marker(&mut self, path: &str, note: &str) {
        if self.capped {
            return;
        }
        if self.lines >= MAX_INSPECT_LINES {
            self.cap();
            return;
        }
        self.lines += 1;
        self.entries.push(ScribeInspectEntry {
            offset: -1,
            end_offset: -1,
            path: path.to_string(),
            description: note.to_string(),
            preview: None,
            is_marker: true,
        });
        self.output.push_str(&format!("----..----  {path} : <{note}>\n"));
    }

    fn owner_row(&self, fields: &[FieldDef], values: &[Option<Value>]) -> Row {
        fields
            .iter()
            .zip(values.iter())
            .map(|(f, v)| (f.name.clone(), v.clone().unwrap_or(Value::Null)))
            .collect()
    }

    fn count_from_value(&self, field: &FieldDef, fields: &[FieldDef], values: &[Option<Value>]) -> Result<usize> {
        let raw = fields
            .iter()
            .position(|f| Some(&f.name) == field.count_from.as_ref())
            .and_then(|idx| values[idx].as_ref())
            .and_then(value_to_i64);
        match raw {
            Some(v) if v >= 0 => Ok(v as usize),
            _ => Err(ScribeError::format(format!(
                "CountFrom '{}' is not a valid count.",
                field.count_from.clone().unwrap_or_default()
            ))),
        }
    }

    fn framing_of(&self, field: &FieldDef, model: &ModelDef) -> String {
        if let Some(fixed) = field.ty.fixed_length {
            return format!("fixed {fixed}");
        }
        if let Some(source) = &field.count_from {
            return format!("count from {source}");
        }
        format!("prefix {}", prefix_name(resolve_prefix(&field.ty, model)))
    }

    fn plan(&mut self, target: &LayoutTarget, path: &str, depth: usize) -> std::result::Result<(), FatalInspect> {
        if depth > self.options.max_depth {
            return Err(FatalInspect(ScribeError::format(format!(
                "Maximum deserialization depth {} exceeded at '{path}'. The data is nested deeper than allowed.",
                self.options.max_depth
            ))));
        }
        match target {
            LayoutTarget::Union(union) => {
                let start = self.reader.position();
                let tag = self.reader.read_var_uint32().map_err(wrap)?;
                let end = self.reader.position();
                let case_model = union.case(tag).ok_or_else(|| {
                    FatalInspect(ScribeError::format(format!(
                        "Unknown union tag {tag} for '{}'. The peer speaks a newer protocol version; update this end.",
                        union.name
                    )))
                })?;
                let case_name = case_model.name.clone();
                let case_target = LayoutTarget::Model(case_model.clone());
                self.line(start, end, path, "union tag", Some(format!("{tag} ({case_name})")));
                self.plan(&case_target, path, depth + 1)
            }
            LayoutTarget::Model(model) => {
                let fields = sort_fields(&model.fields);
                let mut values: Vec<Option<Value>> = vec![None; fields.len()];
                let mut i = 0usize;
                while i < fields.len() {
                    let field = fields[i].clone();
                    if field.bit_width.is_some() {
                        let group: Vec<FieldDef> = fields
                            .iter()
                            .filter(|f| f.order == field.order && f.bit_width.is_some())
                            .cloned()
                            .collect();
                        let endian = resolve_endian(&group[0].ty, model);
                        let storage = bit_storage(&group);
                        let start = self.reader.position();
                        let packed = self.read_unit(storage, endian).map_err(wrap)?;
                        let end = self.reader.position();
                        for (k, gf) in group.iter().enumerate() {
                            let value = decode_bits(packed, gf);
                            values[i + k] = Some(value.clone());
                            self.line(
                                start,
                                end,
                                &format!("{path}.{}", gf.name),
                                &format!(
                                    "bits {}+{} of {} ({})",
                                    gf.bit_offset.unwrap_or(0),
                                    gf.bit_width.unwrap_or(0),
                                    storage,
                                    endian_name(endian)
                                ),
                                Some(preview_value(&value, Some(bitfield_scalar_of(gf)))),
                            );
                        }
                        i += group.len();
                        continue;
                    }
                    if field.optional && self.reader.remaining() == 0 {
                        self.marker(&format!("{path}.{}", field.name), "absent: end of input");
                        break;
                    }
                    if field.when.is_some() {
                        let condition = parse_when(&field, model).map_err(wrap)?;
                        let owner = self.owner_row(&fields, &values);
                        if !evaluate_when(&condition, &owner) {
                            let canonical = canonical_when(&field, model).map_err(wrap)?;
                            let note = if condition.op == WhenOp::Truthy {
                                format!("absent: When '{canonical}' was not true")
                            } else {
                                format!("absent: condition '{canonical}' was not satisfied")
                            };
                            self.marker(&format!("{path}.{}", field.name), &note);
                            i += 1;
                            continue;
                        }
                    }
                    values[i] = self.member(&field, model, path, &fields, &values, depth).map_err(wrap)?;
                    if field.pad_after > 0 {
                        let pad_start = self.reader.position();
                        self.reader.skip(field.pad_after).map_err(wrap)?;
                        let pad_end = self.reader.position();
                        self.line(pad_start, pad_end, &format!("{path}.{}", field.name), &format!("pad {}", field.pad_after), None);
                    }
                    i += 1;
                }
                Ok(())
            }
        }
    }

    fn read_unit(&mut self, storage: u32, endian: Endian) -> Result<u64> {
        Ok(match storage {
            8 => self.reader.read_u8()? as u64,
            16 => self.reader.read_u16(endian)? as u64,
            32 => self.reader.read_u32(endian)? as u64,
            _ => self.reader.read_u64(endian)?,
        })
    }

    fn member(
        &mut self,
        field: &FieldDef,
        model: &ModelDef,
        path: &str,
        fields: &[FieldDef],
        values: &[Option<Value>],
        depth: usize,
    ) -> Result<Option<Value>> {
        let at = format!("{path}.{}", field.name);
        let endian = resolve_endian(&field.ty, model);
        let hint: Option<ScalarType> = match &field.ty.kind {
            TypeKind::Enum(def) => Some(def.underlying),
            TypeKind::Scalar(s) => Some(*s),
            _ => None,
        };
        let ctx = ConverterContext { endian, options: self.options };

        if let Some(name) = &field.ty.converter_name {
            if field.ty.converter.is_none() {
                let start = self.reader.position();
                let converter = resolve_named_converter(name, type_name_of_field(field), &field.name)?;
                let value = converter.read(self.reader, &ctx)?;
                let end = self.reader.position();
                self.line(start, end, &at, &format!("inline converter '{name}'"), Some(preview_value(&value, hint)));
                return Ok(Some(value));
            }
        }
        if let Some(converter) = &field.ty.converter {
            let start = self.reader.position();
            let value = converter.read(self.reader, &ctx)?;
            let end = self.reader.position();
            self.line(start, end, &at, &format!("converter {}", converter.name()), Some(preview_value(&value, hint)));
            return Ok(Some(value));
        }

        match &field.ty.kind {
            TypeKind::Str => {
                let start = self.reader.position();
                let encoding = field.ty.text_encoding.unwrap_or(ScribeTextEncoding::Utf8);
                let text = if let Some(fixed) = field.ty.fixed_length {
                    let payload = self.reader.read_bytes(fixed)?;
                    decode_fixed_text(&payload, encoding)
                } else {
                    let count = if field.count_from.is_some() {
                        self.count_from_value(field, fields, values)?
                    } else {
                        self.reader.read_length_prefix(resolve_prefix(&field.ty, model), endian)?
                    };
                    let payload = self.reader.read_bytes(count)?;
                    crate::text::decode_string(&payload, encoding, endian)?
                };
                let end = self.reader.position();
                self.line(
                    start,
                    end,
                    &at,
                    &format!("string ({}, {})", encoding_name_of(encoding), self.framing_of(field, model)),
                    Some(preview_value(&Value::Str(text.clone()), None)),
                );
                Ok(Some(Value::Str(text)))
            }
            TypeKind::Bytes => {
                let start = self.reader.position();
                let bytes = if let Some(fixed) = field.ty.fixed_length {
                    self.reader.read_bytes(fixed)?
                } else {
                    let count = if field.count_from.is_some() {
                        self.count_from_value(field, fields, values)?
                    } else {
                        self.reader.read_length_prefix(resolve_prefix(&field.ty, model), endian)?
                    };
                    self.reader.read_bytes(count)?
                };
                let end = self.reader.position();
                self.line(
                    start,
                    end,
                    &at,
                    &format!("bytes ({})", self.framing_of(field, model)),
                    Some(preview_value(&Value::Bytes(bytes.clone()), None)),
                );
                Ok(Some(Value::Bytes(bytes)))
            }
            TypeKind::Array(element) => {
                if depth + 1 > self.options.max_depth {
                    return Err(ScribeError::format(format!(
                        "Maximum deserialization depth {} exceeded at '{at}'. The data is nested deeper than allowed.",
                        self.options.max_depth
                    )));
                }
                let count_start = self.reader.position();
                let count = if let Some(fixed) = field.ty.fixed_length {
                    fixed
                } else if field.count_from.is_some() {
                    self.count_from_value(field, fields, values)?
                } else {
                    self.reader.read_length_prefix(resolve_prefix(&field.ty, model), endian)?
                };
                let kind_name = if field.ty.collection == CollectionKind::List { "list" } else { "array" };
                let count_end = self.reader.position();
                self.line(
                    count_start,
                    count_end,
                    &at,
                    &format!("{kind_name} of {} [{count}]", describe_element(field, element)),
                    None,
                );
                for n in 0..count {
                    self.element(field, element, model, &format!("{at}[{n}]"), depth + 1)?;
                }
                Ok(None)
            }
            TypeKind::Model(m) => {
                let pos = self.reader.position();
                self.line(pos, pos, &at, &format!("nested {}", m.name), None);
                let target = LayoutTarget::Model((**m).clone());
                self.plan(&target, &at, depth + 1).map_err(|f| f.0)?;
                Ok(None)
            }
            TypeKind::Union(u) => {
                let pos = self.reader.position();
                self.line(pos, pos, &at, &format!("nested {}", u.name), None);
                let target = LayoutTarget::Union((**u).clone());
                self.plan(&target, &at, depth + 1).map_err(|f| f.0)?;
                Ok(None)
            }
            TypeKind::Scalar(scalar) => {
                let start = self.reader.position();
                let value = read_scalar(self.reader, *scalar, field.ty.format, endian)?;
                let end = self.reader.position();
                self.line(start, end, &at, &describe_primitive(field, model), Some(preview_value(&value, hint)));
                Ok(Some(value))
            }
            TypeKind::Enum(def) => {
                let start = self.reader.position();
                let value = crate::primitives::read_enum(self.reader, def.underlying, field.ty.format, endian)?;
                let end = self.reader.position();
                self.line(start, end, &at, &describe_primitive(field, model), Some(preview_value(&value, hint)));
                Ok(Some(value))
            }
            TypeKind::Custom => Err(ScribeError::format(format!(
                "member '{}': type 'custom' needs a converter",
                field.name
            ))),
        }
    }

    fn element(
        &mut self,
        field: &FieldDef,
        element: &TypeOptions,
        model: &ModelDef,
        path: &str,
        depth: usize,
    ) -> Result<()> {
        let endian = resolve_endian(&field.ty, model);
        match &element.kind {
            TypeKind::Model(m) => {
                let pos = self.reader.position();
                self.line(pos, pos, path, &format!("nested {}", m.name), None);
                let target = LayoutTarget::Model((**m).clone());
                self.plan(&target, path, depth).map_err(|f| f.0)
            }
            TypeKind::Union(u) => {
                let pos = self.reader.position();
                self.line(pos, pos, path, &format!("nested {}", u.name), None);
                let target = LayoutTarget::Union((**u).clone());
                self.plan(&target, path, depth).map_err(|f| f.0)
            }
            TypeKind::Str => {
                let start = self.reader.position();
                let encoding = element.text_encoding.unwrap_or(ScribeTextEncoding::Utf8);
                let prefix = resolve_prefix(&field.ty, model);
                let count = self.reader.read_length_prefix(prefix, endian)?;
                let payload = self.reader.read_bytes(count)?;
                let text = crate::text::decode_string(&payload, encoding, endian)?;
                let end = self.reader.position();
                self.line(start, end, path, "string element", Some(preview_value(&Value::Str(text), None)));
                Ok(())
            }
            TypeKind::Scalar(scalar) => {
                let start = self.reader.position();
                let value = read_scalar(self.reader, *scalar, element.format, endian)?;
                let end = self.reader.position();
                let format_suffix = if field.ty.format != IntFormat::Default {
                    format!(", {}", format_name_of(field.ty.format))
                } else {
                    String::new()
                };
                let description = format!(
                    "{} ({}{})",
                    describe_element(field, element),
                    endian_name(endian),
                    format_suffix
                );
                self.line(start, end, path, &description, Some(preview_value(&value, Some(*scalar))));
                Ok(())
            }
            TypeKind::Enum(def) => {
                let start = self.reader.position();
                let value = crate::primitives::read_enum(self.reader, def.underlying, element.format, endian)?;
                let end = self.reader.position();
                let format_suffix = if field.ty.format != IntFormat::Default {
                    format!(", {}", format_name_of(field.ty.format))
                } else {
                    String::new()
                };
                let description = format!(
                    "{} ({}{})",
                    describe_element(field, element),
                    endian_name(endian),
                    format_suffix
                );
                self.line(start, end, path, &description, Some(preview_value(&value, Some(def.underlying))));
                Ok(())
            }
            TypeKind::Bytes => {
                let start = self.reader.position();
                let prefix = resolve_prefix(&field.ty, model);
                let count = self.reader.read_length_prefix(prefix, endian)?;
                let bytes = self.reader.read_bytes(count)?;
                let end = self.reader.position();
                self.line(start, end, path, "bytes element", Some(preview_value(&Value::Bytes(bytes), None)));
                Ok(())
            }
            TypeKind::Array(_) => Err(ScribeError::format("nested arrays are not supported in inspect elements")),
            TypeKind::Custom => Err(ScribeError::format("custom elements need a converter")),
        }
    }
}

fn wrap(e: ScribeError) -> FatalInspect {
    // Non-fatal errors pass through the walk as ScribeError; FatalInspect is
    // only for depth/unknown-tag failures synthesized above. To keep the
    // control flow simple, ordinary errors are wrapped and unwrapped by the
    // top-level handler, which distinguishes them by message class.
    FatalInspect(e)
}

fn bitfield_scalar_of(field: &FieldDef) -> ScalarType {
    crate::bitfields::bitfield_scalar(field)
}

fn bit_storage(group: &[FieldDef]) -> u32 {
    let mut highest = 0u32;
    for f in group {
        highest = highest.max(f.bit_offset.unwrap_or(0) + f.bit_width.unwrap_or(0));
    }
    if highest <= 8 {
        8
    } else if highest <= 16 {
        16
    } else if highest <= 32 {
        32
    } else {
        64
    }
}

fn decode_bits(unit: u64, field: &FieldDef) -> Value {
    let width = field.bit_width.unwrap_or(0);
    let offset = field.bit_offset.unwrap_or(0);
    let mask: u64 = if width >= 64 { u64::MAX } else { (1u64 << width) - 1 };
    let mut raw: i128 = ((unit >> offset) & mask) as i128;
    let scalar = bitfield_scalar_of(field);
    if matches!(field.ty.kind, TypeKind::Scalar(ScalarType::Bool)) {
        return Value::Bool(raw != 0);
    }
    if matches!(scalar, ScalarType::SByte | ScalarType::Int16 | ScalarType::Int32 | ScalarType::Int64)
        && width >= 1
        && raw >= (1i128 << (width - 1))
    {
        raw -= 1i128 << width;
    }
    match scalar {
        ScalarType::UInt64 => Value::UInt(raw as u64),
        ScalarType::Byte | ScalarType::UInt16 | ScalarType::UInt32 => Value::UInt(raw as u64),
        _ => Value::Int(raw as i64),
    }
}

fn short_name(full: &str) -> &str {
    match full.rfind('.') {
        Some(i) => &full[i + 1..],
        None => full,
    }
}

fn enum_short_name(t: &TypeOptions) -> String {
    match &t.kind {
        TypeKind::Enum(def) => {
            if def.name.is_empty() {
                clr_short(def.underlying).to_string()
            } else {
                short_name(&def.name).to_string()
            }
        }
        _ => clr_short(ScalarType::Int32).to_string(),
    }
}

fn describe_primitive(field: &FieldDef, model: &ModelDef) -> String {
    let endian = resolve_endian(&field.ty, model);
    let codec = match &field.ty.kind {
        TypeKind::Enum(def) => format!("enum {} as {}", enum_short_name(&field.ty), clr_short(def.underlying)),
        _ => clr_short(bitfield_scalar_of(field)).to_string(),
    };
    let format_suffix = if field.ty.format != IntFormat::Default {
        format!(", {}", format_name_of(field.ty.format))
    } else {
        String::new()
    };
    format!("{codec} ({}{format_suffix})", endian_name(endian))
}

fn describe_element(_field: &FieldDef, element: &TypeOptions) -> String {
    match &element.kind {
        TypeKind::Model(m) => m.name.clone(),
        TypeKind::Union(u) => u.name.clone(),
        TypeKind::Str => "string".to_string(),
        TypeKind::Enum(def) => format!("enum {} as {}", enum_short_name(element), clr_short(def.underlying)),
        TypeKind::Scalar(s) => clr_short(*s).to_string(),
        TypeKind::Bytes => "Byte[]".to_string(),
        TypeKind::Array(_) => format!("{}[]", describe_element(_field, match &element.kind { TypeKind::Array(e) => e, _ => element })),
        TypeKind::Custom => "Object".to_string(),
    }
}

fn type_name_of_field(field: &FieldDef) -> Option<&'static str> {
    // Named-converter type pinning uses the TS type spelling; only common
    // cases are distinguished here (pinning is opt-in).
    match &field.ty.kind {
        TypeKind::Str => Some("string"),
        TypeKind::Bytes => Some("bytes"),
        TypeKind::Scalar(s) => Some(s.as_str()),
        _ => None,
    }
}

fn inspect_core(target: &LayoutTarget, bytes: &[u8], options: ScribeOptions) -> Result<(String, Vec<ScribeInspectEntry>)> {
    let mut reader = WireReader::with_cap(bytes, options.max_array_length);
    let label = target.name().to_string();
    let mut walk = InspectWalk {
        reader: &mut reader,
        data: bytes,
        options,
        output: String::new(),
        entries: Vec::new(),
        lines: 0,
        capped: false,
    };
    let mut incomplete = false;
    match walk.plan(target, &label, 0) {
        Ok(()) => {}
        Err(FatalInspect(e)) => {
            let msg = e.message().to_string();
            if msg.contains("Maximum deserialization depth") || msg.contains("Unknown union tag") {
                return Err(e);
            }
            match &e {
                ScribeError::TruncatedInput(_) => {
                    walk.marker(&label, &format!("truncated: {msg}"));
                    incomplete = true;
                }
                ScribeError::Format(_) if !msg.contains("exceeds the maximum") => {
                    walk.marker(&label, &format!("malformed: {msg}"));
                    incomplete = true;
                }
                _ => return Err(e),
            }
        }
    }
    if !incomplete && !walk.capped && walk.reader.remaining() > 0 {
        let start = walk.reader.position();
        let remaining = walk.reader.remaining();
        walk.line(start, bytes.len(), &format!("{label}.<end>"), &format!("trailing {remaining} byte(s) ignored"), None);
    }
    let text = walk.output.trim_end_matches(['\n', '\r']).to_string();
    Ok((text, walk.entries))
}

/// Decodes `bytes` as `target` and describes every member's byte span,
/// encoding and decoded value (annotated hex-dump, LF endings).
/// Absent Optional/When members appear as `<absent: ...>` markers;
/// truncated/malformed input ends the dump with a marker instead of
/// throwing. Unknown union tags and depth violations throw.
pub fn inspect(target: &LayoutTarget, bytes: &[u8]) -> Result<String> {
    Ok(inspect_core(target, bytes, ScribeOptions::default())?.0)
}

/// [`inspect`] with explicit caps.
pub fn inspect_with_options(target: &LayoutTarget, bytes: &[u8], options: ScribeOptions) -> Result<String> {
    Ok(inspect_core(target, bytes, options)?.0)
}

/// The structured equivalent of [`inspect`]: one [`ScribeInspectEntry`] per
/// member, in stream order, with markers for absent/truncated data.
pub fn inspect_entries(target: &LayoutTarget, bytes: &[u8]) -> Result<Vec<ScribeInspectEntry>> {
    Ok(inspect_core(target, bytes, ScribeOptions::default())?.1)
}

/// [`inspect_entries`] with explicit caps.
pub fn inspect_entries_with_options(target: &LayoutTarget, bytes: &[u8], options: ScribeOptions) -> Result<Vec<ScribeInspectEntry>> {
    Ok(inspect_core(target, bytes, options)?.1)
}
