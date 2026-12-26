//! Conditional members (WIRE-SPEC §8): `Member`, `Member == literal`,
//! `Member != literal` where literals are booleans, enum member names, or
//! integers (decimal or `0x` hex).

use crate::errors::*;
use crate::primitives::value_to_i128;
use crate::types::*;

/// A parsed `when` condition.
#[derive(Debug, Clone, PartialEq)]
pub struct WhenCondition {
    /// Source member name.
    pub source: String,
    /// Operator: truthy / equal / not-equal.
    pub op: WhenOp,
    /// Comparison literal (bool or integer) for eq/ne.
    pub literal: Option<WhenLiteral>,
}

/// The comparison operator of a `when` condition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhenOp {
    /// Bare member: bool true / integral non-zero.
    Truthy,
    /// `==`.
    Eq,
    /// `!=`.
    Ne,
}

/// A `when` literal.
#[derive(Debug, Clone, PartialEq)]
pub enum WhenLiteral {
    /// Boolean literal (bool sources).
    Bool(bool),
    /// Integer literal (exact, i128).
    Int(i128),
}

fn source_is_bool(field: &FieldDef) -> bool {
    matches!(field.ty.kind, TypeKind::Scalar(ScalarType::Bool))
}

fn parse_literal(text: &str, source: &FieldDef) -> Result<WhenLiteral> {
    let t = text.trim();
    if source_is_bool(source) {
        return match t {
            "true" | "True" => Ok(WhenLiteral::Bool(true)),
            "false" | "False" => Ok(WhenLiteral::Bool(false)),
            _ => Err(ScribeError::format(format!(
                "When literal '{text}' is not a boolean (member '{}').",
                source.name
            ))),
        };
    }
    if let TypeKind::Enum(def) = &source.ty.kind {
        if let Some(v) = def.values.get(t) {
            return Ok(WhenLiteral::Int(*v));
        }
    }
    // Hex (optionally negative).
    let (neg, hexpart) = if let Some(r) = t.strip_prefix('-') {
        (true, r)
    } else {
        (false, t)
    };
    if let Some(digits) = hexpart.strip_prefix("0x") {
        if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            let v = i128::from_str_radix(digits, 16)
                .map_err(|_| ScribeError::format(format!("When literal '{text}' is not an integer (member '{}').", source.name)))?;
            return Ok(WhenLiteral::Int(if neg { -v } else { v }));
        }
    }
    if let Ok(v) = t.parse::<i128>() {
        // Guard against strings like "+1" or "01" oddities handled by parse:
        // require an optional '-' then digits only.
        let body = t.strip_prefix('-').unwrap_or(t);
        if !body.is_empty() && body.bytes().all(|b| b.is_ascii_digit()) {
            return Ok(WhenLiteral::Int(v));
        }
    }
    if matches!(source.ty.kind, TypeKind::Enum(_)) {
        let underlying = match &source.ty.kind {
            TypeKind::Enum(d) => d.underlying.as_str(),
            _ => "enum",
        };
        Err(ScribeError::format(format!(
            "When literal '{text}' is not a known {underlying} member name or number (member '{}').",
            source.name
        )))
    } else {
        Err(ScribeError::format(format!(
            "When literal '{text}' is not an integer (member '{}').",
            source.name
        )))
    }
}

/// Parses a field's `when` condition against its model.
pub fn parse_when(field: &FieldDef, model: &ModelDef) -> Result<WhenCondition> {
    let raw = field.when.clone().unwrap_or_default();
    let text = raw.trim();
    // Split on == / != (first occurrence).
    let (source_part, op_part) = if let Some(idx) = text.find("==") {
        (&text[..idx], Some((WhenOp::Eq, &text[idx + 2..])))
    } else if let Some(idx) = text.find("!=") {
        (&text[..idx], Some((WhenOp::Ne, &text[idx + 2..])))
    } else {
        (text, None)
    };
    let source_name = source_part.trim();
    if source_name.is_empty()
        || !source_name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
        || source_name.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false)
    {
        return Err(ScribeError::format(format!(
            "Invalid When condition '{raw}' on member '{}'.",
            field.name
        )));
    }
    let source = model
        .field(source_name)
        .ok_or_else(|| {
            ScribeError::format(format!(
                "When on member '{}' refers to unknown member '{source_name}'.",
                field.name
            ))
        })?
        .clone();
    Ok(match op_part {
        None => WhenCondition {
            source: source_name.to_string(),
            op: WhenOp::Truthy,
            literal: None,
        },
        Some((op, lit_text)) => WhenCondition {
            source: source_name.to_string(),
            op,
            literal: Some(parse_literal(lit_text.trim(), &source)?),
        },
    })
}

/// Evaluates a condition against a partially built row.
pub fn evaluate_when(condition: &WhenCondition, row: &Row) -> bool {
    let v = row_get(row, &condition.source);
    match condition.op {
        WhenOp::Truthy => match v {
            Some(Value::Bool(b)) => *b,
            Some(other) => value_to_i128(other).map(|n| n != 0).unwrap_or(false),
            None => false,
        },
        WhenOp::Eq | WhenOp::Ne => {
            let eq = match (&condition.literal, v) {
                (Some(WhenLiteral::Bool(b)), Some(Value::Bool(x))) => b == x,
                (Some(WhenLiteral::Int(n)), Some(other)) => value_to_i128(other) == Some(*n),
                (Some(WhenLiteral::Bool(b)), Some(other)) => Some(*b) == value_to_i128(other).map(|n| n != 0),
                _ => false,
            };
            if condition.op == WhenOp::Eq { eq } else { !eq }
        }
    }
}

/// Canonical `when` text for layout hashing (mirrors the .NET plan text:
/// bool sources keep the bare/equality form, integral bare becomes `!= 0`).
pub fn canonical_when(field: &FieldDef, model: &ModelDef) -> Result<String> {
    let condition = parse_when(field, model)?;
    let source = model.field(&condition.source);
    let is_bool = source.map(source_is_bool).unwrap_or(false);
    if is_bool {
        return Ok(match condition.op {
            WhenOp::Truthy => condition.source.clone(),
            WhenOp::Eq => format!(
                "{} == {}",
                condition.source,
                matches!(condition.literal, Some(WhenLiteral::Bool(true)))
            ),
            WhenOp::Ne => format!(
                "{} != {}",
                condition.source,
                matches!(condition.literal, Some(WhenLiteral::Bool(true)))
            ),
        });
    }
    Ok(match condition.op {
        WhenOp::Truthy => format!("{} != 0", condition.source),
        WhenOp::Eq => format!("{} == {}", condition.source, literal_text(&condition.literal)),
        WhenOp::Ne => format!("{} != {}", condition.source, literal_text(&condition.literal)),
    })
}

fn literal_text(lit: &Option<WhenLiteral>) -> String {
    match lit {
        Some(WhenLiteral::Int(n)) => n.to_string(),
        Some(WhenLiteral::Bool(b)) => b.to_string(),
        None => String::new(),
    }
}
