//! Union value helpers (the Rust analogues of the other ports'
//! `unionTagOf`/`unionRowOf`): build and inspect [`Value::Union`] payloads.

use crate::errors::*;
use crate::types::*;

/// Extracts the case tag from a union value.
pub fn union_tag_of(value: &Value) -> Result<u32> {
    match value {
        Value::Union { tag, .. } => Ok(*tag),
        _ => Err(ScribeError::format("Expected a union value.")),
    }
}

/// Extracts the case row from a union value.
pub fn union_row_of(value: &Value) -> Result<Row> {
    match value {
        Value::Union { value: row, .. } => Ok((**row).clone()),
        _ => Err(ScribeError::format("Expected a union value.")),
    }
}

/// Builds a union value from a tag and a case row.
pub fn union_value(tag: u32, row: Row) -> Value {
    Value::Union { tag, value: Box::new(row) }
}
