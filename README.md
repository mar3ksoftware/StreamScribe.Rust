# StreamScribe for Rust

[![CI](https://github.com/mar3ksoftware/StreamScribe.Rust/actions/workflows/test.yml/badge.svg)](https://github.com/mar3ksoftware/StreamScribe.Rust/actions/workflows/test.yml)
[![crates.io](https://img.shields.io/crates/v/streamscribe)](https://crates.io/crates/streamscribe)
[![License: GPL-3.0](https://img.shields.io/badge/License-GPL--3.0-blue.svg)](LICENSE.txt)

**Schema-driven binary serialization for Rust — byte-compatible with the .NET implementation.**

Define a model once (`ModelDef`/`FieldDef`), then serialize rows
(`Vec<(String, Value)>`) to compact bytes and back. The wire format is shared
with [StreamScribe](https://github.com/mar3ksoftware/StreamScribe) (.NET): a
Rust service and a .NET service speaking the same model exchange identical
bytes in both directions. The format contract is
[WIRE-SPEC](https://github.com/mar3ksoftware/StreamScribe/blob/master/docs/WIRE-SPEC.md),
locked by frozen golden vectors (`testdata/golden/`) that this crate decodes
and re-encodes byte-identically.

The crate is **dependency-free**: the wire codec, CRC-32/CRC-32C, float16,
.NET `decimal`, GUID/datetime helpers, the LZ4 block codec, the JSON
projection and the schema IDL are all implemented here. Brotli is supplied
through the pluggable [`brotli::BrotliCodec`](src/brotli.rs) trait.

```toml
[dependencies]
streamscribe = "3.3.1"
```

Requires Rust **1.70+** (edition 2021). No runtime dependencies — the
test suite uses only `std`.

## Contents

- [Quick start](#quick-start)
- [Defining models with your structs](#defining-models-with-your-structs)
  - [Annotating the container and fields](#annotating-the-container-and-fields)
  - [Type inference](#type-inference)
  - [Enums](#enums)
  - [Newtypes and borrowed data](#newtypes-and-borrowed-data)
  - [Unions](#unions)
  - [Serde bridge (optional feature)](#serde-bridge-optional-feature)
  - [Construction, defaults and absent members](#construction-defaults-and-absent-members)
  - [Evolving a protocol safely](#evolving-a-protocol-safely)
  - [Entry points](#entry-points)
- [Advanced: row/schema API](#advanced-rowschema-api)
- [Member encoding details](#member-encoding-details)
  - [Supported member types](#supported-member-types)
  - [Member options](#member-options)
  - [Integer formats](#integer-formats)
  - [Length framing, fixed size and padding](#length-framing-fixed-size-and-padding)
  - [Bit fields](#bit-fields)
  - [Counts from another field](#counts-from-another-field)
  - [Conditional members with `when`](#conditional-members-with-when)
  - [Protocol versioning with `optional`](#protocol-versioning-with-optional)
  - [Polymorphism with unions](#polymorphism-with-unions)
  - [Protocol handshake with layouts](#protocol-handshake-with-layouts)
  - [String encodings](#string-encodings)
  - [Custom converters](#custom-converters)
  - [Serializing into existing streams](#serializing-into-existing-streams)
  - [Framing a message stream](#framing-a-message-stream)
  - [Tagged envelopes (opt-in)](#tagged-envelopes-opt-in)
  - [Safety limits](#safety-limits)
  - [Diagnostics: baselines and inspection](#diagnostics-baselines-and-inspection)
  - [JSON projection](#json-projection)
  - [Schema IDL](#schema-idl)
  - [Exporting schemas](#exporting-schemas)
  - [Error handling](#error-handling)
- [Runtime values](#runtime-values)
- [Direct stream operations (no models)](#direct-stream-operations-no-models)
  - [Two-object style: `WireWriter` / `WireReader`](#two-object-style-wirewriter--wirereader)
  - [One-object style: `MutableStream` / `ImmutableStream` / `StreamBuilder`](#one-object-style-mutablestream--immutablestream--streambuilder)
  - [Endianness](#endianness)
  - [Bit helpers, chunks, pointer](#bit-helpers-chunks-pointer)
  - [Name mapping from .NET](#name-mapping-from-net)
- [Parity with the .NET implementation](#parity-with-the-net-implementation)
- [API summary](#api-summary)
- [3.3.0 additions](#330-additions)
- [Build and test](#build-and-test)
- [Project layout](#project-layout)
- [Part of the StreamScribe family](#part-of-the-streamscribe-family)
- [License](#license)

## Quick start

Models are plain structs with `#[derive(ScribeModel)]` — the Rust analogue of .NET's
`[ScribeSerializable]` classes. The derive (in the companion `streamscribe-derive`
proc-macro crate, enabled by the `derive` feature) generates a `ScribeModel` trait impl:
conversion to/from the wire `Row` plus the default `to_bytes()`/`from_bytes()` foldings,
over the same codec, so bytes are identical to the equivalent `define_model` schema:

```toml
[dependencies]
streamscribe = { version = "3.3.1", features = ["derive"] }
```

```Rust
use streamscribe::ScribeModel;

#[derive(ScribeModel, Debug, PartialEq)]
#[scribe(name = "Player")]
pub struct Player {
    #[scribe(order = 0)]
    pub id: i32,
    #[scribe(order = 1)]
    pub name: String,
    #[scribe(order = 2)]
    pub scores: Vec<i32>,
}

let player = Player { id: 42, name: "Nova".to_string(), scores: vec![7, 9] };
let bytes = player.to_bytes()?;
let back = Player::from_bytes(&bytes)?;
assert_eq!(back, player);
```

In .NET the same model is a `[ScribeSerializable]` class — the bytes are interchangeable.

## Defining models with your structs

### Annotating the container and fields

`#[scribe(...)]` on the struct sets container options; `#[scribe(...)]` on each field
describes its wire encoding. `order` is required on every serialized field, must be unique
(unless sharing a bit-field group), and defines wire position — declaration order in the
struct is irrelevant. Unannotated fields are skipped; `skip` documents intent.

Container options:

| Option | Meaning |
|---|---|
| `name = "Player"` | Stable wire type name (default: the type name); feeds layout hashing/schema export |
| `default_endian = "big"` | Model-wide byte order (`"little"`/`"big"`) |
| `default_length_prefix = "u16"` | Model-wide default framing (`"varUInt32"`/`"u8"`/`"u16"`/`"u32"`/`"none"`) |
| `underlying = "uint16"` | Enum/transparent scalar selection (see below) |
| `transparent` | Single-field newtype: encode exactly as the inner value |

Field options (all named `key = value`; unknown keys are compile errors):

| Option | Meaning |
|---|---|
| `order = N` | Wire position (required) |
| `type = "uint32"` | Wire type override — a scalar wire name, or `"enum"`/`"array"`/`"string"`/`"bytes"`/`"model"`/`"union"`/`"custom"` |
| `endian = "big"` | Per-field byte order |
| `format = "varInt32"` | Integer encoding (24/48-bit packing, varints); see [Integer formats](#integer-formats) |
| `prefix = "u16"` | Length/count framing for strings, bytes, collections |
| `encoding = "latin1"` | Text encoding for string fields |
| `fixed_length = 8` | Exact byte/element count, no prefix |
| `bit_offset = 2`, `bit_width = 3` | Bit-field packing into the unit shared at this `order`; see [Bit fields](#bit-fields) |
| `when = "mode == Fast"` | Present only when the condition over an earlier field holds |
| `count_from = "count"` | Earlier integral field supplies the byte/element count (no prefix) |
| `optional` | Trailing field that may be absent at end of input |
| `pad_after = 2` | Zero bytes written (and skipped on read) after this field |
| `converter = "crc32"` | Registered custom converter by name; see [Custom converters](#custom-converters) |
| `skip` | Exclude this field explicitly |
| `transparent` | Field encodes exactly as its inner newtype value |

The options combine in one attribute, and schema problems are compile errors where
possible (unknown options, missing `order`, bad literals, via `syn` spans); the generated
`model_def()` still validates through `define_model` at first use.

### Type inference

Rust types map to wire types by default:

| Rust type | Wire type |
|---|---|
| `bool` | `bool` |
| `i8`…`i64`, `u8`…`u64` | matching fixed-width ints (override with `type = "uint32"` etc.) |
| `f32`, `f64`, `f16` | `float32` / `float64` / `float16` |
| `String`, `Cow<'_, str>` | `string` (deserialization yields `Cow::Owned`; plain `&str` fields are rejected with a pointer to `Cow`) |
| `Vec<u8>`, `Cow<'_, [u8]>` | `bytes` |
| `Vec<T>`, `[T; N]` | `array` of `T` (fixed arrays also set the fixed length) |
| `Option<T>` | trailing-optional `T` |
| nested derived struct | `model` (inline, in field order) |
| `ScribeGuid`, `ScribeDecimal`, `ScribeDateTimeOffset` | `guid` / `decimal` / `datetimeoffset` |

A realistic packet exercising the less obvious options together:

```Rust
#[derive(ScribeModel, Debug, PartialEq)]
pub struct BitsPacket {
    #[scribe(order = 0, bit_width = 2)]
    pub kind: i32,
    #[scribe(order = 0, bit_offset = 2, bit_width = 3)]
    pub flags: i32,
    #[scribe(order = 1)]
    pub count: i32,
    #[scribe(order = 2, count_from = "count")]
    pub items: Vec<i32>,
    #[scribe(order = 3, pad_after = 2)]
    pub tail: i32,
    #[scribe(order = 4)]
    pub note: Option<String>, // Option<T> = trailing optional
}
```

### Enums

Fieldless enums derive inherent helpers — `scribe_enum_def()`, `to_scribe_value()`, and
`from_scribe_value(&Value)` — and container `#[scribe(underlying = "uint16")]` selects the
integral scalar (default `int32`). Discriminants are explicit literals or ordinals
(0-based). Use one as a field type with the explicit override `#[scribe(type = "enum")]` —
the derive cannot distinguish an enum from a nested struct by name alone:

```Rust
#[derive(ScribeModel, Debug, PartialEq, Eq, Clone, Copy)]
pub enum Mode {
    Off,
    Fast = 5,
}

#[derive(ScribeModel, Debug, PartialEq)]
pub struct ModePacket {
    #[scribe(order = 0, type = "enum")]
    pub mode: Mode,
    #[scribe(order = 1, when = "mode == Fast")] // names resolve via the enum def
    pub extra: String,
    #[scribe(order = 2)]
    pub path: Vec<Vec2>,
}
```

Enum names in `when` literals (`"mode == Fast"`) resolve through the enum definition at
schema-validation time; hex/negative discriminants and duplicate discriminants are
reported as schema errors. See [Conditional members with `when`](#conditional-members-with-when).

### Newtypes and borrowed data

- **Transparent newtypes:** `#[derive(ScribeModel)] #[scribe(transparent)]` on a
  single-field tuple struct (`struct UserId(u32)`) implements `ScribeTransparent`; mark the
  field in the parent with `#[scribe(order = N, transparent)]` and it encodes exactly as
  the inner value — no wrapper bytes, no schema node of its own.
- **Borrowed strings:** `Cow<'_, str>` and `Cow<'_, [u8]>` fields infer as string/bytes
  (deserialization yields `Cow::Owned`). Plain `&str` fields are rejected, because an owned
  row cannot lend borrowed data honestly.

### Unions

Two supported shapes, both byte-identical to the manual `UnionDef` API:

- **Manual cases:** build a `UnionDef` from the case structs' `model_def()` (each case
  still derives `ScribeModel`) and convert case rows with `to_row()`/`from_row()` — see the
  union interop test in `tests/derive_model.rs`.
- **Derived unions:** an enum whose variants are tuple variants holding one case struct
  each (`enum Shape { Circle(Circle), Square(Square) }`) derives `scribe_union_def()`,
  `to_scribe_union_value()`, and `from_scribe_union_value()`; per-variant
  `#[scribe(tag = N)]` (or an integer discriminant, or sequential ordinals) sets the wire
  tag. Use it as a field type with `#[scribe(order = N, type = "union")]`.

See [Polymorphism with unions](#polymorphism-with-unions) for the wire rules either way.

### Serde bridge (optional feature)

With the `serde` feature, any `ScribeModel` type (derived or hand-written) goes
through the `ScribeModelRef` / `ScribeModelValue` wrappers in
`streamscribe::serde_bridge` (a blanket foreign-trait impl would violate the
orphan rule), so models compose with serde formats (JSON, TOML, …) while
`to_bytes()` keeps the binary wire format:

```toml
streamscribe = { version = "3.3.1", features = ["derive", "serde"] }
```

A model serializes as a map of member name -> runtime `Value` (ticks stay raw i64 counts,
guid/decimal as strings, `DateTimeOffset` as `{ticks, offsetMinutes}`, unions as
`{tag, value}`); deserialization funnels through `from_row`, so errors match the binary
path.

### Construction, defaults and absent members

`from_bytes`/`from_row` build the struct field by field from the decoded row:

- A required member missing from the row is a clear error
  (`missing field 'id'`), not a silent default — malformed/truncated payloads fail loudly
  with `ScribeError` instead of producing half-built structs.
- **`when`-gated members** absent on the wire take the type's `Default` (`""` for `String`,
  `0` for integers) — absence is indistinguishable from an explicitly written default in
  every port, so keep gated invariants in the condition, not the value.
- **`Option<T>` trailing members** absent at end of input read as
  `Some(`T::default()`)` — the core reader fills the type default for a
  missing trailing member (absence is indistinguishable from an explicitly
  written default in every port). Append new `Option<T>` fields last as
  your protocol evolves, and test for the default value to detect old
  payloads.

### Evolving a protocol safely

- **Append, never renumber.** `order` values are the wire contract.
- **New fields go last** as `Option<T>` (trailing) or behind a `when` gate.
- **Lock the format in tests** with a baseline — see
  [Diagnostics: baselines and inspection](#diagnostics-baselines-and-inspection).

### Entry points

| Call | Returns | Notes |
|---|---|---|
| `player.to_bytes()` | `Result<Vec<u8>, ScribeError>` | Trait default folding over the row codec |
| `Player::from_bytes(&bytes)` | `Result<Player, ScribeError>` | Decodes and builds field by field |
| `Player::model_def()` | `ModelDef` | The derived, validated schema for layout/schema tooling |
| `player.to_row()` / `Player::from_row(&row)` | `Row` / `Result<Player, _>` | Byte-free conversion, same errors as the binary path |
| `Mode::scribe_enum_def()` / `to_scribe_value()` / `from_scribe_value(&v)` | enum helpers | Fieldless-enum derives (above) |
| `Shape::scribe_union_def()` / `to_scribe_union_value()` / `from_scribe_union_value(&v)` | union helpers | Derived tuple-variant unions (above) |

## Advanced: row/schema API

The schema-as-data API (`define_model` over `ModelDef`/`FieldDef`/`TypeOptions`, rows as
`Row` of `Value`) remains for dynamic or generated schemas — IDL documents, persisted
definitions, protocol bridges, and tests:

```Rust
use streamscribe::types::*;
use streamscribe::model::{define_model, serialize, deserialize};

let player = define_model(ModelDef::new("Player", vec![
    FieldDef::new("Id", 0, TypeOptions::scalar(ScalarType::Int32)),
    FieldDef::new("Name", 1, TypeOptions::string()),
    FieldDef::new("Scores", 2, TypeOptions::array(TypeOptions::scalar(ScalarType::Int32))),
])).unwrap();

let bytes = serialize(&player, &row(vec![
    ("Id", Value::Int(42)),
    ("Name", Value::Str("Nova".into())),
    ("Scores", Value::List(vec![Value::Int(7), Value::Int(9)])),
])).unwrap();

let back = deserialize(&player, &bytes).unwrap();
assert_eq!(row_get(&back, "Id"), Some(&Value::Int(42)));
```

`define_model` validates the schema (duplicate orders outside bit groups, bit-field widths,
`CountFrom`/`When` sources, converter shapes) and returns
`Err(ScribeError::Format(..))` instead of producing a broken plan. Members are always
written in field order, whatever order the row lists them in. The runtime `Value` form for
each wire type is documented under [Runtime values](#runtime-values). For hand-written
domain types, derived structs are the better default — the derive cannot drift from the
wire format, because it emits the very same schema this API validates (the derive test
suite asserts byte-equality against hand-built schemas for every case).

## Member encoding details

### Supported member types

`TypeOptions` constructors cover the whole wire type system:

| Constructor | Wire type(s) |
|---|---|
| `TypeOptions::scalar(ScalarType::Bool/Byte/SByte/Int16/UInt16/Char/Int32/UInt32/Int64/UInt64/Float16/Float32/Float64/Guid/DateTime/TimeSpan/DateTimeOffset/Decimal)` | the scalar itself |
| `TypeOptions::string()` | length-prefixed (or fixed-length) text |
| `TypeOptions::bytes()` | length-prefixed (or fixed-length) blob |
| `TypeOptions::enum_def(Arc<EnumDef>)` | underlying integral of the enum |
| `TypeOptions::model(Arc<ModelDef>)` | nested model, inline |
| `TypeOptions::union(Arc<UnionDef>)` | VarUInt32 tag + case payload |
| `TypeOptions::array(element)` | counted collection of the element type |
| `TypeOptions::custom(converter)` | bytes owned by a `ScribeConverter` |

Enums are plain definitions (a fieldless enum can also derive the
`scribe_enum_def` helpers — see [Defining models with your structs](#defining-models-with-your-structs)):

```Rust
let mut kind = EnumDef::new("ModeKind", ScalarType::Int32);
kind.values.insert("Off".into(), 0);
kind.values.insert("On".into(), 1);
let mode_ty = TypeOptions::enum_def(Arc::new(kind));
```

The `values` map (name → `i128`) is what `when` literals resolve against
(see below); at runtime an enum member is just `Value::Int`/`Value::UInt`.

Collection flavor matters only to the layout hash (wire bytes identical):
set `collection: CollectionKind::List` on `TypeOptions` to mirror a .NET
`List<T>` member instead of an array — `layout_hash` then differs exactly
as in .NET.

### Member options

`TypeOptions` builders (each consumes and returns `Self`):

| Builder | Effect |
|---|---|
| `.with_endian(Endian::Big)` | per-member byte order (falls back to the model default, then little) |
| `.with_format(IntFormat::VarUInt32)` | integer encoding (see [Integer formats](#integer-formats)) |
| `.with_prefix(ScribeLengthPrefix::U16)` | length framing for strings/blobs/collections |
| `.with_encoding(ScribeTextEncoding::Latin1)` | string encoding |
| `.with_fixed_length(n)` | exact count, no prefix (strings/bytes/arrays) |
| `.with_converter(arc)` | attach a custom converter to this member |
| `.with_converter_name("name")` | resolve a converter from the named registry |

`FieldDef` builders:

| Builder | Effect |
|---|---|
| `.with_bits(offset, width)` | bit-field packing (see [Bit fields](#bit-fields)) |
| `.with_count_from("Length")` | count read/written from a sibling member |
| `.with_when("Armed")` | conditional presence (see [`when`](#conditional-members-with-when)) |
| `.with_optional(true)` | trailing version-tolerant member |
| `.with_pad_after(n)` | `n` zero bytes after the member |

`ModelDef` itself carries optional `default_endian` and
`default_length_prefix` fields (set them directly on the struct after
`ModelDef::new`, or leave unset for the wire defaults: little-endian +
VarUInt32 prefixes).

### Integer formats

`IntFormat` selects the integer encoding per member (`.with_format(..)`),
mirroring .NET's `ScribeFormat`:

| `IntFormat` | Encoding |
|---|---|
| `Default` | fixed width implied by the scalar type |
| `UInt24` / `Int24` | unsigned / signed 24-bit |
| `UInt48` / `Int48` | unsigned / signed 48-bit |
| `VarUInt32` | variable-length unsigned 32-bit (7-bit groups) |
| `VarInt32` | variable-length signed 32-bit (sign-bit form — not zigzag) |
| `SevenBit` | .NET 7-bit-encoded int (also used for `char` and length prefixes; −1 is five bytes, like `BinaryWriter`) |

```Rust
FieldDef::new("C", 2, TypeOptions::scalar(ScalarType::UInt32).with_format(IntFormat::VarUInt32))
FieldDef::new("D", 3, TypeOptions::scalar(ScalarType::Int32).with_format(IntFormat::Int24))
```

### Length framing, fixed size and padding

`ScribeLengthPrefix` (`.with_prefix(..)`): `VarUInt32` (default), `U8` (max 255),
`U16` (max 65535, member endian), `U32` (member endian), `None` (only with
`fixed_length`, or to end of input). Overflow on write errors with the
standard messages.

`.with_fixed_length(n)` writes exactly `n` bytes/elements with no prefix —
for strings the payload is padded/truncated to `n` bytes. On read, a
fixed-length string is cut at the first NUL — or uses the whole payload
when there is none (the .NET-correct behavior; the TypeScript/Go ports have
a historical quirk returning `""` there).

`.with_pad_after(n)` appends `n` zero bytes after the member on write and
skips them on read:

```Rust
let framing = define_model(ModelDef::new("GoldenFraming", vec![
    FieldDef::new("Length", 0, TypeOptions::scalar(ScalarType::UInt32)),
    FieldDef::new("Payload", 1, TypeOptions::bytes()).with_count_from("Length"),
    FieldDef::new("Tag", 2, TypeOptions::bytes().with_fixed_length(4)),
    FieldDef::new("Check", 3, TypeOptions::scalar(ScalarType::UInt16)).with_pad_after(2),
])).unwrap();
```

### Bit fields

Fields sharing one `Order` and marked `.with_bits(offset, width)` pack
LSB-first into a single unit (the unit width is the max offset+width,
rounded into the scalar's width):

```Rust
let bits = define_model(ModelDef::new("GoldenBits", vec![
    FieldDef::new("Kind", 0, TypeOptions::scalar(ScalarType::UInt32)).with_bits(0, 2),
    FieldDef::new("Flags", 0, TypeOptions::scalar(ScalarType::UInt32)).with_bits(2, 3),
])).unwrap();
```

`define_model` validates widths, overlaps and that bit fields don't mix
with whole members at the same order. Writing a value that doesn't fit the
declared width is an error. Duplicate `Order` values are otherwise rejected
— bit groups are the one legal exception.

### Counts from another field

`.with_count_from("Length")` takes the element/byte count from a sibling
integral member instead of a length prefix. On write the count is verified
against the actual collection — a mismatch throws
(`Value::UInt(9)` against a 1-byte payload fails with a `CountFrom` error);
on read the named field drives the count:

```Rust
FieldDef::new("Payload", 1, TypeOptions::bytes()).with_count_from("Length")
```

`CountFrom` works for `bytes`, strings and arrays, and composes with bit
fields and `when`.

### Conditional members with `when`

`.with_when("…")` makes a member present only when the condition holds.
Supported forms (all checked against *earlier* members):

- a bare bool member: `.with_when("Armed")`
- boolean literals: `.with_when("Armed == true")` / `"Armed != false"`
- enum literals: `.with_when("Mode == On")` (the name resolves through the
  enum's `values` map)
- integral comparisons: `"Count != 0"`, `"Kind == 2"`, …

```Rust
let packet = define_model(ModelDef::new("ModePacket", vec![
    FieldDef::new("Mode", 0, TypeOptions::enum_def(mode_ty)),
    FieldDef::new("Extra", 1, TypeOptions::string()).with_when("Mode == On"),
])).unwrap();
```

When the condition is false the member is skipped on write and reads back
as the type default (`""`, `0`, …). The condition text is part of the
layout hash (canonicalized — see `when::canonical_when`).

### Protocol versioning with `optional`

`.with_optional(true)` marks a trailing member that may be absent at the
end of the payload (older writers). Reading a short payload yields the
type default instead of a truncation error; required members after an
optional one are rejected by `define_model`. This is the mechanism behind
the G6 golden vectors (full vs. short).

### Polymorphism with unions

A union is a VarUInt32 tag followed by the case model's bytes (WIRE-SPEC §9):

```Rust
let circle = define_model(ModelDef::new("Circle", vec![
    FieldDef::new("Radius", 0, TypeOptions::scalar(ScalarType::Float64)),
])).unwrap();
let label = define_model(ModelDef::new("Label", vec![
    FieldDef::new("Text", 0, TypeOptions::string()),
])).unwrap();
let shape = UnionDef::new("Shape", vec![(1, Arc::new(circle)), (2, Arc::new(label))]);

let value = Value::Union {
    tag: 2,
    value: Box::new(row(vec![("Text", Value::Str("hi".into()))])),
};
```

- Attach with `TypeOptions::union(Arc<UnionDef>)`; build values with the
  `Value::Union { tag, value }` literal or `unions::union_value(tag, row)`.
- Reading an unknown tag is a format error ("Unknown union tag N") — the
  version-skew signal. Nested unions and a case belonging to two unions are
  rejected at `define_model`/construction time.
- `unions::union_tag_of(&value)` / `unions::union_row_of(&value)` project a
  `Value` back to its parts.

### Protocol handshake with layouts

Every model/union has a stable FNV-1a layout hash — the same fingerprint
every StreamScribe port computes, so peers can refuse mismatched schemas
before exchanging payloads:

```Rust
use streamscribe::layout::{LayoutTarget, ensure_compatible, fingerprint, layout_hash};

let target = LayoutTarget::Model(player.clone());
let mine = fingerprint(&target);                 // hex string
ensure_compatible(&target, &remote_fingerprint)?; // Err(ScribeError::Handshake(_)) on mismatch
let _ = layout_hash(&target);                     // 16-hex-digit FNV-1a hash
let text = streamscribe::layout::dump_layout(&target); // human-readable resolved layout
```

Hash parity with a .NET peer requires the same type *names* .NET would
report (full names such as `"System.Int32"` for scalars; model/enum names
as declared) — the schema API makes that explicit, unlike reflection ports.
`dump_layout` prints orders, types, formats, prefixes, encodings, bit
groups, `when`/`countFrom`/`optional` markers and converter names for
debugging. `layout::stable_type_name(&TypeOptions)` exposes the canonical
spelling used in hashes.

### String encodings

`ScribeTextEncoding` (`.with_encoding(..)`): `Utf8` (default), `Ascii`, `Latin1`
(ISO-8859-1), `Utf16Le`, `Utf16Be`. Documented divergence: ASCII members
mask bytes to 7 bits on encode in this port (decoding is as-is), where
.NET rejects >127 on encode — see the `text` module docs. The low-level
helpers are `text::encode_string` / `text::decode_string`, and
`typed::decode_fixed_text` implements the fixed-length NUL cut described
above.

### Custom converters

A converter owns its member's bytes completely (WIRE-SPEC §11). The trait:

```Rust
pub trait ScribeConverter: Send + Sync {
    fn name(&self) -> &str;  // stable name for layout hashing (built-ins carry .NET names)
    fn write(&self, writer: &mut WireWriter, value: &Value, ctx: &ConverterContext) -> Result<()>;
    fn read(&self, reader: &mut WireReader, ctx: &ConverterContext) -> Result<Value>;
}
```

`ConverterContext` carries the member's effective `Endian` and the active
`ScribeOptions` caps. Attach one inline:

```Rust
use streamscribe::converters::{crc32_converter, lz4_converter};

FieldDef::new("Data", 1, TypeOptions::bytes()).with_count_from("Length")
FieldDef::new("Checksum", 2, TypeOptions::scalar(ScalarType::UInt32).with_converter(crc32_converter()))
FieldDef::new("Blob", 3, TypeOptions::bytes().with_converter(lz4_converter()))
```

Built-ins:

- `crc32_converter()` — writes the member, then a CRC-32 of all preceding
  bytes; verifies on read ("CRC32 mismatch" on corruption).
- `lz4_converter()` — LZ4 block form (VarUInt32 original length + VarUInt32
  compressed length + raw block; empty = two zero prefixes). The raw codec
  is `lz4::encode_lz4_block` / `lz4::decode_lz4_block(source, expected, max)`.
- Brotli: `brotli::make_brotli_converter(max_array_length, codec)` where
  `codec: Option<Arc<dyn BrotliCodec>>`
  (`compress(&self, data) -> Result<Vec<u8>>`,
  `decompress(&self, data, max_output) -> Result<Vec<u8>>`). Rust's std has
  no Brotli and this crate is dependency-free, so without a codec,
  reads/writes fail with a clear "Brotli codec unavailable" error — supply
  e.g. a wrapper around the `brotli` crate. The wire form is identical to
  .NET's `ScribeBrotliConverter`.

Named converters (process-wide registry, mirroring
`[ScribeConverter("name")]`):

```Rust
use std::sync::Arc;
use streamscribe::converters::register_converter;

register_converter("my/add-one", my_converter_arc, Some("int32".into())).unwrap();
FieldDef::new("Offset", 1, TypeOptions::scalar(ScalarType::Int32).with_converter_name("my/add-one"))
```

Rules mirror .NET: names are case-sensitive, duplicates are an error, there
is no unregister, and registration must happen before first use. The
optional `value_type` pins the wire type the converter handles — a member
whose type text doesn't match exactly fails at serialize time, as does an
unknown name. The name participates in the layout hash
(`named:<name>`) and in `dump_layout`/`inspect` output.
`resolve_named_converter(name, field_type, label)` and
`clear_named_converters_for_tests()` are also exported.

### Serializing into existing streams

```Rust
use streamscribe::model::{read_object, serialized_size, write_object};
use streamscribe::reader::WireReader;
use streamscribe::types::ScribeOptions;
use streamscribe::writer::WireWriter;

let options = ScribeOptions::default();
let mut w = WireWriter::new();
write_object(&mut w, &model, &value, options).unwrap();
assert_eq!(serialized_size(&model, &value).unwrap(), w.as_bytes().len());

let mut r = WireReader::new(w.as_bytes());
let back = read_object(&mut r, &model, options).unwrap();
```

- `model::serialize` / `deserialize` are the one-shot forms;
  `serialize_with_options` / `deserialize_with_options` take `ScribeOptions`.
- `model::write_model` / `read_model` are the `CodecContext`-threaded inner
  walk (what the typed codec and stream layer use).
- `MutableStream::write_model` / `read_model` write/read at the stream
  cursor, so models compose inside larger hand-built buffers.

### Framing a message stream

Length-prefixed frames (default: u32 little-endian, byte-identical to the
pre-3.3.0 .NET framing):

```Rust
use streamscribe::framing::{ScribeFramingOptions, read_message_frame, write_message_frame};

let opts = ScribeFramingOptions::default();
let mut bytes = write_message_frame(&[1, 2, 3], &opts).unwrap();
bytes.extend(write_message_frame(b"second", &opts).unwrap());

let mut frames = Vec::new();
let mut offset = 0;
while offset < bytes.len() {
    let (payload, next) = read_message_frame(&bytes, offset, &opts).unwrap();
    frames.push(payload);
    offset = next;
}
```

- `write_message_frame(payload, &opts) -> Result<Vec<u8>>`,
  `read_message_frame(bytes, offset, &opts) -> Result<(Vec<u8>, usize)>` (payload +
  next offset; a truncated frame is `Err(ScribeError::TruncatedInput(_))`).
- Model payloads directly: `write_message(&model, &row, &opts)` /
  `read_message(&model, bytes, &opts)`.
- Options builder: `ScribeFramingOptions::default()
  .with_prefix(ScribeFrameLengthPrefix::U8 | U16 | U32)
  .with_endian(Endian::Big).with_compression(ScribeFrameCompression::Lz4)
  .with_max_payload(n)`. Prefix overflow on write is an error (300 bytes
  into a U8 frame fails).
- Per-frame LZ4 (`ScribeFrameCompression::Lz4`): each payload is wrapped as
  VarUInt32 original length + VarUInt32 compressed length + LZ4 block; the
  empty payload is the `[0, 0]` form. Standalone helpers:
  `compress_frame_payload(payload, max)` / `decompress_frame_payload(payload, max)`.
- Diagnostics: `scan_frames(bytes, &opts) -> Vec<ScribeFrameInfo>` never throws —
  `ScribeFrameInfo { index, offset, payload_length, payload_offset, total_length,
  complete }`, with `complete = false` on a truncated final frame.

This port is buffer-oriented (there is no async chunk-stream framing): feed
it whatever transport you use by accumulating bytes and calling
`read_message_frame` with the running offset. The bytes on the wire are identical.

### Tagged envelopes (opt-in)

WIRE-SPEC §14: strictly-increasing `u32` tag + `u32` length (both
little-endian) + payload. Tag 0 is reserved. This is a distinct opt-in
contract — never a retrofit of the ordered format.

```Rust
use streamscribe::framing::{TaggedOptions, read_all_fields, write_all_fields, write_tagged};

let bytes = write_tagged(&[(7, &[9u8][..]), (1, &[1u8, 2][..])]).unwrap(); // sorted on write
let fields = read_all_fields(&bytes, &TaggedOptions::default()).unwrap();
assert_eq!(fields.iter().map(|f| f.tag).collect::<Vec<_>>(), vec![1, 7]);

// Unknown-field preservation: read everything, edit/rebuild, write back.
let rewritten = write_all_fields(&fields, &TaggedOptions::default()).unwrap();
assert_eq!(read_all_fields(&rewritten, &TaggedOptions::default()).unwrap(), fields);
```

- `write_tagged(&[(tag, payload), …])` sorts and validates (tag 0 and
  duplicates error). `TaggedOptions { reserved_tags: vec![…],
  max_message_length: 0 }` additionally refuses reserved tags on write and
  rejects them when known on read (`0` = the default 1,000,000 cap).
- `write_all_fields(&[ScribeTaggedField { tag, payload }, …], &opts)` validates
  strictly-increasing order (it does *not* sort — order is the caller's
  preservation contract).
- `scan_tagged_fields(bytes) -> Vec<ScribeTaggedFieldInfo>` is the non-throwing
  diagnostic form.

### Safety limits

Two caps mirror .NET and apply everywhere a length is read from the wire:

- `ScribeOptions::default().max_array_length` = **1,000,000** items/bytes
  per prefixed read;
- `max_depth` = **64** nested-model levels.

Pass custom caps via `serialize_with_options` /
`deserialize_with_options`, `ScribeOptions` on `write_object`/`read_object`,
or `WireReader::with_cap` for hand-rolled reads. Exceeding a cap is a
`ScribeError::Format` — never an allocation attempt. The test suite fuzzes
every truncation/corruption of the golden payloads: each either parses or
fails with a typed `ScribeError`, never a panic.

### Diagnostics: baselines and inspection

```Rust
use streamscribe::debug::{baselines_match, dump_baseline, inspect, verify_baseline};
use streamscribe::layout::LayoutTarget;

let roots = vec![LayoutTarget::Model(player.clone())];
let baseline = dump_baseline(&roots);            // .NET DumpBaseline text format
verify_baseline(&baseline, &roots).unwrap();     // Err listing every drift found
let same = baselines_match(&baseline, &baseline).unwrap(); // order/comment-insensitive

let dump = inspect(&LayoutTarget::Model(player), &bytes).unwrap(); // annotated hex dump
```

- **Baselines** guard member orders as wire contracts: member removals,
  renumbers, union case-set changes and newly-required members fail
  verification; added optional members and new types pass — the identical
  evolution policy and text format as `ScribeDebug.DumpBaseline`.
  `baselines_match(expected, actual) -> Result<bool>` compares two baseline
  texts ignoring line order and comments.
- **Inspect** produces the annotated dump (`inspect_entries` /
  `inspect_entries_with_options` return the structured `Vec<ScribeInspectEntry>`
  form): byte spans, decoded previews, absent-`when`/truncated markers,
  capped at 20,000 lines. Marker error text quotes this port's messages
  (the .NET dump quotes its own runtime's).

### JSON projection

`serialize_json` / `deserialize_json` (and `serialize_json_union` /
`deserialize_json_union` for union roots) implement the shared JSON mapping
for model/union roots via `LayoutTarget`:

```Rust
use streamscribe::json::{deserialize_json, serialize_json};
use streamscribe::layout::LayoutTarget;

let target = LayoutTarget::Model(outer);
let json = serialize_json(&target, &value).unwrap();   // Value::Model(row)
let back = deserialize_json(&target, &json).unwrap();   // Value::Model(row)
```

Mapping rules mirror `ScribeJson`: member names as keys, enums numeric,
`bytes` as base64, `guid`/`datetime`/`timespan`/`datetimeoffset` as ISO
strings, unions as `{"tag": CaseName, "value": {…}}`; `when`-absent members
are omitted, `optional` members at their default are omitted. ScribeConverter
members and non-finite floats are rejected in both directions, as are
integers outside the safe range. One documented divergence: JSON `float16`
reads back as canonical `Float16` bits (the other ports return a widened
number).

### Schema IDL

`idl::parse_idl(text) -> Result<ScribeIdlDocument>` parses the shared `.scribe`
grammar (the same text the .NET CLI's `schema idl` emits) into
`ScribeIdlDocument { models, enums, unions }` definitions that serialize and
export like hand-built ones:

```Rust
let doc = streamscribe::idl::parse_idl(
    "model Ping { 0: int32 seq }\n\
     union Signal { 1: Ping }\n\
     model Outer { 0: int32 id; 1: Signal signal }",
).unwrap();
assert_eq!(doc.unions[0].name, "Signal");
let outer = doc.models.iter().find(|m| m.name == "Outer").unwrap();
let defined = streamscribe::model::define_model(outer.as_ref().clone()).unwrap();
```

Model fields in the returned document are `Arc<ModelDef>` — clone out and
`define_model` as above. Unknown types, unknown options, duplicate orders
and union cases that aren't declared models are all parse errors with line
numbers.

### Exporting schemas

The `schema` module mirrors .NET's `ScribeSchema` outputs byte-for-byte.
Every exporter takes a `&LayoutTarget` and returns a `String`:

- `to_json_schema` — JSON Schema (draft 2020-12) of the JSON projection
- `to_type_script`, `to_python`, `to_go`, `to_rust`, `to_dart`, `to_kotlin` —
  annotated model definitions in each language
- `to_csharp` — C# classes with `[ScribeField]` attributes (unions emit
  `[ScribeSerializable]` + `[ScribeUnionCase(tag, typeof(Case))]` on an
  abstract partial class)
- `to_proto` — protobuf messages
- `to_type_script_model`, `to_python_model`, `to_go_model` — the
  *annotated StreamScribe model* forms for those ecosystems

### Error handling

All fallible operations return `Result<T>` (`std::result::Result<T,
ScribeError>`). The single enum mirrors the .NET exception split:

| Variant | Meaning |
|---|---|
| `ScribeError::Format(String)` | malformed data, schema problems, cap violations (`.NET ScribeSerializationException`) |
| `ScribeError::TruncatedInput(String)` | input ended early (`.NET EndOfStreamException`) |
| `ScribeError::PointerOverflow(String)` | cursor moved outside the buffer |
| `ScribeError::ContextNull(String)` | `StreamBuilder` used twice / built empty |
| `ScribeError::Handshake(String)` | layout fingerprint mismatch (`ensure_compatible`) |

Match on the variant, or use `err.message()` / `Display`. Message strings
mirror the .NET texts, so cross-port log grepping works.

## Runtime values

A model instance is a `Row` — `(name, value)` pairs in any order. Readers
produce these canonical `Value` forms:

| Wire type | `Value` |
|---|---|
| absent optional / unset | `Null` (reads back as the CLR-default analogue for the type) |
| `bool` | `Bool(bool)` |
| signed integrals, `char` | `Int(i64)` |
| unsigned integrals (incl. `uint64`) | `UInt(u64)` |
| `float32` / `float64` | `Float(f64)` (float32 widened exactly) |
| `float16` | `Float16(u16)` raw bits (convert with the `float16` module) |
| `string` / `bytes` | `Str(String)` / `Bytes(Vec<u8>)` |
| `guid` / `decimal` | `Guid(ScribeGuid)` / `Decimal(ScribeDecimal)` |
| `datetime` / `timespan` | `DateTimeTicks(i64)` / `TimeSpanTicks(i64)` (100ns units) |
| `datetimeoffset` | `DateTimeOffset(ScribeDateTimeOffset)` (clock ticks + offset minutes) |
| `enum` | `Int` / `UInt` of the underlying integral, by signedness |
| nested model / collection | `Model(Row)` / `List(Vec<Value>)` |
| `union` | `Union { tag: u32, value: Box<Row> }` |
| `custom` | `Value::Custom(Arc<dyn Any + Send + Sync>)` — whatever the converter returns |

Writers are lenient the other way (`Int`/`UInt` interchange where the value
fits), matching the other ports. Length prefixes, endianness, integer
formats (varint, 24/48-bit, seven-bit), text encodings
(UTF-8/ASCII/Latin-1/UTF-16), bit-field packing, `CountFrom`, `When`
conditions, trailing `Optional` members, `PadAfter`, fixed-length members,
custom/named converters, unions, message framing (configurable
prefix/endian, optional per-frame LZ4), and tagged envelopes with
unknown-field preservation are all supported — see [Defining models with your structs](#defining-models-with-your-structs).

## Direct stream operations (no models)

`WireWriter`/`WireReader` give the low-level append/cursor surface (every
primitive write/read, varints, length prefixes, GUID/datetime/timespan/
decimal helpers, `crc32()`/`crc32C()`). `MutableStream` is the fluent
one-cursor read/write stream, `ImmutableStream` the read-only copy, and
`StreamBuilder` the consume-once factory — mirroring the .NET
`IMutableStream`/`IImmutableStream`/`IStreamBuilder` layer. Bit-packing
helpers, bitwise helpers, `InteractivePointer`, and chunk partitioning
round out the low-level surface.

### Two-object style: `WireWriter` / `WireReader`

```Rust
use streamscribe::types::Endian;
use streamscribe::reader::WireReader;
use streamscribe::writer::WireWriter;

let mut w = WireWriter::new();
w.write_i32(0x0102_0304, Endian::Big);
w.write_u16(0x0506, Endian::Little);
w.write_i8(-5);
w.write_string_u8("hi").unwrap();
w.write_string_u16("hé").unwrap();
w.write_string_u32("x").unwrap();
w.write_f16(1.5, Endian::Little);
let bytes = w.into_bytes();

let mut r = WireReader::new(&bytes);
assert_eq!(r.read_i32(Endian::Big).unwrap(), 0x0102_0304);
assert_eq!(r.read_u16(Endian::Little).unwrap(), 0x0506);
assert_eq!(r.read_i8().unwrap(), -5);
assert_eq!(r.read_string_u8().unwrap(), "hi");
assert_eq!(r.read_string_u16().unwrap(), "hé");
assert_eq!(r.read_string_u32().unwrap(), "x");
assert_eq!(r.read_f16(Endian::Little).unwrap(), 1.5);
assert!(r.at_end());
assert_eq!(r.try_read_u8(), None);
```

- **Writer**: `write_u8/i8/bool`, `write_u16/i16/u32/i64/u64/f32/f64/f16`
  (explicit `Endian`), `write_f16_bits`, `write_char`, `write_uint24/
  int24/uint48/int48`, `write_var_uint32/64`, `write_var_int32/64`, the
  `*_native` host-endian variants, `write_length_prefix`, `write_guid`,
  `write_decimal`, `write_datetime_ticks`, `write_datetime_offset`,
  `write_string`/`write_blob` (encoding + prefix), `write_string_u8/u16/u32`
  (the .NET caps/messages apply — a 256-char U8 string errors), `write_bytes`,
  `write_padding`, `crc32()`/`crc32c()` over the bytes written so far, and
  `position()`/`as_bytes()`/`to_bytes()`/`into_bytes()`/`clear()`.
- **Reader**: the matching `read_*` methods returning `Result<_>`, plus
  `read_length_prefix`, `read_guid`, `read_decimal`, `read_datetime_ticks`,
  `read_datetime_offset`, `read_string`/`read_blob`, `read_string_u8/u16/u32`.
- **Cursor and bounds**: `position()`, `set_position(pos)` and
  `move_by(delta)` return `Err(ScribeError::PointerOverflow(_))` outside the
  buffer (the cursor is left unmoved), `align(n)`, `skip(n)`, `remaining()`,
  `at_end()`, `byte_at(i)`, `to_bytes()` (the whole buffer) and
  `remaining_bytes()`. `try_read_u8()`/`try_read_bytes(n)` are atomic — they
  return `None` and do not advance when too few bytes remain.
  `read_exactly_into(&mut dest)` fails with the standard
  "Cannot read N bytes at position P (got M)" message.
  `crc32()`/`crc32c()` on the reader cover the whole buffer, not just the
  consumed prefix.
- **Caps**: `WireReader::with_cap(bytes, max)` / `set_max_array_length(n)`
  bound length-prefixed reads (default 1,000,000, as in .NET).

### One-object style: `MutableStream` / `ImmutableStream` / `StreamBuilder`

```Rust
use streamscribe::stream::{create_mutable_stream, MutableStream};

let mut stream = MutableStream::new();
stream.write_bytes(&[0x44, 0x33, 0x22, 0x11]);
stream.write_bytes(&[2, b'O', b'k']);      // appends at the end (cursor was at end)
assert_eq!(stream.len(), 7);

stream.set_position(0);                     // writes now overwrite at the cursor
stream.write_bytes(&[0x66, 0x55]);
assert_eq!(&stream.to_bytes()[..2], &[0x66, 0x55]);
assert_eq!(stream.len(), 7);                // nothing was inserted

stream.fill_with(0xee);                     // replace every byte, cursor to end
let mut copy = stream.clone_stream();       // independent copy
```

- `MutableStream::from_bytes`/`from_vec`, `create_mutable_stream()`;
  `position()`/`set_position()` (infallible, clamped semantics like .NET),
  `read_bytes(n)`, `slice()`, `remaining()`, `crc32()`/`crc32c()`,
  `into_bytes()`. Model values ride the same cursor:
  `write_model(&model, &row, ScribeOptions::default())`,
  `read_model(&model, options)`, and `write_object_at_cursor`.
- `ImmutableStream::new(bytes)` / `create_immutable_stream(bytes)` — the
  read-only analogue wrapping a `WireReader` (`reader()`, `slice()`,
  `read_model(...)`).
- `StreamBuilder::new().with_mutable(ms)` / `.with_immutable(im)`, then
  `build_mutable_stream()` / `build_immutable_stream()` — **consume-once**:
  a second build (or building an empty builder) returns
  `Err(ScribeError::ContextNull(_))`. `StreamBuilder::get_instance()` and
  `create_stream_builder()` are the factory forms, mirroring .NET.

### Endianness

Every multi-byte primitive takes an explicit `Endian` (`Little` = the wire
default, `Big`). `Endian::parse("little" | "LE" | "big" | "BE")`,
`as_str()`, `is_little()` and `flipped()` are provided, plus `host_endian()`
and the `*_native` reader/writer methods for host byte order (parity with
the other ports; the wire default is always little-endian when unspecified).

### Bit helpers, chunks, pointer

- **Bit packing** (`bitpack` module, LSB-first): `mask_u32/mask_u64`,
  `get_bits`/`get_bits64`, `get_signed_bits`/`get_signed_bits64`,
  `set_bits`/`set_bits64`, `set_signed_bits`/`set_signed_bits64`,
  `pack_u32(&[(value, width), …])`, `pack_u64`, `unpack_u32(raw, &[widths])`,
  `unpack_u64` — all range-checked `Result`s mirroring the .NET messages.
- **Bitwise helpers** (`bitwise` module, generic over `BitInt`):
  `clear_bit`, `set_bit`, `is_bit_set`, `extract_value`, `insert_value`,
  `insert_value_masked`, `has_flag`, `set_flag`, `clear_flag`, `has_no_flag`.
- **Chunks** (`chunks` module): `generate_chunks(size, &[u8])` returns
  zero-copy borrowed views — `MemoryChunk { data: &[u8], position }` — where
  `position` is the source offset. `generate_chunks_from(size, iterator)`
  regroups an iterator of borrowed chunks into owned `Vec<u8>` chunks
  across producer boundaries. Size 0 is an error; an empty source yields one
  empty chunk, like .NET.
- **Interactive pointer** (`pointer` module): `InteractivePointer::new(start, stop)`
  with `current()`, `advance()`, `regress()`, `set_offset()`,
  `set_position()`, `set_boundaries()`, `set_start_boundary()` and
  `set_stop_boundary()` — every move outside `[start, stop]` returns
  `Err(ScribeError::PointerOverflow(_))` and leaves the cursor unmoved.

### Name mapping from .NET

| .NET | Rust |
|---|---|
| `ScribeSerializer.Serialize/Deserialize` (typed) | `model::serialize` / `model::deserialize` (schema rows) |
| `SerializeTo` / span APIs | `serialize` returns a fresh `Vec<u8>`; `deserialize` takes `&[u8]` (sub-slices fine) |
| `IMutableStream` / `IImmutableStream` / `IStreamBuilder` | `stream::MutableStream` / `ImmutableStream` / `StreamBuilder` |
| `IWriteContext` / `IReadContext` extensions | methods on `writer::WireWriter` / `reader::WireReader` |
| `BitPack` / `*BitwiseExtensions` | `bitpack::*` / `bitwise::*` (snake_case) |
| `MemoryPartitioner` / `MemoryChunk` | `chunks::generate_chunks` / `MemoryChunk` |
| `IInteractivePointer` | `pointer::InteractivePointer` |
| `ScribeDebug` | `debug::*` + `layout::*` |
| `EndOfStreamException` | `ScribeError::TruncatedInput(_)` |

## Parity with the .NET implementation

**Full parity for the wire format and everything built on it.** Every
golden vector (G1–G8, 9 files) decodes and re-encodes byte-identically; all
six .NET golden layout hashes reproduce exactly; baselines use the
identical text format and evolution policy; `inspect` mirrors the .NET
annotated dump; schema exports follow the same contract as `ScribeSchema`.
For the low-level layer, every .NET public type has a Rust counterpart (see
the [name mapping](#name-mapping-from-net)):

| .NET area | Rust status |
|---|---|
| `ScribeSerializer` + schema models | `model::serialize`/`deserialize` (+ options/object/size forms) — full parity, byte-identical both ways (schema API only; there is no reflection backend) |
| Stream contexts (`IWriteContext`, `IReadContext`, `IMutableStream`, `IImmutableStream`, `StreamBuilder`) | `WireWriter`, `WireReader`, `MutableStream`, `ImmutableStream`, `StreamBuilder` — full parity incl. overwrite-at-cursor, `fill_with`, consume-once builder |
| `ScribeExtensions` (endian-unified, native, 24/48-bit, varints, U8/U16/U32 strings, Half/Guid/DateTime, skip/padding/align, CRC32/CRC32C, `ReadInto`/`ReadExactly`, `Slice`) | methods on the above types — full parity |
| `BitPack`, `*BitwiseExtensions`, `MemoryPartitioner`/`MemoryChunk`, `IInteractivePointer` | `bitpack::*`, `bitwise::*`, `chunks::generate_chunks`, `pointer::InteractivePointer` — full parity |
| Converters (CRC32, LZ4, Brotli, named registry) | `crc32_converter()`, `lz4_converter()`, `brotli::make_brotli_converter` (pluggable codec), `register_converter` — full parity (see codec note below) |
| Framing, tagged envelopes, handshake (`ScribeProtocol`) | `write_message_frame`/`read_message_frame` (+ message forms, configurable prefix/endian, optional LZ4), `write_tagged`/`read_all_fields`/`write_all_fields`, `layout_hash`/`fingerprint`/`ensure_compatible` — full parity, buffer-oriented (see below) |
| Diagnostics (`ScribeDebug`: layout, hash, baseline, inspect), `ScribeSchema` | `dump_layout`, `layout_hash`, `dump_baseline`/`verify_baseline`/`baselines_match`, `inspect`/`inspect_entries`, `scan_frames`/`scan_tagged_fields`, `schema::to_*` — full parity |
| JSON projection (`ScribeJson`), schema IDL (`ScribeIdl`) | `json::serialize_json`/`deserialize_json`, `idl::parse_idl` — full parity |
| Source generator + analyzer + code fixes (compile-time layer, SS1001–SS1016) | **Not ported, by platform shape** — Rust has no Roslyn; the schema API is the model definition mechanism, validated at `define_model` time. There is no compile-time enforcement to mirror. |
| `streamscribe` CLI tool | **Not ported as a binary** — its operations (inspect/schema/baseline/handshake/IDL) are library functions above; wrap them in your own command/CI step. |
| `IBufferWriter<byte>` / span-pinning fast paths (`SerializeToSpan`, `Deserialize<T>(ReadOnlySpan)`) | **Adapted** — Rust ownership makes caller-span pinning unnecessary; `serialize` returns a fresh `Vec<u8>`, `deserialize` accepts any `&[u8]` (including sub-slices), and `WireReader` borrows its buffer with zero-copy views (`remaining_bytes`). |
| Async framing (`Stream`/`PipeReader`, cancellation tokens) | **Adapted** — synchronous buffer framing with explicit offsets (`read_message_frame` returns the next offset); drive it from whatever async transport you use. |
| Legacy reversed string encodings (`WriteStringBigEndian/LittleEndian`, `[Obsolete]` in .NET) | **Not ported** — obsolete upstream; use `write_string_u8/u16/u32`. |

Remaining by-platform-shape notes:

- **Brotli** needs an explicit codec: std has none. Pass one to
  `brotli::make_brotli_converter(max_array_length, Some(codec))` (adapter
  over a Brotli implementation whose `compress`/`decompress` match the
  `BrotliCodec` trait). Compressed bytes must be valid Brotli — encoders
  are not byte-identical across implementations, decoders are interoperable
  both ways. The bundled default converter errors clearly when used
  without a codec (covered by a test).
- **LZ4** compressed bytes are valid LZ4 blocks that every StreamScribe
  decoder reads, but are not byte-identical to the .NET encoder's output.
  (Decoders are byte-exact both ways.)
- **ASCII text** masks bytes to 7 bits on encode (see
  [String encodings](#string-encodings)).
- **Fixed-length strings** without a NUL use the whole payload (the
  .NET-correct behavior).
- **JSON `float16`** reads back as canonical `Float16` bits rather than a
  widened float (the correct, lossless behavior).
- TruncatedInput/malformed marker text in `inspect` quotes this port's error
  messages; float previews use Rust's float formatting and may differ in
  edge cases from .NET's.

## API summary

- **Crate root**: `VERSION`, `Result`, `ScribeError`,
  `DEFAULT_MAX_ARRAY_LENGTH`, `DEFAULT_MAX_DEPTH`, re-exports of the most
  used types (`ModelDef`, `FieldDef`, `TypeOptions`, `UnionDef`, `EnumDef`,
  `ScalarType`, `Endian`, `ScribeLengthPrefix`, `ScribeTextEncoding`, `IntFormat`,
  `CollectionKind`, `Value`, `Row`, `row`, `row_get`, `ScribeConverter`,
  `ConverterContext`, `ScribeOptions`, `CodecContext`, `ScribeDecimal`)
- **Direct streams**: `writer::WireWriter`, `reader::WireReader`,
  `stream::MutableStream` / `ImmutableStream` / `StreamBuilder`,
  `create_mutable_stream`, `create_immutable_stream`, `create_stream_builder`
- **Bit helpers**: `bitpack::{mask_u32, mask_u64, get_bits, get_bits64,
  set_bits, set_bits64, get_signed_bits, get_signed_bits64, set_signed_bits,
  set_signed_bits64, pack_u32, pack_u64, unpack_u32, unpack_u64}`;
  `bitwise::{clear_bit, set_bit, is_bit_set, extract_value, insert_value,
  insert_value_masked, has_flag, set_flag, clear_flag, has_no_flag}`
- **Chunks & pointer**: `chunks::{generate_chunks, generate_chunks_from,
  MemoryChunk}`, `pointer::InteractivePointer`
- **Models (schema)**: `model::{define_model, serialize, serialize_with_options,
  deserialize, deserialize_with_options, write_object, read_object,
  serialized_size, write_model, read_model, sort_fields, group_fields}`;
  `typed::{write_typed, read_typed, type_name_of, decode_fixed_text}`;
  `unions::{union_value, union_tag_of, union_row_of}`;
  `when::{parse_when, evaluate_when, canonical_when}`;
  `bitfields::{write_bit_group, read_bit_group, validate_bit_field, bitfield_scalar}`
- **Diagnostics**: `layout::{layout_hash, fingerprint, ensure_compatible,
  dump_layout, stable_type_name, LayoutTarget, ScribeHandshakeError}`,
  `debug::{dump_baseline, verify_baseline, baselines_match, inspect,
  inspect_with_options, inspect_entries, inspect_entries_with_options,
  ScribeInspectEntry}`
- **Schema export**: `schema::{to_json_schema, to_type_script, to_python,
  to_go, to_rust, to_dart, to_kotlin, to_csharp, to_proto,
  to_type_script_model, to_python_model, to_go_model, short_name}`
- **JSON & IDL**: `json::{serialize_json, serialize_json_with_options,
  deserialize_json, serialize_json_union, deserialize_json_union,
  quote_json_string, bytes_to_base64, base64_to_bytes, JsonSerializeOptions}`,
  `idl::{parse_idl, ScribeIdlDocument}`
- **Low-level codecs**: `crc32::{crc32, crc32c}`, `lz4::{encode_lz4_block,
  decode_lz4_block}`, `brotli::{make_brotli_converter, BrotliCodec,
  ScribeBrotliConverter}`, `float16::{f32_to_f16_bits, f16_bits_to_f32,
  f16_bits_to_f64, f64_to_f16_bits}`, `decimal::{ScribeDecimal (from_bits/to_bits,
  from_i64, new, parse, to_plain_string, to_f64), parse_decimal, MAX_MANTISSA}`,
  `guid::ScribeGuid (from_bytes/as_bytes, parse, from_canonical_bytes/to_canonical_bytes)`,
  `times::{format_datetime_ticks, format_timespan_ticks, parse_timespan_ticks,
  format_datetime_iso_utc, parse_datetime_iso_utc, format_datetime_offset_json,
  parse_datetime_offset_text, ScribeDateTimeOffset, days_from_civil,
  civil_from_days}`, `text::{encode_string, decode_string}`,
  `primitives::{write_scalar, read_scalar, write_enum, read_enum,
  value_to_i64, value_to_i128, value_to_f64}`, `types::host_endian`
- **Framing**: `framing::{write_message_frame, read_message_frame, write_message,
  read_message, scan_frames, compress_frame_payload, decompress_frame_payload,
  write_tagged, write_tagged_with_options, read_all_fields, write_all_fields,
  scan_tagged_fields, ScribeFramingOptions, ScribeFrameLengthPrefix, ScribeFrameCompression,
  ScribeFrameInfo, TaggedOptions, ScribeTaggedField, ScribeTaggedFieldInfo}`
- **Converters**: `converters::{crc32_converter, lz4_converter,
  register_converter, resolve_named_converter, clear_named_converters_for_tests}`,
  `types::{ScribeConverter, ConverterContext}`
- **Errors**: `errors::{ScribeError, Result, DEFAULT_MAX_ARRAY_LENGTH,
  DEFAULT_MAX_DEPTH}` (`Format` / `TruncatedInput` / `PointerOverflow` /
  `ContextNull` / `Handshake`)
- **Types**: `types::{ModelDef, FieldDef, TypeOptions, TypeKind, UnionDef,
  EnumDef, ScalarType, Endian, ScribeLengthPrefix, ScribeTextEncoding, IntFormat,
  CollectionKind, ScribeOptions, CodecContext, Value, Row, row, row_get,
  ScribeDecimal, ScribeGuid (via guid), ScribeDateTimeOffset (via times)}`

## 3.3.0 additions

- **Frame compression**: `ScribeFramingOptions::with_compression(ScribeFrameCompression::Lz4)`
  wraps each frame payload (VarUInt32 original length + VarUInt32
  compressed length + LZ4 block) in `write_message_frame`/`write_message`;
  `compress_frame_payload`/`decompress_frame_payload` are exported.
  Default remains none.
- **JSON projection**: `json::serialize_json`/`deserialize_json` (+ union
  variants) for model/union roots (member names, `when` omitted when false,
  `optional` omitted at default, unions as `{"tag": CaseName, "value": {…}}`,
  base64 bytes, ISO string times/guids; converter members and non-finite
  floats error).
- **Schema IDL**: `idl::parse_idl(text)` parses the `.scribe` grammar into
  an `ScribeIdlDocument` whose definitions serialize and feed every exporter.
- **Tagged preservation**: `read_all_fields`/`write_all_fields` round-trip
  unknown fields in wire order, with reserved-tag support in
  `TaggedOptions`.

## Build and test

```sh
cargo test                          # golden vectors + full transliterated test suite
cargo clippy --all-targets -- -D warnings
```

The suite (`tests/golden.rs`, 50 tests + doctests) decodes the nine frozen
vectors in `testdata/golden/` (byte-exact copies of the .NET fixtures — the
source of truth for the format) and re-encodes them byte-identically, then
covers layout hashing (including the .NET golden hashes), schema export,
baselines, inspection, framing (incl. prefix variants and LZ4 frames),
tagged envelopes and preservation, converters (CRC32/LZ4/named registry;
Brotli caps with no codec), the direct stream operations documented above,
the JSON projection, the IDL, and a truncation/corruption robustness sweep
over every golden payload. If a vector ever changes, the protocol changed —
ports never change it independently.

Requires Rust 1.70+ (MSRV is pinned in `Cargo.toml` as `rust-version`);
zero dependencies, including in tests. Typical editor settings are
committed in `.editorconfig`; see `CONTRIBUTING.md` for the project
standards (documented public API, golden-vector coverage for wire changes).

## Project layout

Workspace layout: the runtime library lives in `src/lib.rs` with modules
split by topic, integrated tests in `tests/`, golden vectors in
`testdata/`, and the `#[derive(ScribeModel)]` proc-macro in the
`streamscribe-derive` workspace member. Both crates publish to
crates.io at the same lockstep version (`streamscribe-derive` first);
the same tree is tagged per release on GitHub.

```
src/
  lib.rs        crate root: VERSION, module list, convenient re-exports
  types.rs      Endian/ScribeLengthPrefix/ScribeTextEncoding/IntFormat/ScalarType, ModelDef/FieldDef/TypeOptions/UnionDef/EnumDef, Value/Row, ScribeConverter trait, options
  errors.rs     ScribeError, Result, safety caps
  writer.rs     WireWriter (append-only byte accumulation, all primitive codecs)
  reader.rs     WireReader (bounded sequential reads, cursor movement, try-reads)
  stream.rs     MutableStream / ImmutableStream / StreamBuilder (+ factories)
  primitives.rs scalar member codecs (formats, defaults, value coercion)
  text.rs       string encodings (UTF-8/ASCII/Latin-1/UTF-16)
  bitfields.rs  model bit-group packing (wire section 6)
  bitpack.rs    BitPack helpers (pack/unpack/get/set bits, LSB-first)
  bitwise.rs    clear/set/extract/flag helpers (generic over u32/u64)
  chunks.rs     MemoryChunk + generate_chunks / generate_chunks_from
  pointer.rs    InteractivePointer (bounded cursor)
  typed.rs      typed-value codec (strings/bytes/collections/nested dispatch)
  when.rs       `when` condition parsing/evaluation
  model.rs      define_model + schema serialize/deserialize walk
  unions.rs     union value helpers (tag/row projection)
  converters.rs CRC32/LZ4 converters + named registry
  crc32.rs      IEEE CRC-32 and CRC-32C (Castagnoli)
  lz4.rs        LZ4 block codec
  brotli.rs     Brotli converter (pluggable codec)
  framing.rs    message framing and tagged envelopes
  layout.rs     LayoutTarget, layout hash, fingerprint/handshake, dumpLayout
  schema.rs     JSON Schema + TypeScript/Python/Go/Rust/Dart/Kotlin/C#/proto export
  debug.rs      baselines + inspect (annotated dump)
  json.rs       JSON projection (serialize_json/deserialize_json)
  idl.rs        schema IDL parser (parse_idl)
  decimal.rs, float16.rs, guid.rs, times.rs   leaf codecs
tests/golden.rs           golden vectors + full parity suite
testdata/golden/*.bin     frozen .NET wire vectors
```

## Part of the StreamScribe family

This is the Rust port of [StreamScribe](https://github.com/mar3ksoftware/StreamScribe) (.NET),
developed at [mar3ksoftware/StreamScribe.Rust](https://github.com/mar3ksoftware/StreamScribe.Rust).
The `streamscribe` crate is published on [crates.io](https://crates.io/crates/streamscribe)
(API docs: [docs.rs](https://docs.rs/streamscribe)); the `streamscribe-derive` proc-macro
crate is published alongside it on [crates.io](https://crates.io/crates/streamscribe-derive).
Each language port lives in its own repository and publishes independently;
the wire format is shared, defined by the WIRE-SPEC and golden vectors in the .NET repo,
and ports never change it independently.

- **.NET** — [StreamScribe](https://github.com/mar3ksoftware/StreamScribe) on
  [NuGet](https://www.nuget.org/packages/StreamScribe) (tool:
  [StreamScribe.Tool](https://www.nuget.org/packages/StreamScribe.Tool))
- **TypeScript** — [StreamScribe.TypeScript](https://github.com/mar3ksoftware/StreamScribe.TypeScript)
  on [npm](https://www.npmjs.com/package/@mar3ksoftware/streamscribe)
- **Python** — [StreamScribe.Python](https://github.com/mar3ksoftware/StreamScribe.Python)
  on [PyPI](https://pypi.org/project/streamscribe/)
- **Go** — [StreamScribe.Go](https://github.com/mar3ksoftware/StreamScribe.Go) on
  [pkg.go.dev](https://pkg.go.dev/github.com/mar3ksoftware/streamscribe-go/v3)
- **Dart** — [StreamScribe.Dart](https://github.com/mar3ksoftware/StreamScribe.Dart) on
  [pub.dev](https://pub.dev/packages/streamscribe) (generator:
  [streamscribe_generator](https://pub.dev/packages/streamscribe_generator))
- **Rust** — [StreamScribe.Rust](https://github.com/mar3ksoftware/StreamScribe.Rust) on
  [crates.io](https://crates.io/crates/streamscribe) (derive macro:
  [streamscribe-derive](https://crates.io/crates/streamscribe-derive), API docs:
  [docs.rs](https://docs.rs/streamscribe))
- **Java** — [StreamScribe.Java](https://github.com/mar3ksoftware/StreamScribe.Java) on
  [Maven Central](https://central.sonatype.com/artifact/io.github.mar3ksoftware/streamscribe)

All ports additionally ship the same 30-case cross-language conformance corpus
(`testdata/conformance/corpus.json`; see `CONFORMANCE.md` / `CONVENTIONS.md` in each repo) and verify byte-identical
output against it.

## License

GPL-3.0-only — see `LICENSE.txt`. (Same license as the .NET implementation;
if that matters for your project, open an issue to discuss.)
