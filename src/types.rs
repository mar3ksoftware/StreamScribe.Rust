//! Shared schema/type definitions: the describe-once model description whose
//! runtime semantics follow the .NET attribute model (see WIRE-SPEC.md).
//!
//! A model is a [`ModelDef`] (name + ordered [`FieldDef`]s). Each field carries
//! a [`TypeOptions`] (wire type plus endian/format/prefix/encoding options).
//! Runtime values are [`Value`]s; a model instance is a [`Row`]
//! (field-name/value pairs in any order — members are written in field order).

pub use crate::decimal::ScribeDecimal;
use crate::errors::*;
use crate::guid::ScribeGuid;
use crate::times::ScribeDateTimeOffset;
use crate::writer::WireWriter;
use crate::reader::WireReader;
use std::collections::BTreeMap;
use std::sync::Arc;

/// Byte order for multi-byte members.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Endian {
    /// Least-significant byte first (the wire default).
    #[default]
    Little,
    /// Most-significant byte first.
    Big,
}

impl Endian {
    /// True when this is little-endian.
    pub fn is_little(&self) -> bool {
        matches!(self, Endian::Little)
    }
    /// The opposite byte order.
    pub fn flipped(&self) -> Endian {
        match self {
            Endian::Little => Endian::Big,
            Endian::Big => Endian::Little,
        }
    }
    /// Stable wire/config name (`"little"` / `"big"`).
    pub fn as_str(&self) -> &'static str {
        match self {
            Endian::Little => "little",
            Endian::Big => "big",
        }
    }
    /// Parses `"little"`/`"big"` (and `"LE"`/`"BE"`); `None` otherwise.
    pub fn parse(s: &str) -> Option<Endian> {
        match s {
            "little" | "LE" | "le" => Some(Endian::Little),
            "big" | "BE" | "be" => Some(Endian::Big),
            _ => None,
        }
    }
}

/// Byte order of the host machine (unused by default — the wire default is
/// little-endian; kept for parity with the `*Native` APIs of other ports).
pub fn host_endian() -> Endian {
    if cfg!(target_endian = "little") {
        Endian::Little
    } else {
        Endian::Big
    }
}

/// Length framing for strings, blobs and collections (WIRE-SPEC §5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ScribeLengthPrefix {
    /// Variable-length unsigned 32-bit (7-bit groups) — the default.
    #[default]
    VarUInt32,
    /// One unsigned byte (max 255).
    U8,
    /// Two bytes in the member endian (max 65535).
    U16,
    /// Four bytes in the member endian.
    U32,
    /// No prefix (only with `fixed_length`, or to end of input).
    None,
}

impl ScribeLengthPrefix {
    /// Stable config name used by schema exporters/IDL.
    pub fn as_str(&self) -> &'static str {
        match self {
            ScribeLengthPrefix::VarUInt32 => "varUInt32",
            ScribeLengthPrefix::U8 => "u8",
            ScribeLengthPrefix::U16 => "u16",
            ScribeLengthPrefix::U32 => "u32",
            ScribeLengthPrefix::None => "none",
        }
    }
    /// Parses a config name; `None` for unknown input.
    pub fn parse(s: &str) -> Option<ScribeLengthPrefix> {
        match s {
            "varUInt32" | "varuint32" | "VarUInt32" => Some(ScribeLengthPrefix::VarUInt32),
            "u8" | "U8" => Some(ScribeLengthPrefix::U8),
            "u16" | "U16" => Some(ScribeLengthPrefix::U16),
            "u32" | "U32" => Some(ScribeLengthPrefix::U32),
            "none" | "None" => Some(ScribeLengthPrefix::None),
            _ => None,
        }
    }
}

/// Text encodings for string members (WIRE-SPEC §4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ScribeTextEncoding {
    /// UTF-8 (the default).
    #[default]
    Utf8,
    /// 7-bit ASCII (bytes > 127 are rejected on encode in .NET; here they are
    /// masked to 7 bits on encode and decoded as-is — see `text` module).
    Ascii,
    /// Latin-1 (ISO-8859-1): code points 0–255 map to single bytes.
    Latin1,
    /// UTF-16 little-endian.
    Utf16Le,
    /// UTF-16 big-endian.
    Utf16Be,
}

impl ScribeTextEncoding {
    /// Stable config name used by schema exporters/IDL.
    pub fn as_str(&self) -> &'static str {
        match self {
            ScribeTextEncoding::Utf8 => "utf8",
            ScribeTextEncoding::Ascii => "ascii",
            ScribeTextEncoding::Latin1 => "latin1",
            ScribeTextEncoding::Utf16Le => "utf16le",
            ScribeTextEncoding::Utf16Be => "utf16be",
        }
    }
    /// Parses a config name (`"utf16"` means little-endian, per the other ports).
    pub fn parse(s: &str) -> Option<ScribeTextEncoding> {
        match s {
            "utf8" | "Utf8" | "UTF8" => Some(ScribeTextEncoding::Utf8),
            "ascii" | "Ascii" | "ASCII" => Some(ScribeTextEncoding::Ascii),
            "latin1" | "Latin1" => Some(ScribeTextEncoding::Latin1),
            "utf16" | "utf16le" | "Utf16LE" => Some(ScribeTextEncoding::Utf16Le),
            "utf16be" | "Utf16BE" => Some(ScribeTextEncoding::Utf16Be),
            _ => None,
        }
    }
}

/// Integer encodings selectable per member (ScribeFormat).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum IntFormat {
    /// Fixed-width encoding implied by the scalar type.
    #[default]
    Default,
    /// Unsigned 24-bit.
    UInt24,
    /// Signed 24-bit two's complement.
    Int24,
    /// Unsigned 48-bit.
    UInt48,
    /// Signed 48-bit two's complement.
    Int48,
    /// Variable-length unsigned 32-bit.
    VarUInt32,
    /// Variable-length signed 32-bit (zigzag-free, sign-bit form).
    VarInt32,
    /// .NET 7-bit-encoded int (used for char and length prefixes).
    SevenBit,
}

impl IntFormat {
    /// Stable config name used by schema exporters.
    pub fn as_str(&self) -> &'static str {
        match self {
            IntFormat::Default => "default",
            IntFormat::UInt24 => "uint24",
            IntFormat::Int24 => "int24",
            IntFormat::UInt48 => "uint48",
            IntFormat::Int48 => "int48",
            IntFormat::VarUInt32 => "varUInt32",
            IntFormat::VarInt32 => "varInt32",
            IntFormat::SevenBit => "sevenBit",
        }
    }
    /// Parses a config name; `None` for unknown input.
    pub fn parse(s: &str) -> Option<IntFormat> {
        match s {
            "default" | "Default" => Some(IntFormat::Default),
            "uint24" | "UInt24" => Some(IntFormat::UInt24),
            "int24" | "Int24" => Some(IntFormat::Int24),
            "uint48" | "UInt48" => Some(IntFormat::UInt48),
            "int48" | "Int48" => Some(IntFormat::Int48),
            "varUInt32" | "VarUInt32" => Some(IntFormat::VarUInt32),
            "varInt32" | "VarInt32" => Some(IntFormat::VarInt32),
            "sevenBit" | "SevenBit" => Some(IntFormat::SevenBit),
            _ => None,
        }
    }
}

/// Scalar wire types (WIRE-SPEC §2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScalarType {
    /// One byte: 0 or 1 on the wire.
    Bool,
    /// Unsigned 8-bit.
    Byte,
    /// Signed 8-bit.
    SByte,
    /// Signed 16-bit.
    Int16,
    /// Unsigned 16-bit.
    UInt16,
    /// UTF-16 code unit (two bytes in the member endian).
    Char,
    /// Signed 32-bit.
    Int32,
    /// Unsigned 32-bit.
    UInt32,
    /// Signed 64-bit.
    Int64,
    /// Unsigned 64-bit.
    UInt64,
    /// IEEE binary16 half float.
    Float16,
    /// IEEE binary32.
    Float32,
    /// IEEE binary64.
    Float64,
    /// 128-bit GUID in .NET mixed-endian byte order.
    Guid,
    /// DateTime as 64-bit ticks (100ns since 0001-01-01 UTC).
    DateTime,
    /// TimeSpan as signed 64-bit ticks (100ns units).
    TimeSpan,
    /// DateTimeOffset: ticks + offset minutes.
    DateTimeOffset,
    /// .NET decimal: 128-bit (96-bit mantissa, scale, sign).
    Decimal,
}

impl ScalarType {
    /// Stable config name (the IDL/scalar spelling used by every port).
    pub fn as_str(&self) -> &'static str {
        match self {
            ScalarType::Bool => "bool",
            ScalarType::Byte => "byte",
            ScalarType::SByte => "sbyte",
            ScalarType::Int16 => "int16",
            ScalarType::UInt16 => "uint16",
            ScalarType::Char => "char",
            ScalarType::Int32 => "int32",
            ScalarType::UInt32 => "uint32",
            ScalarType::Int64 => "int64",
            ScalarType::UInt64 => "uint64",
            ScalarType::Float16 => "float16",
            ScalarType::Float32 => "float32",
            ScalarType::Float64 => "float64",
            ScalarType::Guid => "guid",
            ScalarType::DateTime => "datetime",
            ScalarType::TimeSpan => "timespan",
            ScalarType::DateTimeOffset => "datetimeoffset",
            ScalarType::Decimal => "decimal",
        }
    }
    /// Parses a scalar name (also accepts the .NET aliases `int`, `uint`,
    /// `long`, `ulong`, `short`, `ushort`, `double`, `float`, `string`-free
    /// spellings used by the IDL grammar).
    pub fn parse(s: &str) -> Option<ScalarType> {
        Some(match s {
            "bool" => ScalarType::Bool,
            "byte" => ScalarType::Byte,
            "sbyte" => ScalarType::SByte,
            "int16" | "short" => ScalarType::Int16,
            "uint16" | "ushort" => ScalarType::UInt16,
            "char" => ScalarType::Char,
            "int32" | "int" => ScalarType::Int32,
            "uint32" | "uint" => ScalarType::UInt32,
            "int64" | "long" => ScalarType::Int64,
            "uint64" | "ulong" => ScalarType::UInt64,
            "float16" | "half" => ScalarType::Float16,
            "float32" | "float" => ScalarType::Float32,
            "float64" | "double" => ScalarType::Float64,
            "guid" | "Guid" => ScalarType::Guid,
            "datetime" | "DateTime" => ScalarType::DateTime,
            "timespan" | "TimeSpan" => ScalarType::TimeSpan,
            "datetimeoffset" | "DateTimeOffset" => ScalarType::DateTimeOffset,
            "decimal" | "Decimal" => ScalarType::Decimal,
            _ => return None,
        })
    }
    /// True for integral scalars (enum underlyings, When/CountFrom sources).
    pub fn is_integral(&self) -> bool {
        matches!(
            self,
            ScalarType::Byte
                | ScalarType::SByte
                | ScalarType::Int16
                | ScalarType::UInt16
                | ScalarType::Char
                | ScalarType::Int32
                | ScalarType::UInt32
                | ScalarType::Int64
                | ScalarType::UInt64
        )
    }
}

/// Definition of an enum member: encoded as its underlying integral type.
#[derive(Debug, Clone, PartialEq)]
pub struct EnumDef {
    /// Stable (usually .NET full) type name used by layout hashing/schema export.
    pub name: String,
    /// The integral scalar the enum is encoded as.
    pub underlying: ScalarType,
    /// Optional name → value map, used to resolve `When` literals (`Mode == Fast`).
    pub values: BTreeMap<String, i128>,
}

impl EnumDef {
    /// Creates an enum definition with no named values.
    pub fn new(name: impl Into<String>, underlying: ScalarType) -> Self {
        EnumDef { name: name.into(), underlying, values: BTreeMap::new() }
    }
}

/// Collection flavor for layout hashing: mirrors the .NET array vs List plan
/// kinds (wire bytes are identical).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CollectionKind {
    /// `T[]` plan kind.
    #[default]
    Array,
    /// `List<T>` plan kind.
    List,
}

/// Runtime options mirroring `ScribeSerializerOptions` (only the safety caps).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScribeOptions {
    /// Max items/bytes per prefixed read. Default 1,000,000.
    pub max_array_length: usize,
    /// Max nested-model depth. Default 64.
    pub max_depth: usize,
}

impl Default for ScribeOptions {
    fn default() -> Self {
        ScribeOptions {
            max_array_length: DEFAULT_MAX_ARRAY_LENGTH,
            max_depth: DEFAULT_MAX_DEPTH,
        }
    }
}

/// Context handed to custom converters.
#[derive(Debug, Clone, Copy)]
pub struct ConverterContext {
    /// The member's effective byte order.
    pub endian: Endian,
    /// The active safety caps.
    pub options: ScribeOptions,
}

/// A member-level converter: it owns the member's bytes completely (WIRE-SPEC §11).
pub trait ScribeConverter: Send + Sync {
    /// Stable converter name used by layout hashing (built-ins carry their
    /// .NET type names, e.g. `ScribeCrc32Converter`).
    fn name(&self) -> &str;
    /// Serializes a member value (owns the member's bytes completely).
    fn write(&self, writer: &mut WireWriter, value: &Value, ctx: &ConverterContext) -> Result<()>;
    /// Deserializes a member value previously written by `write`.
    fn read(&self, reader: &mut WireReader, ctx: &ConverterContext) -> Result<Value>;
}

/// The wire type of a field (or array element).
#[derive(Clone)]
pub enum TypeKind {
    /// A scalar wire type.
    Scalar(ScalarType),
    /// A string (length-prefixed or fixed).
    Str,
    /// A byte blob (length-prefixed or fixed).
    Bytes,
    /// An enum encoded as its underlying integral type.
    Enum(Arc<EnumDef>),
    /// A nested model.
    Model(Arc<ModelDef>),
    /// A polymorphic union.
    Union(Arc<UnionDef>),
    /// A counted collection of the element type.
    Array(Box<TypeOptions>),
    /// A value owned by a custom converter.
    Custom,
}

impl std::fmt::Debug for TypeKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TypeKind::Scalar(s) => write!(f, "Scalar({:?})", s),
            TypeKind::Str => write!(f, "Str"),
            TypeKind::Bytes => write!(f, "Bytes"),
            TypeKind::Enum(e) => write!(f, "Enum({})", e.name),
            TypeKind::Model(m) => write!(f, "Model({})", m.name),
            TypeKind::Union(u) => write!(f, "Union({})", u.name),
            TypeKind::Array(_) => write!(f, "Array(..)"),
            TypeKind::Custom => write!(f, "Custom"),
        }
    }
}

/// Options shared by a field and by array elements.
#[derive(Clone)]
pub struct TypeOptions {
    /// The wire type.
    pub kind: TypeKind,
    /// Member byte order (falls back to the model default, then little).
    pub endian: Option<Endian>,
    /// Integer encoding for integral scalars/enums.
    pub format: IntFormat,
    /// Length framing for strings/blobs/collections.
    pub length_prefix: Option<ScribeLengthPrefix>,
    /// Text encoding for strings.
    pub text_encoding: Option<ScribeTextEncoding>,
    /// Exact byte/element count with no prefix (string/bytes/arrays at field level).
    pub fixed_length: Option<usize>,
    /// Custom converter (for `Custom`, and usable on scalar/string/bytes fields).
    pub converter: Option<Arc<dyn ScribeConverter>>,
    /// Name of a converter registered via [`crate::converters::register_converter`]
    /// (mirrors `[ScribeConverter("name")]`).
    pub converter_name: Option<String>,
    /// Collection flavor for layout hashing (`array` default, `list` mirrors `List<T>`).
    pub collection: CollectionKind,
}

impl std::fmt::Debug for TypeOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TypeOptions")
            .field("kind", &self.kind)
            .field("endian", &self.endian)
            .field("format", &self.format)
            .field("length_prefix", &self.length_prefix)
            .field("text_encoding", &self.text_encoding)
            .field("fixed_length", &self.fixed_length)
            .field("converter_name", &self.converter_name)
            .field("collection", &self.collection)
            .finish()
    }
}

impl Default for TypeOptions {
    fn default() -> Self {
        TypeOptions::scalar(ScalarType::Int32)
    }
}

impl TypeOptions {
    /// A plain scalar field with default options.
    pub fn scalar(scalar: ScalarType) -> Self {
        TypeOptions {
            kind: TypeKind::Scalar(scalar),
            endian: None,
            format: IntFormat::Default,
            length_prefix: None,
            text_encoding: None,
            fixed_length: None,
            converter: None,
            converter_name: None,
            collection: CollectionKind::Array,
        }
    }
    /// A string field with default options.
    pub fn string() -> Self {
        let mut t = TypeOptions::scalar(ScalarType::Byte);
        t.kind = TypeKind::Str;
        t
    }
    /// A byte-blob field with default options.
    pub fn bytes() -> Self {
        let mut t = TypeOptions::scalar(ScalarType::Byte);
        t.kind = TypeKind::Bytes;
        t
    }
    /// An enum field.
    pub fn enum_def(def: Arc<EnumDef>) -> Self {
        let mut t = TypeOptions::scalar(ScalarType::Byte);
        t.kind = TypeKind::Enum(def);
        t
    }
    /// A nested-model field.
    pub fn model(def: Arc<ModelDef>) -> Self {
        let mut t = TypeOptions::scalar(ScalarType::Byte);
        t.kind = TypeKind::Model(def);
        t
    }
    /// A union field.
    pub fn union(def: Arc<UnionDef>) -> Self {
        let mut t = TypeOptions::scalar(ScalarType::Byte);
        t.kind = TypeKind::Union(def);
        t
    }
    /// A counted collection of `element`.
    pub fn array(element: TypeOptions) -> Self {
        let mut t = TypeOptions::scalar(ScalarType::Byte);
        t.kind = TypeKind::Array(Box::new(element));
        t
    }
    /// A field owned by a custom converter.
    pub fn custom(converter: Arc<dyn ScribeConverter>) -> Self {
        let mut t = TypeOptions::scalar(ScalarType::Byte);
        t.kind = TypeKind::Custom;
        t.converter = Some(converter);
        t
    }
    /// Sets the byte order (builder style).
    pub fn with_endian(mut self, endian: Endian) -> Self {
        self.endian = Some(endian);
        self
    }
    /// Sets the integer format (builder style).
    pub fn with_format(mut self, format: IntFormat) -> Self {
        self.format = format;
        self
    }
    /// Sets the length prefix (builder style).
    pub fn with_prefix(mut self, prefix: ScribeLengthPrefix) -> Self {
        self.length_prefix = Some(prefix);
        self
    }
    /// Sets the text encoding (builder style).
    pub fn with_encoding(mut self, encoding: ScribeTextEncoding) -> Self {
        self.text_encoding = Some(encoding);
        self
    }
    /// Sets a fixed length (builder style).
    pub fn with_fixed_length(mut self, len: usize) -> Self {
        self.fixed_length = Some(len);
        self
    }
    /// Attaches a custom converter to this field (builder style).
    pub fn with_converter(mut self, converter: Arc<dyn ScribeConverter>) -> Self {
        self.converter = Some(converter);
        self
    }
    /// Names a registered converter for this field (builder style).
    pub fn with_converter_name(mut self, name: impl Into<String>) -> Self {
        self.converter_name = Some(name.into());
        self
    }
}

/// One model member. Members serialize in ascending `order`.
#[derive(Debug, Clone)]
pub struct FieldDef {
    /// Member name (row key).
    pub name: String,
    /// Serialization order (ascending; bit fields share an order).
    pub order: u32,
    /// Wire type and options.
    pub ty: TypeOptions,
    /// Bit-field packing: members sharing an order with widths set form one unit.
    pub bit_offset: Option<u32>,
    /// Bit-field width in bits.
    pub bit_width: Option<u32>,
    /// Name of an earlier integral member supplying the byte/element count.
    pub count_from: Option<String>,
    /// Condition grammar: `Member`, `Member == literal`, `Member != literal`.
    pub when: Option<String>,
    /// Trailing member that may be absent at end of input (WIRE-SPEC §10).
    pub optional: bool,
    /// Zero bytes written (and skipped on read) after this member.
    pub pad_after: usize,
}

impl FieldDef {
    /// Creates a plain field.
    pub fn new(name: impl Into<String>, order: u32, ty: TypeOptions) -> Self {
        FieldDef {
            name: name.into(),
            order,
            ty,
            bit_offset: None,
            bit_width: None,
            count_from: None,
            when: None,
            optional: false,
            pad_after: 0,
        }
    }
    /// Sets the bit-field placement (builder style).
    pub fn with_bits(mut self, offset: u32, width: u32) -> Self {
        self.bit_offset = Some(offset);
        self.bit_width = Some(width);
        self
    }
    /// Sets the count-source member (builder style).
    pub fn with_count_from(mut self, source: impl Into<String>) -> Self {
        self.count_from = Some(source.into());
        self
    }
    /// Sets the presence condition (builder style).
    pub fn with_when(mut self, when: impl Into<String>) -> Self {
        self.when = Some(when.into());
        self
    }
    /// Marks the member optional (builder style).
    pub fn with_optional(mut self, optional: bool) -> Self {
        self.optional = optional;
        self
    }
    /// Sets trailing zero padding (builder style).
    pub fn with_pad_after(mut self, pad: usize) -> Self {
        self.pad_after = pad;
        self
    }
}

/// A serializable model definition (the `[ScribeSerializable]` class analogue).
#[derive(Debug, Clone)]
pub struct ModelDef {
    /// Stable type name used by layout hashing and schema export.
    pub name: String,
    /// Members (any order on construction; [`define_model`] sorts by order).
    pub fields: Vec<FieldDef>,
    /// Model-wide default byte order.
    pub default_endian: Option<Endian>,
    /// Model-wide default length prefix.
    pub default_length_prefix: Option<ScribeLengthPrefix>,
}

impl ModelDef {
    /// Creates a model definition (fields are used as given; prefer
    /// [`define_model`] for validated, order-sorted definitions).
    pub fn new(name: impl Into<String>, fields: Vec<FieldDef>) -> Self {
        ModelDef {
            name: name.into(),
            fields,
            default_endian: None,
            default_length_prefix: None,
        }
    }
    /// Finds a field by name.
    pub fn field(&self, name: &str) -> Option<&FieldDef> {
        self.fields.iter().find(|f| f.name == name)
    }
}

/// A polymorphic union root: VarUInt32 tag + case payload (WIRE-SPEC §9).
#[derive(Debug, Clone)]
pub struct UnionDef {
    /// Stable type name.
    pub name: String,
    /// Tag → case model.
    pub cases: Vec<(u32, std::sync::Arc<ModelDef>)>,
}

impl UnionDef {
    /// Creates a union definition from tag/case pairs.
    pub fn new(name: impl Into<String>, cases: Vec<(u32, std::sync::Arc<ModelDef>)>) -> Self {
        UnionDef { name: name.into(), cases }
    }
    /// Finds a case model by tag.
    pub fn case(&self, tag: u32) -> Option<&ModelDef> {
        self.cases.iter().find(|(t, _)| *t == tag).map(|(_, m)| m.as_ref())
    }
}

/// A runtime value. Canonical forms produced by readers:
///
/// - integral scalars → `Int` (signed kinds, char) or `UInt` (unsigned kinds),
/// - `float32`/`float64` → `Float` (f64; float32 values widen exactly),
///   `float16` → `Float16` (raw bits),
/// - `datetime`/`timespan` → tick counts (`DateTimeTicks`/`TimeSpanTicks`,
///   100ns units since 0001-01-01 / signed duration),
///   `datetimeoffset` → [`ScribeDateTimeOffset`] (UTC ticks + offset minutes),
/// - `decimal` → [`ScribeDecimal`], `guid` → [`ScribeGuid`],
/// - models → `Model(row)`, collections → `List`, unions → `Union { tag, value }`.
#[derive(Clone)]
pub enum Value {
    /// Absent optional / unset (reads back as the CLR-default analogue).
    Null,
    /// Boolean.
    Bool(bool),
    /// Signed integral (and char code units).
    Int(i64),
    /// Unsigned integral (including uint64).
    UInt(u64),
    /// float32/float64 (float32 widened to f64 exactly).
    Float(f64),
    /// float16 raw bits (see `float16` module).
    Float16(u16),
    /// String.
    Str(String),
    /// Byte blob.
    Bytes(Vec<u8>),
    /// GUID in .NET wire byte order.
    Guid(ScribeGuid),
    /// .NET decimal.
    Decimal(ScribeDecimal),
    /// DateTime tick count (100ns since 0001-01-01 UTC).
    DateTimeTicks(i64),
    /// TimeSpan tick count (100ns units, signed).
    TimeSpanTicks(i64),
    /// DateTimeOffset (UTC ticks + offset minutes).
    DateTimeOffset(ScribeDateTimeOffset),
    /// Nested model row.
    Model(Row),
    /// Collection elements.
    List(Vec<Value>),
    /// Union value: case tag + case row.
    Union {
        /// The case tag written on the wire.
        tag: u32,
        /// The case model row.
        value: Box<Row>,
    },
    /// Opaque custom-converter value.
    Custom(Arc<dyn std::any::Any + Send + Sync>),
}

impl std::fmt::Debug for Value {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Value::Null => write!(f, "Null"),
            Value::Bool(b) => write!(f, "Bool({b})"),
            Value::Int(v) => write!(f, "Int({v})"),
            Value::UInt(v) => write!(f, "UInt({v})"),
            Value::Float(v) => write!(f, "Float({v})"),
            Value::Float16(v) => write!(f, "Float16({v:#06x})"),
            Value::Str(s) => write!(f, "Str({s:?})"),
            Value::Bytes(b) => write!(f, "Bytes({} bytes)", b.len()),
            Value::Guid(g) => write!(f, "Guid({})", g),
            Value::Decimal(d) => write!(f, "Decimal({})", d),
            Value::DateTimeTicks(t) => write!(f, "DateTimeTicks({t})"),
            Value::TimeSpanTicks(t) => write!(f, "TimeSpanTicks({t})"),
            Value::DateTimeOffset(d) => write!(f, "DateTimeOffset({d:?})"),
            Value::Model(r) => write!(f, "Model({r:?})"),
            Value::List(items) => write!(f, "List({items:?})"),
            Value::Union { tag, value } => write!(f, "Union {{ tag: {tag}, value: {value:?} }}"),
            Value::Custom(_) => write!(f, "Custom(..)"),
        }
    }
}

impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Value::Null, Value::Null) => true,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Int(a), Value::Int(b)) => a == b,
            (Value::UInt(a), Value::UInt(b)) => a == b,
            (Value::Float(a), Value::Float(b)) => a == b,
            (Value::Float16(a), Value::Float16(b)) => a == b,
            (Value::Str(a), Value::Str(b)) => a == b,
            (Value::Bytes(a), Value::Bytes(b)) => a == b,
            (Value::Guid(a), Value::Guid(b)) => a == b,
            (Value::Decimal(a), Value::Decimal(b)) => a == b,
            (Value::DateTimeTicks(a), Value::DateTimeTicks(b)) => a == b,
            (Value::TimeSpanTicks(a), Value::TimeSpanTicks(b)) => a == b,
            (Value::DateTimeOffset(a), Value::DateTimeOffset(b)) => a == b,
            (Value::Model(a), Value::Model(b)) => a == b,
            (Value::List(a), Value::List(b)) => a == b,
            (
                Value::Union { tag: ta, value: va },
                Value::Union { tag: tb, value: vb },
            ) => ta == tb && va == vb,
            (Value::Custom(_), Value::Custom(_)) => false,
            _ => false,
        }
    }
}

/// A model instance: field-name → value pairs (any order).
pub type Row = Vec<(String, Value)>;

/// Looks up `name` in a row.
pub fn row_get<'a>(row: &'a Row, name: &str) -> Option<&'a Value> {
    row.iter().find(|(n, _)| n == name).map(|(_, v)| v)
}

/// Builds a row from `(name, value)` pairs.
pub fn row(pairs: Vec<(&str, Value)>) -> Row {
    pairs.into_iter().map(|(n, v)| (n.to_string(), v)).collect()
}

/// Runtime context threaded through (de)serialization recursion.
#[derive(Debug, Clone, Copy)]
pub struct CodecContext {
    /// The active safety caps.
    pub options: ScribeOptions,
    /// Current nesting depth.
    pub depth: usize,
}

impl CodecContext {
    /// A root context with default options.
    pub fn new() -> Self {
        CodecContext { options: ScribeOptions::default(), depth: 0 }
    }
    /// A root context with explicit options.
    pub fn with_options(options: ScribeOptions) -> Self {
        CodecContext { options, depth: 0 }
    }
    /// The context for one nesting level deeper (depth + 1).
    pub fn deeper(&self) -> CodecContext {
        CodecContext { options: self.options, depth: self.depth + 1 }
    }
}

impl Default for CodecContext {
    fn default() -> Self {
        CodecContext::new()
    }
}

/// Resolves a member's effective endianness (member, else model default, else little).
pub fn resolve_endian(t: &TypeOptions, model: &ModelDef) -> Endian {
    t.endian.or(model.default_endian).unwrap_or(Endian::Little)
}

/// Resolves a member's effective length prefix (member, else model default, else VarUInt32).
pub fn resolve_prefix(t: &TypeOptions, model: &ModelDef) -> ScribeLengthPrefix {
    t.length_prefix.or(model.default_length_prefix).unwrap_or(ScribeLengthPrefix::VarUInt32)
}

/// The canonical value a `when`-absent or missing member reads back as.
/// Caller supplies the field so the kind can be matched.
pub fn default_value_for(ty: &TypeOptions) -> Value {
    match &ty.kind {
        TypeKind::Scalar(s) => match s {
            ScalarType::Bool => Value::Bool(false),
            ScalarType::Byte | ScalarType::SByte => Value::Int(0),
            ScalarType::Float16 => Value::Float16(0),
            ScalarType::Float32 | ScalarType::Float64 => Value::Float(0.0),
            ScalarType::Guid => Value::Guid(ScribeGuid::ZERO),
            ScalarType::Decimal => Value::Decimal(ScribeDecimal::ZERO),
            ScalarType::DateTime => Value::DateTimeTicks(0),
            ScalarType::TimeSpan => Value::TimeSpanTicks(0),
            ScalarType::DateTimeOffset => Value::DateTimeOffset(ScribeDateTimeOffset::ZERO),
            ScalarType::UInt16
            | ScalarType::UInt32
            | ScalarType::UInt64 => Value::UInt(0),
            _ => Value::Int(0),
        },
        TypeKind::Str => {
            if ty.fixed_length.is_some() {
                let len = ty.fixed_length.unwrap_or(0);
                Value::Str("\0".repeat(len))
            } else {
                Value::Str(String::new())
            }
        }
        TypeKind::Bytes => {
            let len = ty.fixed_length.unwrap_or(0);
            Value::Bytes(vec![0u8; len])
        }
        TypeKind::Enum(e) => match e.underlying {
            ScalarType::UInt16 | ScalarType::UInt32 | ScalarType::UInt64 | ScalarType::Byte => {
                Value::UInt(0)
            }
            _ => Value::Int(0),
        },
        TypeKind::Array(_) => Value::List(Vec::new()),
        TypeKind::Model(_) | TypeKind::Union(_) => Value::Null,
        TypeKind::Custom => Value::Null,
    }
}

/// Validates and order-sorts a model definition (the `defineModel` entry point
/// of the other ports). Duplicate non-bit orders and mixed bit/whole-member
/// orders are rejected with the .NET-style messages.
pub fn define_model(mut model: ModelDef) -> Result<ModelDef> {
    model.fields.sort_by_key(|f| f.order);
    // Duplicate order check: only whole-member groups may not repeat.
    let mut i = 0;
    while i < model.fields.len() {
        let order = model.fields[i].order;
        let mut j = i + 1;
        while j < model.fields.len() && model.fields[j].order == order {
            j += 1;
        }
        if j - i > 1 && model.fields[i..j].iter().all(|f| f.bit_width.is_none()) {
            return Err(ScribeError::format(format!(
                "duplicate [ScribeField] Order values: {order} in model '{}'",
                model.name
            )));
        }
        if j - i > 1 {
            let any_bit = model.fields[i..j].iter().any(|f| f.bit_width.is_some());
            let any_whole = model.fields[i..j].iter().any(|f| f.bit_width.is_none());
            if any_bit && any_whole {
                return Err(ScribeError::format(format!(
                    "mixes bit fields with whole members at Order {order} in model '{}'",
                    model.name
                )));
            }
        }
        i = j;
    }
    Ok(model)
}
