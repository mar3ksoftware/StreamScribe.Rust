# StreamScribe for Rust

Schema-driven binary serialization, byte-compatible with the .NET reference
implementation. Define a model once (`ModelDef`/`FieldDef`), then serialize rows
to bytes and deserialize them back — in any other StreamScribe port, in either
direction. The wire format is frozen and locked by golden vectors shared across
the whole family (see the .NET repo's `docs/WIRE-SPEC.md`).

The crate is **dependency-free**: the wire codec, CRC-32/CRC-32C, float16,
.NET `decimal`, LZ4 block codec, JSON projection and schema IDL are all
implemented here. Brotli is supplied through the pluggable
[`brotli::BrotliCodec`] trait.

## Install

```toml
[dependencies]
streamscribe = { git = "https://github.com/mar3ksoftware/StreamScribe.Rust", tag = "v3.3.0" }
```

(crates.io publication is pending; MSRV is Rust 1.70.)

## Quick start

```rust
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

## Values

A model instance is a `Row` — `(name, value)` pairs in any order (members are
written in field order). Readers produce these canonical forms:

| Wire type | `Value` |
|---|---|
| signed integrals, `char` | `Int(i64)` |
| unsigned integrals (incl. `uint64`) | `UInt(u64)` |
| `float32` / `float64` | `Float(f64)` (float32 widened exactly) |
| `float16` | `Float16(u16)` raw bits |
| `string` / `bytes` | `Str` / `Bytes` |
| `guid` / `decimal` | `Guid(ScribeGuid)` / `Decimal(ScribeDecimal)` |
| `datetime` / `timespan` | `DateTimeTicks` / `TimeSpanTicks` (100ns units) |
| `datetimeoffset` | `DateTimeOffset(ScribeDateTimeOffset)` |
| nested model / collection / union | `Model(Row)` / `List` / `Union { tag, value }` |

Writers are lenient the other way (`Int`/`UInt` interchange where the value
fits), matching the other ports. Length prefixes, endianness, integer formats
(varint, 24/48-bit, seven-bit), text encodings (UTF-8/ASCII/Latin-1/UTF-16),
bit-field packing, `CountFrom`, `When` conditions, trailing `Optional`
members, `PadAfter`, fixed-length members, custom/named converters, unions,
message framing (configurable prefix/endian, optional per-frame LZ4), and
tagged envelopes with unknown-field preservation are all supported.

## Beyond the core codec

- **JSON projection** (`json` module): lossless-enough text form of any
  model/union — base64 blobs, GUID/decimal/time spellings, case-named union
  tags; rejects non-finite floats, out-of-safe-range integers and converter
  members, like the other ports.
- **Schema IDL** (`idl` module): parse the shared textual schema grammar into
  definitions that serialize and export.
- **Schema export** (`schema` module): JSON Schema, TypeScript, Python, Go,
  Rust, Dart, Kotlin, C# (`[ScribeField]` attributes) and protobuf, plus
  annotated model definitions for TS/Python/Go — byte-identical to the .NET
  `ScribeSchema` outputs.
- **Layout hashing** (`layout`): the FNV-1a fingerprint every port agrees on;
  `ensure_compatible` refuses mismatched peers at handshake time.
- **Baselines & inspection** (`debug`): dump/verify wire baselines
  (`ScribeDebug.DumpBaseline` format) and produce annotated hex dumps of
  payloads (`inspect` text or structured `inspect_entries`) for forensics.
- **Streams** (`stream`): mutable overwrite-at-cursor and immutable read
  streams mirroring the .NET stream layer, plus a consume-once builder.

## Platform notes (documented divergences)

- **No async framing**: the Rust API is buffer-oriented (`write_frame` /
  `read_frame` / `scan_frames`) rather than chunk-stream based. The bytes on
  the wire are identical.
- **No CLI**: `schema idl` and friends ship with the .NET tool; this crate is
  the library surface only.
- **Brotli** needs a codec: pass one via `brotli::make_brotli_converter`.
  Without one, writes fail with a clear "codec unavailable" error.
- Fixed-length strings cut at the first NUL — or use the whole payload when
  there is none (the .NET-correct behavior; the TypeScript/Go ports have a
  historical quirk returning `""` there).
- JSON `float16` reads back as canonical `Float16` bits rather than a widened
  float (the other ports return a number).

## Development

```sh
cargo test            # golden vectors + full transliterated test suite
cargo clippy -- -D warnings
```

The golden vectors in `testdata/golden/` are byte-exact copies of the .NET
fixtures; a green suite proves wire compatibility in both directions.

## License

GPL-3.0-only. See `LICENSE.txt`.
