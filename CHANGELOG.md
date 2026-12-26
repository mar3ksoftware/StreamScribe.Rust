# Changelog

All notable changes to this crate are documented here. Versions are lockstep
with the StreamScribe family (.NET source of truth, TypeScript, Python, Go,
Dart, Java, Rust).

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
