//! Language-level model API: the [`ScribeModel`] trait implemented by
//! `#[derive(ScribeModel)]` (see the `streamscribe-derive` crate,
//! enabled with the `derive` feature) plus the inherent helpers the
//! derive generates for fieldless enums.
//!
//! The trait funnels through the same schema-row codec
//! ([`crate::model::serialize`] / [`crate::model::deserialize`]) as
//! hand-built [`ModelDef`]s, so derived models produce byte-identical
//! output to the equivalent `define_model` schema.
//!
//! ```rust,ignore
//! use streamscribe::ScribeModel;
//!
//! #[derive(ScribeModel)]
//! #[scribe(name = "Player")]
//! pub struct Player {
//!     #[scribe(order = 0)]
//!     pub id: i32,
//!     #[scribe(order = 1)]
//!     pub name: String,
//! }
//! ```

use crate::errors::Result;
use crate::model::{deserialize, deserialize_with_options, serialize, serialize_with_options};
use crate::types::{ModelDef, Row, ScribeOptions, TypeOptions, Value};
use std::sync::Arc;

/// Implemented by `#[derive(ScribeModel)]` for structs (and usable
/// manually for hand-written conversions).
///
/// `model_def` returns the validated schema (built once and cached by
/// the derive); `to_row`/`from_row` convert between the typed value
/// and the wire row; `to_bytes`/`from_bytes` are default foldings over
/// the row codec.
pub trait ScribeModel: Sized {
    /// The validated model definition for this type.
    fn model_def() -> Arc<ModelDef>;
    /// Converts this value to its wire row.
    fn to_row(&self) -> Row;
    /// Builds a value from its wire row.
    fn from_row(row: &Row) -> Result<Self>;
    /// Serializes to wire bytes with default caps.
    fn to_bytes(&self) -> Result<Vec<u8>> {
        serialize(&Self::model_def(), &self.to_row())
    }
    /// Serializes to wire bytes with explicit caps.
    fn to_bytes_with_options(&self, options: ScribeOptions) -> Result<Vec<u8>> {
        serialize_with_options(&Self::model_def(), &self.to_row(), options)
    }
    /// Deserializes wire bytes written by [`ScribeModel::to_bytes`].
    fn from_bytes(bytes: &[u8]) -> Result<Self> {
        Self::from_row(&deserialize(&Self::model_def(), bytes)?)
    }
    /// Deserializes with explicit caps.
    fn from_bytes_with_options(bytes: &[u8], options: ScribeOptions) -> Result<Self> {
        Self::from_row(&deserialize_with_options(&Self::model_def(), bytes, options)?)
    }
}

/// Implemented by `#[derive(ScribeModel)] #[scribe(transparent)]` for
/// single-field tuple newtypes (`struct UserId(u32)`). A transparent
/// newtype encodes exactly as its inner field: use it as a model field
/// type with `#[scribe(transparent)]` on the field, and the parent
/// model stores the inner value directly (no wrapper member).
pub trait ScribeTransparent: Sized {
    /// The wire type options of the inner value.
    fn scribe_type_options() -> TypeOptions;
    /// The row value of the wrapped inner value.
    fn scribe_to_value(&self) -> Value;
    /// Builds the newtype from its inner row value.
    fn scribe_from_value(value: &Value) -> Result<Self>;
}
