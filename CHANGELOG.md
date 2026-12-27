# Changelog

All notable changes to this crate are documented here. Versions are lockstep
with the StreamScribe family (.NET source of truth, TypeScript, Python, Go,
Dart, Java, Rust).

## 3.3.1

- **Breaking (naming alignment, see `CONVENTIONS.md`):** public types renamed to the canonical cross-language names: `BrotliConverter` → `ScribeBrotliConverter`, `Converter` → `ScribeConverter`, `Crc32Converter` → `ScribeCrc32Converter`, `FrameCompression` → `ScribeFrameCompression`, `FrameInfo` → `ScribeFrameInfo`, `FrameLengthPrefix` → `ScribeFrameLengthPrefix`, `FramingOptions` → `ScribeFramingOptions`, `IdlDocument` → `ScribeIdlDocument`, `InspectEntry` → `ScribeInspectEntry`, `LengthPrefix` → `ScribeLengthPrefix`, `Lz4Converter` → `ScribeLz4Converter`, `TaggedField` → `ScribeTaggedField`, `TaggedFieldInfo` → `ScribeTaggedFieldInfo`, `TextEncoding` → `ScribeTextEncoding`. `write_frame`/`read_frame` also became `write_message_frame`/`read_message_frame`, and the `ScribeError::Truncated` variant became `TruncatedInput`. The 3.3.0 names no longer exist; update references.

Pre-tag polish (same 3.3.1, nothing published yet):

- Serde bridge (new `serde` feature): `ScribeModelRef` / `ScribeModelValue`
  wrapper impls of `serde::Serialize` / `serde::Deserialize` for every
  `ScribeModel` type (a blanket impl would violate the orphan rule E0210),
  plus the runtime `Value` tree (`src/serde_bridge.rs`) — models now
  compose with serde formats (JSON/TOML/...) while `to_bytes()` keeps
  the binary wire format. Mapping: model = map of member -> `Value`;
  ticks raw i64; guid/decimal as strings; float16 widened; unions as
  `{tag, value}`; custom-converter values error.
- Borrowed strings: `Cow<'_, str>` / `Cow<'_, [u8]>` fields infer as
  string/bytes (owned on read); `&str` fields are rejected pointing at
  `Cow`. Generated row conversions also accept plain forms (bytes from
  integer lists, guid/decimal from strings, ticks from ints, float16
  from floats) so serde-decoded rows feed `from_row` directly.
- Transparent newtypes: `#[scribe(transparent)]` derives
  `ScribeTransparent` for single-field tuple structs; fields opt in
  with `#[scribe(transparent)]` and encode as the inner value.
- Derived unions: payload enums derive `scribe_union_def()` /
  `to_scribe_union_value()` / `from_scribe_union_value()` with
  `#[scribe(tag = N)]` per variant; fields use `type = "union"`.

Language-level derive API (new): `#[derive(ScribeModel)]` (the
`streamscribe-derive` proc-macro crate, enabled with the `derive`
feature) generates a `ScribeModel` trait impl from plain structs —
`#[scribe(order = N, …)]` field attributes (`type`, `endian`,
`format`, `prefix`, `encoding`, `fixed_length`, `bit_offset`/
`bit_width`, `when`, `count_from`, `optional`, `pad_after`,
`converter`, `skip`) and `#[scribe(name = …, default_endian = …,
default_length_prefix = …)]` on the container. `to_bytes()` /
`from_bytes()` come from trait defaults over the same row codec;
fieldless enums derive `scribe_enum_def()` / `to_scribe_value()` /
`from_scribe_value()` helpers. Bytes are identical to the equivalent
hand-built `define_model` schema (asserted in
`tests/derive_model.rs`). The runtime crate stays dependency-free;
syn/quote are compile-time-only deps of the derive crate. No
wire-format changes.

## 3.3.0

First Rust release — a complete, dependency-free port of the 3.3.0 feature set:

- Full wire codec: scalars in all integer formats (fixed, varint, 24/48-bit,
  seven-bit), strings/blobs with configurable framing and text encodings,
  GUID (`.NET` byte order), `decimal`, `datetime`/`timespan` ticks,
  `datetimeoffset`, float16.
- Models: bit-field packing, `CountFrom`, `When` conditions (incl. enum
  literals), trailing `Optional` members, `PadAfter`, fixed-length members,
  nested models, unions, custom and named inline converters (CRC-32, LZ4
  block, pluggable Brotli), safety caps (`MaxArrayLength`/depth).
- Message framing with configurable length prefix/byte order and optional
  per-frame LZ4 compression; frame scanning; tagged envelopes with
  unknown-field preservation.
- JSON projection for models and unions.
- Schema IDL parser and full schema export set (JSON Schema, TypeScript,
  Python, Go, Rust, Dart, Kotlin, C#, protobuf, annotated models).
- Layout fingerprints (FNV-1a, golden-locked), handshake compatibility,
  wire baselines, and annotated payload inspection.
- Stream layer (mutable/immutable/builder), bit packing/bitwise helpers,
  interactive pointer, memory chunks.
- Golden-vector suite: all frozen `.bin` fixtures decode and re-encode
  byte-identically.
