//! Wire-layout introspection (mirrors .NET `ScribeDebug.DumpLayout` /
//! `LayoutHash` and `ScribeProtocol`): a human-readable layout dump and a
//! stable FNV-1a fingerprint of everything that affects the wire bytes.
//! Hash parity with .NET holds when model/enum names are the .NET full type
//! names and scalar members use the CLR type names below (see README).

use crate::errors::*;
use crate::types::*;
use crate::when::*;

/// Thrown by [`ensure_compatible`] when a remote fingerprint differs
/// (the .NET `ScribeHandshakeException` analogue).
#[derive(Debug, Clone)]
pub struct ScribeHandshakeError {
    /// The local model's fingerprint.
    pub local_fingerprint: String,
    /// The remote fingerprint that was rejected.
    pub remote_fingerprint: String,
    message: String,
}

impl std::fmt::Display for ScribeHandshakeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for ScribeHandshakeError {}

fn clr_scalar(s: ScalarType) -> &'static str {
    match s {
        ScalarType::Bool => "System.Boolean",
        ScalarType::Byte => "System.Byte",
        ScalarType::SByte => "System.SByte",
        ScalarType::Int16 => "System.Int16",
        ScalarType::UInt16 => "System.UInt16",
        ScalarType::Char => "System.Char",
        ScalarType::Int32 => "System.Int32",
        ScalarType::UInt32 => "System.UInt32",
        ScalarType::Int64 => "System.Int64",
        ScalarType::UInt64 => "System.UInt64",
        ScalarType::Float16 => "System.Half",
        ScalarType::Float32 => "System.Single",
        ScalarType::Float64 => "System.Double",
        ScalarType::Guid => "System.Guid",
        ScalarType::DateTime => "System.DateTime",
        ScalarType::TimeSpan => "System.TimeSpan",
        ScalarType::DateTimeOffset => "System.DateTimeOffset",
        ScalarType::Decimal => "System.Decimal",
    }
}

const OBJECT_NAME: &str = "System.Object";

// ScribeMemberKind ordinals.
const KIND_PRIMITIVE: u32 = 0;
const KIND_STRING: u32 = 1;
const KIND_BYTES: u32 = 2;
const KIND_ARRAY: u32 = 3;
const KIND_LIST: u32 = 4;
const KIND_NESTED: u32 = 5;

fn format_int(format: IntFormat) -> u32 {
    match format {
        IntFormat::Default => 0,
        IntFormat::UInt24 => 1,
        IntFormat::Int24 => 2,
        IntFormat::UInt48 => 3,
        IntFormat::Int48 => 4,
        IntFormat::VarUInt32 => 5,
        IntFormat::VarInt32 => 6,
        IntFormat::SevenBit => 7,
    }
}

fn format_name(format: IntFormat) -> &'static str {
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

fn prefix_int(prefix: ScribeLengthPrefix) -> u32 {
    match prefix {
        ScribeLengthPrefix::None => 1,
        ScribeLengthPrefix::U8 => 2,
        ScribeLengthPrefix::U16 => 3,
        ScribeLengthPrefix::U32 => 4,
        ScribeLengthPrefix::VarUInt32 => 5,
    }
}

fn prefix_name(prefix_int: u32) -> &'static str {
    match prefix_int {
        1 => "None",
        2 => "U8",
        3 => "U16",
        4 => "U32",
        _ => "VarUInt32",
    }
}

fn encoding_int(encoding: ScribeTextEncoding) -> u32 {
    match encoding {
        ScribeTextEncoding::Utf8 => 0,
        ScribeTextEncoding::Ascii => 1,
        ScribeTextEncoding::Latin1 => 2,
        // The TS/.NET plan collapses UTF-16LE/BE into one ordinal (3);
        // the member endianness distinguishes them in the hash.
        ScribeTextEncoding::Utf16Le | ScribeTextEncoding::Utf16Be => 3,
    }
}

fn encoding_name(encoding: ScribeTextEncoding) -> &'static str {
    match encoding {
        ScribeTextEncoding::Utf8 => "Utf8",
        ScribeTextEncoding::Ascii => "Ascii",
        ScribeTextEncoding::Latin1 => "Latin1",
        ScribeTextEncoding::Utf16Le => "Utf16",
        ScribeTextEncoding::Utf16Be => "Utf16BE",
    }
}

fn sorted_fields(model: &ModelDef) -> Vec<FieldDef> {
    crate::model::sort_fields(&model.fields)
}

fn enum_stable_name(t: &TypeOptions) -> String {
    match &t.kind {
        TypeKind::Enum(def) => {
            if !def.name.is_empty() {
                def.name.clone()
            } else {
                clr_scalar(def.underlying).to_string()
            }
        }
        _ => clr_scalar(ScalarType::Int32).to_string(),
    }
}

/// Stable .NET-style type name of a field's element/member type.
pub fn stable_type_name(t: &TypeOptions) -> String {
    match &t.kind {
        TypeKind::Str => "System.String".to_string(),
        TypeKind::Bytes => "System.Byte[]".to_string(),
        TypeKind::Array(element) => format!("{}[]", stable_type_name(element)),
        TypeKind::Model(m) => m.name.clone(),
        TypeKind::Union(u) => u.name.clone(),
        TypeKind::Enum(_) => enum_stable_name(t),
        TypeKind::Custom => OBJECT_NAME.to_string(),
        TypeKind::Scalar(s) => clr_scalar(*s).to_string(),
    }
}

struct ResolvedMember {
    kind: u32,
    member_type: String,
    codec_type: String,
    is_enum: bool,
    endian: Endian,
    format: IntFormat,
    prefix_int: u32,
    fixed_length: usize,
    bit_offset: u32,
    bit_width: u32,
    is_bit_field: bool,
    count_from: Option<String>,
    when: Option<String>,
    optional: bool,
    pad_after: usize,
    text_encoding: ScribeTextEncoding,
    converter_segment: String,
    inline_converter: Option<String>,
    has_converter: bool,
}

fn resolve_member(field: &FieldDef, model: &ModelDef) -> ResolvedMember {
    let member_type = stable_type_name(&field.ty);
    let is_bit_field = field.bit_width.is_some();
    let is_enum = matches!(field.ty.kind, TypeKind::Enum(_));
    let has_converter = field.ty.converter.is_some() || field.ty.converter_name.is_some();
    let (kind, codec_type) = if is_bit_field {
        let codec = match &field.ty.kind {
            TypeKind::Enum(def) => clr_scalar(def.underlying).to_string(),
            _ => member_type.clone(),
        };
        (KIND_PRIMITIVE, codec)
    } else if has_converter {
        (KIND_PRIMITIVE, member_type.clone())
    } else {
        match &field.ty.kind {
            TypeKind::Str => (KIND_STRING, OBJECT_NAME.to_string()),
            TypeKind::Bytes => (KIND_BYTES, OBJECT_NAME.to_string()),
            TypeKind::Array(_) => {
                let k = if field.ty.collection == CollectionKind::List { KIND_LIST } else { KIND_ARRAY };
                (k, OBJECT_NAME.to_string())
            }
            TypeKind::Model(_) | TypeKind::Union(_) => (KIND_NESTED, OBJECT_NAME.to_string()),
            TypeKind::Enum(def) => (KIND_PRIMITIVE, clr_scalar(def.underlying).to_string()),
            TypeKind::Custom => (KIND_PRIMITIVE, OBJECT_NAME.to_string()),
            TypeKind::Scalar(_) => (KIND_PRIMITIVE, member_type.clone()),
        }
    };

    let fixed_length = field.ty.fixed_length.unwrap_or(0);
    let prefix_int = if kind == KIND_STRING || kind == KIND_BYTES {
        if fixed_length > 0 {
            prefix_int(ScribeLengthPrefix::None)
        } else {
            prefix_int(resolve_prefix(&field.ty, model))
        }
    } else if kind == KIND_ARRAY || kind == KIND_LIST {
        prefix_int(resolve_prefix(&field.ty, model))
    } else {
        prefix_int(ScribeLengthPrefix::VarUInt32)
    };

    let converter_segment = if let Some(name) = &field.ty.converter_name {
        format!("named:{name}")
    } else if let Some(c) = &field.ty.converter {
        c.name().to_string()
    } else {
        "-".to_string()
    };

    ResolvedMember {
        kind,
        member_type,
        codec_type,
        is_enum,
        endian: resolve_endian(&field.ty, model),
        format: field.ty.format,
        prefix_int,
        fixed_length,
        bit_offset: field.bit_offset.unwrap_or(0),
        bit_width: field.bit_width.unwrap_or(0),
        is_bit_field,
        count_from: field.count_from.clone(),
        when: if field.when.is_some() {
            Some(canonical_when(field, model).unwrap_or_default())
        } else {
            None
        },
        optional: field.optional,
        pad_after: field.pad_after,
        text_encoding: field.ty.text_encoding.unwrap_or(ScribeTextEncoding::Utf8),
        converter_segment,
        inline_converter: field.ty.converter_name.clone(),
        has_converter: field.ty.converter.is_some(),
    }
}

fn fnv1a64(text: &str) -> String {
    let mut hash: u64 = 14695981039346656037;
    const PRIME: u64 = 1099511628211;
    for &byte in text.as_bytes() {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(PRIME);
    }
    format!("{hash:016x}")
}

/// A model or union definition whose layout hash can be taken (the Rust enum
/// analogue of the other ports' `ModelDef | UnionDef` parameter).
#[derive(Debug, Clone)]
pub enum LayoutTarget {
    /// A plain model.
    Model(ModelDef),
    /// A union root.
    Union(UnionDef),
}

impl LayoutTarget {
    /// The definition's name.
    pub fn name(&self) -> &str {
        match self {
            LayoutTarget::Model(m) => &m.name,
            LayoutTarget::Union(u) => &u.name,
        }
    }
}

impl From<ModelDef> for LayoutTarget {
    fn from(m: ModelDef) -> Self {
        LayoutTarget::Model(m)
    }
}

impl From<UnionDef> for LayoutTarget {
    fn from(u: UnionDef) -> Self {
        LayoutTarget::Union(u)
    }
}

impl From<&ModelDef> for LayoutTarget {
    fn from(m: &ModelDef) -> Self {
        LayoutTarget::Model(m.clone())
    }
}

/// Stable 64-bit layout hash (16 lowercase hex chars) covering everything
/// that affects wire bytes. Member names are excluded except
/// CountFrom/When targets.
pub fn layout_hash(target: &LayoutTarget) -> String {
    let mut out = format!("{};", target.name());
    match target {
        LayoutTarget::Union(union) => {
            out.push_str("union|");
            let mut cases = union.cases.clone();
            cases.sort_by_key(|(tag, _)| *tag);
            for (tag, case_model) in &cases {
                out.push_str(&format!("{tag}:{};", case_model.name));
            }
            fnv1a64(&out)
        }
        LayoutTarget::Model(model) => {
            for field in sorted_fields(model) {
                let m = resolve_member(&field, model);
                let segments: Vec<String> = vec![
                    field.order.to_string(),
                    m.kind.to_string(),
                    m.member_type.clone(),
                    m.codec_type.clone(),
                    (if m.is_enum { 1 } else { 0 }).to_string(),
                    (if m.endian.is_little() { 0 } else { 1 }).to_string(),
                    format_int(m.format).to_string(),
                    m.prefix_int.to_string(),
                    m.fixed_length.to_string(),
                    m.bit_offset.to_string(),
                    m.bit_width.to_string(),
                    m.count_from.clone().unwrap_or_else(|| "-".to_string()),
                    m.when.clone().unwrap_or_else(|| "-".to_string()),
                    (if m.optional { 1 } else { 0 }).to_string(),
                    m.pad_after.to_string(),
                    encoding_int(m.text_encoding).to_string(),
                    m.converter_segment.clone(),
                ];
                out.push_str(&segments.join("|"));
                out.push(';');
            }
            fnv1a64(&out)
        }
    }
}

/// Alias matching the .NET `ScribeProtocol.Fingerprint` name.
pub fn fingerprint(target: &LayoutTarget) -> String {
    layout_hash(target)
}

/// Throws [`ScribeHandshakeError`] when the remote fingerprint differs from
/// the local definition's — the peer speaks another protocol version.
pub fn ensure_compatible(target: &LayoutTarget, remote_fingerprint: &str) -> Result<()> {
    let local = layout_hash(target);
    if local != remote_fingerprint {
        let name = target.name().to_string();
        return Err(ScribeError::Handshake(format!(
            "Protocol mismatch for '{name}': local {local}, remote {remote_fingerprint}. One peer runs a different model version; update both ends to the same protocol."
        )));
    }
    Ok(())
}

fn bit_storage_bits(members: &[(FieldDef, ResolvedMember)], order: u32) -> u32 {
    let mut highest = 0u32;
    for (field, m) in members {
        if m.is_bit_field && field.order == order {
            highest = highest.max(m.bit_offset + m.bit_width);
        }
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

/// Human-readable resolved wire layout, mirroring `ScribeDebug.DumpLayout`.
pub fn dump_layout(target: &LayoutTarget) -> String {
    let mut lines: Vec<String> = Vec::new();
    match target {
        LayoutTarget::Union(union) => {
            lines.push(format!("{} (0 members)", union.name));
            let mut cases = union.cases.clone();
            cases.sort_by_key(|(tag, _)| *tag);
            for (tag, case_model) in &cases {
                lines.push(format!("  [tag {tag}] {}", case_model.name));
            }
        }
        LayoutTarget::Model(model) => {
            let fields = sorted_fields(model);
            let members: Vec<(FieldDef, ResolvedMember)> =
                fields.iter().map(|f| (f.clone(), resolve_member(f, model))).collect();
            lines.push(format!("{} ({} members)", model.name, members.len()));
            for (field, m) in &members {
                let endian_name = if m.endian.is_little() { "Little" } else { "Big" };
                let mut details = m.member_type.clone();
                if m.is_bit_field {
                    details.push_str(&format!(
                        ", bits {}+{} of {} ({endian_name})",
                        m.bit_offset,
                        m.bit_width,
                        bit_storage_bits(&members, field.order)
                    ));
                } else if m.kind == KIND_NESTED {
                    details.push_str(&format!(", nested ({endian_name} default)"));
                } else {
                    details.push_str(&format!(", {endian_name}"));
                }
                if m.format != IntFormat::Default {
                    details.push_str(&format!(", {}", format_name(m.format)));
                }
                if matches!(m.kind, KIND_STRING | KIND_BYTES | KIND_ARRAY | KIND_LIST) {
                    if m.fixed_length > 0 {
                        details.push_str(&format!(", fixed {}", m.fixed_length));
                    } else {
                        details.push_str(&format!(", prefix {}", prefix_name(m.prefix_int)));
                    }
                }
                if let Some(cf) = &m.count_from {
                    details.push_str(&format!(", count from {cf}"));
                }
                if let Some(w) = &m.when {
                    details.push_str(&format!(", when {w}"));
                }
                if let Some(ic) = &m.inline_converter {
                    details.push_str(&format!(", inline converter '{ic}'"));
                } else if m.has_converter {
                    details.push_str(&format!(", converter {}", m.converter_segment));
                }
                if m.text_encoding != ScribeTextEncoding::Utf8 {
                    details.push_str(&format!(", {}", encoding_name(m.text_encoding)));
                }
                if m.optional {
                    details.push_str(", optional");
                }
                if m.pad_after > 0 {
                    details.push_str(&format!(", pad {}", m.pad_after));
                }
                lines.push(format!("  [{}] {} : {}", field.order, field.name, details));
            }
        }
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}
