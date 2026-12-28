//! StreamScribe for Rust — schema-driven binary serialization, byte-compatible
//! with the .NET reference implementation (frozen wire format, golden-vector
//! locked, see the .NET repo's `docs/WIRE-SPEC.md`).
//!
//! Define a model once ([`ModelDef`]/[`FieldDef`]), then
//! [`serialize`](model::serialize) rows to bytes and
//! [`deserialize`](model::deserialize) them back — in any other StreamScribe
//! port, in either direction. The crate is dependency-free: the LZ4 block
//! codec, JSON projection ([`json`]) and schema IDL ([`idl`]) are built in;
//! Brotli is supplied through the pluggable [`brotli::BrotliCodec`] trait.
//!
//! # Quick start
//!
//! ```no_run
//! use streamscribe::types::*;
//! use streamscribe::model::{define_model, serialize, deserialize};
//!
//! let player = define_model(ModelDef::new("Player", vec![
//!     FieldDef::new("Id", 0, TypeOptions::scalar(ScalarType::Int32)),
//!     FieldDef::new("Name", 1, TypeOptions::string()),
//!     FieldDef::new("Scores", 2, TypeOptions::array(TypeOptions::scalar(ScalarType::Int32))),
//! ])).unwrap();
//! let bytes = serialize(&player, &row(vec![
//!     ("Id", Value::Int(42)),
//!     ("Name", Value::Str("Nova".into())),
//!     ("Scores", Value::List(vec![Value::Int(7), Value::Int(9)])),
//! ])).unwrap();
//! let back = deserialize(&player, &bytes).unwrap();
//! assert_eq!(row_get(&back, "Id"), Some(&Value::Int(42)));
//! ```

/// Version of this crate (wire-format lockstep with the StreamScribe family).
pub const VERSION: &str = "3.3.1";

pub mod bitfields;
pub mod bitpack;
pub mod bitwise;
pub mod brotli;
pub mod chunks;
pub mod converters;
pub mod crc32;
pub mod debug;
pub mod decimal;
pub mod derived;
pub mod errors;
pub mod float16;
pub mod framing;
pub mod guid;
pub mod idl;
pub mod json;
pub mod layout;
pub mod lz4;
pub mod model;
pub mod pointer;
pub mod primitives;
pub mod reader;
pub mod schema;
#[cfg(feature = "serde")]
pub mod serde_bridge;
pub mod stream;
pub mod text;
pub mod times;
pub mod typed;
pub mod types;
pub mod unions;
pub mod when;
pub mod writer;

// Convenient re-exports of the most-used items.
pub use errors::{Result, ScribeError, DEFAULT_MAX_ARRAY_LENGTH, DEFAULT_MAX_DEPTH};
pub use types::{
    CodecContext, CollectionKind, ScribeConverter, ConverterContext, Endian, EnumDef, FieldDef,
    IntFormat, ScribeLengthPrefix, ModelDef, Row, ScalarType, ScribeDecimal, ScribeOptions, ScribeTextEncoding,
    row, row_get,
    TypeKind, TypeOptions, UnionDef, Value,
};
pub use decimal::ScribeDecimal as DecimalValue;
pub use derived::ScribeModel;
pub use derived::ScribeTransparent;
#[cfg(feature = "derive")]
pub use streamscribe_derive::ScribeModel;
#[cfg(feature = "serde")]
pub use serde_bridge::{ScribeModelRef, ScribeModelValue};
