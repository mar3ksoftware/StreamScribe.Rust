//! JSON projection of models (mirrors .NET `ScribeJson` and the other
//! ports): member names become property names in declaration order;
//! when-gated members are omitted when false; optional members are omitted
//! at their type default and default when absent; unknown properties are
//! ignored. Unions are `{"tag": "<CaseName>", "value": {...}}`; bytes are
//! base64; enums are numbers; guid/datetime/timespan/datetimeoffset/char
//! are strings. Non-finite floats and converter members throw.
//!
//! 64-bit integers/decimals cross as JSON numbers, so values beyond the
//! safe-integer range (±2^53) throw on write rather than losing precision.
//! The crate is dependency-free, so the JSON parser/serializer below is
//! hand-written (numbers keep their raw token on parse).

use crate::errors::*;
use crate::layout::LayoutTarget;
use crate::model::sort_fields;
use crate::primitives::{value_to_f64, value_to_i128};
use crate::times;
use crate::types::*;

/// A parsed JSON value. Numbers retain their raw token text.
#[derive(Debug, Clone, PartialEq)]
pub enum JsonValue {
    /// `null`.
    Null,
    /// `true`/`false`.
    Bool(bool),
    /// A JSON number (raw token).
    Number(String),
    /// A JSON string (decoded).
    Str(String),
    /// A JSON array.
    Array(Vec<JsonValue>),
    /// A JSON object (order preserved).
    Object(Vec<(String, JsonValue)>),
}

impl JsonValue {
    /// Parses JSON text.
    pub fn parse(text: &str) -> Result<JsonValue> {
        let mut p = JsonParser { chars: text.chars().collect(), pos: 0 };
        p.skip_ws();
        let v = p.parse_value()?;
        p.skip_ws();
        if p.pos != p.chars.len() {
            return Err(invalid_json("trailing characters after value"));
        }
        Ok(v)
    }

    /// Serializes compactly (no spaces), like `JSON.stringify(v)`.
    pub fn to_compact(&self) -> String {
        let mut out = String::new();
        self.write_to(&mut out, false, 0);
        out
    }

    /// Serializes with two-space indentation, like `JSON.stringify(v, null, 2)`.
    pub fn to_indented(&self) -> String {
        let mut out = String::new();
        self.write_to(&mut out, true, 0);
        out
    }

    fn write_to(&self, out: &mut String, indented: bool, depth: usize) {
        match self {
            JsonValue::Null => out.push_str("null"),
            JsonValue::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            JsonValue::Number(raw) => out.push_str(raw),
            JsonValue::Str(s) => out.push_str(&quote_json_string(s)),
            JsonValue::Array(items) => {
                if items.is_empty() {
                    out.push_str("[]");
                    return;
                }
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    if indented {
                        out.push('\n');
                        out.push_str(&"  ".repeat(depth + 1));
                    }
                    item.write_to(out, indented, depth + 1);
                }
                if indented {
                    out.push('\n');
                    out.push_str(&"  ".repeat(depth));
                }
                out.push(']');
            }
            JsonValue::Object(entries) => {
                if entries.is_empty() {
                    out.push_str("{}");
                    return;
                }
                out.push('{');
                for (i, (k, v)) in entries.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    if indented {
                        out.push('\n');
                        out.push_str(&"  ".repeat(depth + 1));
                    }
                    out.push_str(&quote_json_string(k));
                    out.push(':');
                    if indented {
                        out.push(' ');
                    }
                    v.write_to(out, indented, depth + 1);
                }
                if indented {
                    out.push('\n');
                    out.push_str(&"  ".repeat(depth));
                }
                out.push('}');
            }
        }
    }

    /// Looks up a key in an object value.
    pub fn get(&self, key: &str) -> Option<&JsonValue> {
        match self {
            JsonValue::Object(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
}

fn invalid_json(detail: &str) -> ScribeError {
    ScribeError::format(format!("Invalid JSON: {detail}"))
}

struct JsonParser {
    chars: Vec<char>,
    pos: usize,
}

impl JsonParser {
    fn skip_ws(&mut self) {
        while self.pos < self.chars.len() && matches!(self.chars[self.pos], ' ' | '\t' | '\n' | '\r') {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn parse_value(&mut self) -> Result<JsonValue> {
        match self.peek() {
            Some('{') => self.parse_object(),
            Some('[') => self.parse_array(),
            Some('"') => Ok(JsonValue::Str(self.parse_string()?)),
            Some('t') => {
                self.expect_word("true")?;
                Ok(JsonValue::Bool(true))
            }
            Some('f') => {
                self.expect_word("false")?;
                Ok(JsonValue::Bool(false))
            }
            Some('n') => {
                self.expect_word("null")?;
                Ok(JsonValue::Null)
            }
            Some(c) if c == '-' || c.is_ascii_digit() => self.parse_number(),
            _ => Err(invalid_json("unexpected character")),
        }
    }

    fn expect_word(&mut self, word: &str) -> Result<()> {
        for expected in word.chars() {
            if self.peek() != Some(expected) {
                return Err(invalid_json("invalid literal"));
            }
            self.pos += 1;
        }
        Ok(())
    }

    fn parse_object(&mut self) -> Result<JsonValue> {
        self.pos += 1; // {
        let mut entries: Vec<(String, JsonValue)> = Vec::new();
        self.skip_ws();
        if self.peek() == Some('}') {
            self.pos += 1;
            return Ok(JsonValue::Object(entries));
        }
        loop {
            self.skip_ws();
            if self.peek() != Some('"') {
                return Err(invalid_json("object key must be a string"));
            }
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(':') {
                return Err(invalid_json("expected ':' after object key"));
            }
            self.pos += 1;
            self.skip_ws();
            let value = self.parse_value()?;
            entries.push((key, value));
            self.skip_ws();
            match self.peek() {
                Some(',') => {
                    self.pos += 1;
                }
                Some('}') => {
                    self.pos += 1;
                    return Ok(JsonValue::Object(entries));
                }
                _ => return Err(invalid_json("expected ',' or '}' in object")),
            }
        }
    }

    fn parse_array(&mut self) -> Result<JsonValue> {
        self.pos += 1; // [
        let mut items: Vec<JsonValue> = Vec::new();
        self.skip_ws();
        if self.peek() == Some(']') {
            self.pos += 1;
            return Ok(JsonValue::Array(items));
        }
        loop {
            self.skip_ws();
            items.push(self.parse_value()?);
            self.skip_ws();
            match self.peek() {
                Some(',') => {
                    self.pos += 1;
                }
                Some(']') => {
                    self.pos += 1;
                    return Ok(JsonValue::Array(items));
                }
                _ => return Err(invalid_json("expected ',' or ']' in array")),
            }
        }
    }

    fn parse_string(&mut self) -> Result<String> {
        // assumes current char is '"'
        self.pos += 1;
        let mut out = String::new();
        loop {
            let c = match self.peek() {
                Some(c) => c,
                None => return Err(invalid_json("unterminated string")),
            };
            self.pos += 1;
            match c {
                '"' => return Ok(out),
                '\\' => {
                    let esc = self.peek().ok_or_else(|| invalid_json("unterminated escape"))?;
                    self.pos += 1;
                    match esc {
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        '/' => out.push('/'),
                        'b' => out.push('\u{0008}'),
                        'f' => out.push('\u{000C}'),
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        'u' => {
                            let hi = self.parse_hex4()?;
                            if (0xD800..0xDC00).contains(&hi) {
                                // high surrogate: expect \uXXXX low
                                if self.peek() == Some('\\') {
                                    self.pos += 1;
                                    if self.peek() == Some('u') {
                                        self.pos += 1;
                                        let lo = self.parse_hex4()?;
                                        if (0xDC00..0xE000).contains(&lo) {
                                            let cp = 0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00);
                                            out.push(char::from_u32(cp).unwrap_or('\u{FFFD}'));
                                        } else {
                                            out.push('\u{FFFD}');
                                            out.push(char::from_u32(lo).unwrap_or('\u{FFFD}'));
                                        }
                                    } else {
                                        return Err(invalid_json("invalid surrogate escape"));
                                    }
                                } else {
                                    out.push('\u{FFFD}');
                                }
                            } else {
                                out.push(char::from_u32(hi).unwrap_or('\u{FFFD}'));
                            }
                        }
                        _ => return Err(invalid_json("invalid escape")),
                    }
                }
                c if (c as u32) < 0x20 => return Err(invalid_json("control character in string")),
                c => out.push(c),
            }
        }
    }

    fn parse_hex4(&mut self) -> Result<u32> {
        let mut v: u32 = 0;
        for _ in 0..4 {
            let c = self.peek().ok_or_else(|| invalid_json("unterminated \\u escape"))?;
            self.pos += 1;
            let digit = c.to_digit(16).ok_or_else(|| invalid_json("invalid hex digit"))?;
            v = v * 16 + digit;
        }
        Ok(v)
    }

    fn parse_number(&mut self) -> Result<JsonValue> {
        let start = self.pos;
        if self.peek() == Some('-') {
            self.pos += 1;
        }
        // integer part
        match self.peek() {
            Some('0') => {
                self.pos += 1;
            }
            Some(c) if c.is_ascii_digit() => {
                while self.peek().map(|c| c.is_ascii_digit()).unwrap_or(false) {
                    self.pos += 1;
                }
            }
            _ => return Err(invalid_json("invalid number")),
        }
        // fraction
        if self.peek() == Some('.') {
            self.pos += 1;
            if !self.peek().map(|c| c.is_ascii_digit()).unwrap_or(false) {
                return Err(invalid_json("invalid number fraction"));
            }
            while self.peek().map(|c| c.is_ascii_digit()).unwrap_or(false) {
                self.pos += 1;
            }
        }
        // exponent
        if matches!(self.peek(), Some('e') | Some('E')) {
            self.pos += 1;
            if matches!(self.peek(), Some('+') | Some('-')) {
                self.pos += 1;
            }
            if !self.peek().map(|c| c.is_ascii_digit()).unwrap_or(false) {
                return Err(invalid_json("invalid number exponent"));
            }
            while self.peek().map(|c| c.is_ascii_digit()).unwrap_or(false) {
                self.pos += 1;
            }
        }
        let raw: String = self.chars[start..self.pos].iter().collect();
        Ok(JsonValue::Number(raw))
    }
}

/// Quotes a string as a JSON string literal (JS-compatible escaping of
/// control characters, quote and backslash; non-ASCII passes through).
pub fn quote_json_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{0008}' => out.push_str("\\b"),
            '\u{000C}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

const BASE64_ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Encodes bytes as base64 (with padding).
pub fn bytes_to_base64(bytes: &[u8]) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < bytes.len() {
        let a = bytes[i];
        let b = if i + 1 < bytes.len() { bytes[i + 1] } else { 0 };
        let c = if i + 2 < bytes.len() { bytes[i + 2] } else { 0 };
        out.push(BASE64_ALPHABET[(a >> 2) as usize] as char);
        out.push(BASE64_ALPHABET[(((a & 3) << 4) | (b >> 4)) as usize] as char);
        if i + 1 < bytes.len() {
            out.push(BASE64_ALPHABET[(((b & 15) << 2) | (c >> 6)) as usize] as char);
        } else {
            out.push('=');
        }
        if i + 2 < bytes.len() {
            out.push(BASE64_ALPHABET[(c & 63) as usize] as char);
        } else {
            out.push('=');
        }
        i += 3;
    }
    out
}

/// Decodes a base64 string (whitespace/non-alphabet characters are skipped,
/// like the other ports).
pub fn base64_to_bytes(text: &str, label: &str) -> Result<Vec<u8>> {
    let clean: String = text.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '+' || *c == '/' || *c == '=').collect();
    let bad = || ScribeError::format(format!("Member '{label}' must be a base64 string."));
    if clean.len() % 4 != 0 {
        return Err(bad());
    }
    let padding = clean.bytes().rev().take_while(|b| *b == b'=').count();
    if padding > 2 || clean[..clean.len() - padding].contains('=') {
        return Err(bad());
    }
    let value_of = |c: u8| -> Option<u32> {
        match c {
            b'A'..=b'Z' => Some((c - b'A') as u32),
            b'a'..=b'z' => Some((c - b'a' + 26) as u32),
            b'0'..=b'9' => Some((c - b'0' + 52) as u32),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let bytes = clean.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(clean.len() / 4 * 3);
    let mut i = 0;
    while i < bytes.len() {
        let a = value_of(bytes[i]).ok_or_else(bad)?;
        let b = value_of(bytes[i + 1]).ok_or_else(bad)?;
        let c = if bytes[i + 2] == b'=' { None } else { Some(value_of(bytes[i + 2]).ok_or_else(bad)?) };
        let d = if bytes[i + 3] == b'=' { None } else { Some(value_of(bytes[i + 3]).ok_or_else(bad)?) };
        out.push(((a << 2) | (b >> 4)) as u8);
        if let Some(c) = c {
            out.push((((b & 15) << 4) | (c >> 2)) as u8);
            if let Some(d) = d {
                out.push((((c & 3) << 6) | d) as u8);
            }
        }
        i += 4;
    }
    Ok(out)
}

const MAX_SAFE_INTEGER: i128 = 9_007_199_254_740_991;

fn throw_if_converter(t: &TypeOptions, label: &str) -> Result<()> {
    if t.converter.is_some() || t.converter_name.is_some() || matches!(t.kind, TypeKind::Custom) {
        return Err(ScribeError::format(format!(
            "Member '{label}' uses a converter, which JSON serialization does not support."
        )));
    }
    Ok(())
}

fn null_member(label: &str) -> ScribeError {
    ScribeError::format(format!("Member '{label}' is null."))
}

fn is_default_value(value: &Value, t: &TypeOptions) -> bool {
    match (&t.kind, value) {
        (TypeKind::Bytes, Value::Bytes(b)) => b.is_empty(),
        (TypeKind::Array(_), Value::List(items)) => items.is_empty(),
        _ => *value == default_value_for(t),
    }
}

fn underlying_of(t: &TypeOptions) -> ScalarType {
    match &t.kind {
        TypeKind::Scalar(s) => *s,
        TypeKind::Enum(def) => def.underlying,
        _ => ScalarType::Int32,
    }
}

fn format_json_number(f: f64) -> String {
    if f == f.trunc() && f.abs() < 1e21 {
        format!("{}", f as i64)
    } else {
        let s = format!("{f}");
        s
    }
}

fn write_scalar_json(t: &TypeOptions, value: &Value, label: &str) -> Result<JsonValue> {
    let scalar = underlying_of(t);
    if matches!(value, Value::Null) {
        return Err(null_member(label));
    }
    Ok(match scalar {
        ScalarType::Bool => match value {
            Value::Bool(b) => JsonValue::Bool(*b),
            _ => return Err(ScribeError::format(format!("Member '{label}' must be a boolean."))),
        },
        ScalarType::Byte
        | ScalarType::SByte
        | ScalarType::Int16
        | ScalarType::UInt16
        | ScalarType::Int32
        | ScalarType::UInt32 => {
            let v = value_to_i128(value)
                .ok_or_else(|| ScribeError::format(format!("Member '{label}' must be a finite number.")))?;
            if !(-MAX_SAFE_INTEGER..=MAX_SAFE_INTEGER).contains(&v) {
                return Err(ScribeError::format(format!(
                    "Member '{label}' exceeds the safe integer range for JSON."
                )));
            }
            JsonValue::Number(v.to_string())
        }
        ScalarType::Int64 | ScalarType::UInt64 => {
            let v = value_to_i128(value)
                .ok_or_else(|| ScribeError::format(format!("Member '{label}' must be an integer.")))?;
            if !(-MAX_SAFE_INTEGER..=MAX_SAFE_INTEGER).contains(&v) {
                return Err(ScribeError::format(format!(
                    "Member '{label}' exceeds the safe integer range for JSON."
                )));
            }
            JsonValue::Number(v.to_string())
        }
        ScalarType::Float16 | ScalarType::Float32 | ScalarType::Float64 => {
            let f = value_to_f64(value)
                .ok_or_else(|| ScribeError::format(format!("Member '{label}' must be a finite number.")))?;
            if !f.is_finite() {
                return Err(ScribeError::format(format!(
                    "Member '{label}' has a non-finite floating-point value, which JSON cannot represent."
                )));
            }
            JsonValue::Number(format_json_number(f))
        }
        ScalarType::Char => {
            let ch: char = match value {
                Value::Str(s) => {
                    let mut it = s.chars();
                    match (it.next(), it.next()) {
                        (Some(c), None) => c,
                        _ => {
                            return Err(ScribeError::format(format!(
                                "Member '{label}' must be a single-character string."
                            )))
                        }
                    }
                }
                other => {
                    let code = value_to_i128(other)
                        .ok_or_else(|| ScribeError::format(format!("Member '{label}' must be a single-character string.")))?;
                    char::from_u32((code & 0xFFFF) as u32).unwrap_or('\u{FFFD}')
                }
            };
            JsonValue::Str(ch.to_string())
        }
        ScalarType::Guid => match value {
            Value::Guid(g) => JsonValue::Str(g.to_string()),
            Value::Str(s) => JsonValue::Str(crate::guid::ScribeGuid::parse(s)?.to_string()),
            _ => return Err(ScribeError::format(format!("Member '{label}' must be a GUID string."))),
        },
        ScalarType::DateTime => {
            let ticks = match value {
                Value::DateTimeTicks(t) => *t,
                other => value_to_i128(other)
                    .and_then(|v| i64::try_from(v).ok())
                    .ok_or_else(|| ScribeError::format(format!("Member '{label}' must be a Date.")))?,
            };
            JsonValue::Str(times::format_datetime_iso_utc(ticks))
        }
        ScalarType::TimeSpan => {
            let ticks = match value {
                Value::TimeSpanTicks(t) => *t,
                other => value_to_i128(other)
                    .and_then(|v| i64::try_from(v).ok())
                    .ok_or_else(|| ScribeError::format(format!("Member '{label}' must be a TimeSpan string.")))?,
            };
            JsonValue::Str(times::format_timespan_ticks(ticks))
        }
        ScalarType::DateTimeOffset => match value {
            Value::DateTimeOffset(dto) => JsonValue::Str(times::format_datetime_offset_json(dto)),
            _ => {
                return Err(ScribeError::format(format!(
                    "Member '{label}' must be a DateTimeOffset value."
                )))
            }
        },
        ScalarType::Decimal => {
            let f = match value {
                Value::Decimal(d) => d.to_f64(),
                other => value_to_f64(other)
                    .ok_or_else(|| ScribeError::format(format!("Member '{label}' must be a finite decimal.")))?,
            };
            if !f.is_finite() {
                return Err(ScribeError::format(format!("Member '{label}' must be a finite decimal.")));
            }
            JsonValue::Number(format_json_number(f))
        }
    })
}

fn json_number_as_i128(json: &JsonValue, label: &str) -> Result<i128> {
    match json {
        JsonValue::Number(raw) => {
            if let Ok(v) = raw.parse::<i128>() {
                Ok(v)
            } else if let Ok(f) = raw.parse::<f64>() {
                if f.fract() == 0.0 && f.is_finite() {
                    Ok(f as i128)
                } else {
                    Err(ScribeError::format(format!("Member '{label}' must be an integer.")))
                }
            } else {
                Err(ScribeError::format(format!("Member '{label}' must be an integer.")))
            }
        }
        _ => Err(ScribeError::format(format!("Member '{label}' must be an integer."))),
    }
}

fn json_number_as_f64(json: &JsonValue, label: &str) -> Result<f64> {
    match json {
        JsonValue::Number(raw) => raw
            .parse::<f64>()
            .map_err(|_| ScribeError::format(format!("Member '{label}' must be a JSON number."))),
        _ => Err(ScribeError::format(format!("Member '{label}' must be a JSON number."))),
    }
}

fn read_scalar_json(t: &TypeOptions, json: &JsonValue, label: &str) -> Result<Value> {
    let scalar = underlying_of(t);
    Ok(match scalar {
        ScalarType::Bool => match json {
            JsonValue::Bool(b) => Value::Bool(*b),
            _ => return Err(ScribeError::format(format!("Member '{label}' must be a JSON boolean."))),
        },
        ScalarType::Byte
        | ScalarType::SByte
        | ScalarType::Int16
        | ScalarType::UInt16
        | ScalarType::Int32
        | ScalarType::UInt32 => {
            let v = json_number_as_i128(json, label)?;
            match scalar {
                ScalarType::Byte | ScalarType::UInt16 | ScalarType::UInt32 => Value::UInt(v as u64),
                _ => Value::Int(v as i64),
            }
        }
        ScalarType::Int64 | ScalarType::UInt64 => {
            let v = json_number_as_i128(json, label)?;
            if scalar == ScalarType::UInt64 {
                Value::UInt(v as u64)
            } else {
                Value::Int(v as i64)
            }
        }
        ScalarType::Float16 => {
            let f = json_number_as_f64(json, label)?;
            Value::Float16(crate::float16::f64_to_f16_bits(f))
        }
        ScalarType::Float32 | ScalarType::Float64 => Value::Float(json_number_as_f64(json, label)?),
        ScalarType::Char => match json {
            JsonValue::Str(s) => {
                let mut it = s.chars();
                match (it.next(), it.next()) {
                    (Some(c), None) => Value::Int(c as i64),
                    _ => {
                        return Err(ScribeError::format(format!(
                            "Member '{label}' must be a single-character string."
                        )))
                    }
                }
            }
            _ => return Err(ScribeError::format(format!("Member '{label}' must be a single-character string."))),
        },
        ScalarType::Guid => match json {
            JsonValue::Str(s) => Value::Guid(crate::guid::ScribeGuid::parse(s)?),
            _ => return Err(ScribeError::format(format!("Member '{label}' must be a GUID string."))),
        },
        ScalarType::DateTime => match json {
            JsonValue::Str(s) => {
                let dto = times::parse_datetime_offset_text(s)
                    .map_err(|_| ScribeError::format(format!("Member '{label}' must be an ISO 8601 date-time string.")))?;
                Value::DateTimeTicks(dto.utc_ticks)
            }
            _ => return Err(ScribeError::format(format!("Member '{label}' must be an ISO 8601 date-time string."))),
        },
        ScalarType::TimeSpan => match json {
            JsonValue::Str(s) => Value::TimeSpanTicks(
                times::parse_timespan_ticks(s)
                    .map_err(|_| ScribeError::format(format!("Member '{label}' must be a TimeSpan string.")))?,
            ),
            _ => return Err(ScribeError::format(format!("Member '{label}' must be a TimeSpan string."))),
        },
        ScalarType::DateTimeOffset => match json {
            JsonValue::Str(s) => Value::DateTimeOffset(
                times::parse_datetime_offset_text(s)
                    .map_err(|_| ScribeError::format(format!("Member '{label}' must be an ISO 8601 date-time string.")))?,
            ),
            _ => return Err(ScribeError::format(format!("Member '{label}' must be an ISO 8601 date-time string."))),
        },
        ScalarType::Decimal => {
            let f = json_number_as_f64(json, label)?;
            if !f.is_finite() {
                return Err(ScribeError::format(format!(
                    "Member '{label}' must be a JSON number in decimal range."
                )));
            }
            // Raw token preserves exact decimal text when available.
            let raw = match json {
                JsonValue::Number(r) => r.clone(),
                _ => unreachable!(),
            };
            Value::Decimal(crate::decimal::ScribeDecimal::parse(&raw)?)
        }
    })
}

fn is_reference_type(t: &TypeOptions) -> bool {
    matches!(
        t.kind,
        TypeKind::Str | TypeKind::Bytes | TypeKind::Array(_) | TypeKind::Model(_) | TypeKind::Union(_)
    )
}

fn write_value(t: &TypeOptions, value: &Value, label: &str) -> Result<JsonValue> {
    throw_if_converter(t, label)?;
    match &t.kind {
        TypeKind::Str => match value {
            Value::Str(s) => Ok(JsonValue::Str(s.clone())),
            Value::Null => Err(null_member(label)),
            other => Ok(JsonValue::Str(format!("{other:?}"))),
        },
        TypeKind::Bytes => match value {
            Value::Bytes(b) => Ok(JsonValue::Str(bytes_to_base64(b))),
            Value::Null => Err(null_member(label)),
            _ => Err(ScribeError::format(format!("Member '{label}' must be a Bytes value."))),
        },
        TypeKind::Array(element) => match value {
            Value::List(items) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    out.push(write_element(element, item, label)?);
                }
                Ok(JsonValue::Array(out))
            }
            Value::Null => Err(null_member(label)),
            _ => Err(ScribeError::format(format!("Member '{label}' must be an array."))),
        },
        TypeKind::Model(model) => match value {
            Value::Model(row) => write_model_object(model, row),
            _ => Err(ScribeError::format(format!(
                "Member '{label}' is null. Nested model members must be non-null when serializing to JSON."
            ))),
        },
        TypeKind::Union(union) => match value {
            Value::Union { tag, value: row } => write_union_object(union, *tag, row, label),
            _ => Err(ScribeError::format(format!(
                "Member '{label}' is null. Nested model members must be non-null when serializing to JSON."
            ))),
        },
        TypeKind::Custom => Err(ScribeError::format(format!(
            "Member '{label}' uses a converter, which JSON serialization does not support."
        ))),
        TypeKind::Scalar(_) | TypeKind::Enum(_) => write_scalar_json(t, value, label),
    }
}

fn write_element(t: &TypeOptions, value: &Value, label: &str) -> Result<JsonValue> {
    throw_if_converter(t, label)?;
    match &t.kind {
        TypeKind::Str => match value {
            Value::Str(s) => Ok(JsonValue::Str(s.clone())),
            Value::Null => Err(null_member(label)),
            other => Ok(JsonValue::Str(format!("{other:?}"))),
        },
        TypeKind::Bytes => match value {
            Value::Bytes(b) => Ok(JsonValue::Str(bytes_to_base64(b))),
            Value::Null => Err(null_member(label)),
            _ => Err(null_member(label)),
        },
        TypeKind::Model(model) => match value {
            Value::Model(row) => write_model_object(model, row),
            _ => Err(null_member(label)),
        },
        TypeKind::Union(union) => match value {
            Value::Union { tag, value: row } => write_union_object(union, *tag, row, label),
            _ => Err(null_member(label)),
        },
        TypeKind::Array(element) => match value {
            Value::List(items) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    out.push(write_element(element, item, label)?);
                }
                Ok(JsonValue::Array(out))
            }
            _ => Err(null_member(label)),
        },
        TypeKind::Custom => Err(ScribeError::format(format!(
            "Member '{label}' uses a converter, which JSON serialization does not support."
        ))),
        TypeKind::Scalar(_) | TypeKind::Enum(_) => write_scalar_json(t, value, label),
    }
}

fn write_model_object(model: &ModelDef, row: &Row) -> Result<JsonValue> {
    let mut entries: Vec<(String, JsonValue)> = Vec::new();
    for field in sort_fields(&model.fields) {
        let label = format!("{}.{}", model.name, field.name);
        throw_if_converter(&field.ty, &label)?;
        if field.when.is_some() {
            let condition = crate::when::parse_when(&field, model)?;
            if !crate::when::evaluate_when(&condition, row) {
                continue;
            }
        }
        let raw = row_get(row, &field.name).cloned().unwrap_or_else(|| default_value_for(&field.ty));
        if field.optional && is_default_value(&raw, &field.ty) {
            continue;
        }
        entries.push((field.name.clone(), write_value(&field.ty, &raw, &label)?));
    }
    Ok(JsonValue::Object(entries))
}

fn write_union_object(union: &UnionDef, tag: u32, row: &Row, label: &str) -> Result<JsonValue> {
    let case_model = union.case(tag).ok_or_else(|| {
        ScribeError::format(format!("Member '{label}' has unknown union tag {tag} for union '{}'.", union.name))
    })?;
    Ok(JsonValue::Object(vec![
        ("tag".to_string(), JsonValue::Str(crate::schema::short_name(&case_model.name).to_string())),
        ("value".to_string(), write_model_object(case_model, row)?),
    ]))
}

fn read_value(t: &TypeOptions, json: &JsonValue, label: &str) -> Result<Value> {
    throw_if_converter(t, label)?;
    if matches!(json, JsonValue::Null) {
        if is_reference_type(t) {
            return Ok(Value::Null);
        }
        return Err(ScribeError::format(format!("Member '{label}' must not be null.")));
    }
    match &t.kind {
        TypeKind::Str => match json {
            JsonValue::Str(s) => Ok(Value::Str(s.clone())),
            _ => Err(ScribeError::format(format!("Member '{label}' must be a string."))),
        },
        TypeKind::Bytes => match json {
            JsonValue::Str(s) => Ok(Value::Bytes(base64_to_bytes(s, label)?)),
            _ => Err(ScribeError::format(format!("Member '{label}' must be a base64 string."))),
        },
        TypeKind::Array(element) => match json {
            JsonValue::Array(items) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    out.push(read_element(element, item, label)?);
                }
                Ok(Value::List(out))
            }
            _ => Err(ScribeError::format(format!("Member '{label}' must be a JSON array."))),
        },
        TypeKind::Model(model) => Ok(Value::Model(read_model_object(model, json, label)?)),
        TypeKind::Union(union) => read_union_object(union, json, label),
        TypeKind::Custom => Err(ScribeError::format(format!(
            "Member '{label}' uses a converter, which JSON serialization does not support."
        ))),
        TypeKind::Scalar(_) | TypeKind::Enum(_) => read_scalar_json(t, json, label),
    }
}

fn read_element(t: &TypeOptions, json: &JsonValue, label: &str) -> Result<Value> {
    throw_if_converter(t, label)?;
    if matches!(json, JsonValue::Null) {
        if is_reference_type(t) {
            return Ok(Value::Null);
        }
        return Err(ScribeError::format(format!("Member '{label}' must not be null.")));
    }
    match &t.kind {
        TypeKind::Str => match json {
            JsonValue::Str(s) => Ok(Value::Str(s.clone())),
            _ => Err(ScribeError::format(format!("Member '{label}' must be a string."))),
        },
        TypeKind::Bytes => match json {
            JsonValue::Str(s) => Ok(Value::Bytes(base64_to_bytes(s, label)?)),
            _ => Err(ScribeError::format(format!("Member '{label}' must be a base64 string."))),
        },
        TypeKind::Model(model) => Ok(Value::Model(read_model_object(model, json, label)?)),
        TypeKind::Union(union) => read_union_object(union, json, label),
        TypeKind::Array(element) => match json {
            JsonValue::Array(items) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    out.push(read_element(element, item, label)?);
                }
                Ok(Value::List(out))
            }
            _ => Err(ScribeError::format(format!("Member '{label}' must be a JSON array."))),
        },
        TypeKind::Custom => Err(ScribeError::format(format!(
            "Member '{label}' uses a converter, which JSON serialization does not support."
        ))),
        TypeKind::Scalar(_) | TypeKind::Enum(_) => read_scalar_json(t, json, label),
    }
}

fn as_json_object<'a>(json: &'a JsonValue, label: &str) -> Result<&'a [(String, JsonValue)]> {
    match json {
        JsonValue::Object(entries) => Ok(entries),
        _ => Err(ScribeError::format(format!("Member '{label}' must be a JSON object."))),
    }
}

fn read_model_object(model: &ModelDef, json: &JsonValue, owner_label: &str) -> Result<Row> {
    let entries = as_json_object(json, owner_label)?;
    let mut out: Row = Vec::new();
    let fields = sort_fields(&model.fields);
    for field in &fields {
        let label = format!("{}.{}", model.name, field.name);
        throw_if_converter(&field.ty, &label)?;
        out.push((field.name.clone(), default_value_for(&field.ty)));
    }
    for field in &fields {
        if let Some(jv) = entries.iter().find(|(k, _)| k == &field.name).map(|(_, v)| v) {
            let label = format!("{}.{}", model.name, field.name);
            let value = read_value(&field.ty, jv, &label)?;
            for slot in out.iter_mut() {
                if slot.0 == field.name {
                    slot.1 = value.clone();
                    break;
                }
            }
        }
    }
    Ok(out)
}

fn read_union_object(union: &UnionDef, json: &JsonValue, label: &str) -> Result<Value> {
    let entries = as_json_object(json, label)?;
    let tag_json = entries.iter().find(|(k, _)| k == "tag").map(|(_, v)| v);
    let tag_name = match tag_json {
        Some(JsonValue::Str(s)) => s.clone(),
        _ => {
            return Err(ScribeError::format(format!(
                "Union '{label}' is missing its \"tag\" property."
            )))
        }
    };
    let mut matched: Option<(u32, ModelDef)> = None;
    for (tag, case_model) in &union.cases {
        if crate::schema::short_name(&case_model.name) == tag_name {
            matched = Some((*tag, (**case_model).clone()));
            break;
        }
    }
    let (match_tag, case_model) = match matched {
        Some(m) => m,
        None => {
            return Err(ScribeError::format(format!(
                "Unknown union case '{tag_name}' for '{}'.",
                union.name
            )))
        }
    };
    let value_json = entries.iter().find(|(k, _)| k == "value").map(|(_, v)| v);
    let value_json = match value_json {
        Some(v) => v,
        None => {
            return Err(ScribeError::format(format!(
                "Union case '{tag_name}' is missing its \"value\" property."
            )))
        }
    };
    let row = read_model_object(&case_model, value_json, label)?;
    Ok(Value::Union { tag: match_tag, value: Box::new(row) })
}

/// Options for [`serialize_json`].
#[derive(Debug, Clone, Copy, Default)]
pub struct JsonSerializeOptions {
    /// Pretty-print with two-space indentation when true (default compact).
    pub indented: bool,
}

/// Serializes a model value to JSON text (see module docs for the mapping).
/// `target` may be a model or a union root. The value for a union root is a
/// [`Value::Union`].
pub fn serialize_json(target: &LayoutTarget, value: &Value) -> Result<String> {
    serialize_json_with_options(target, value, JsonSerializeOptions::default())
}

/// [`serialize_json`] with options.
pub fn serialize_json_with_options(target: &LayoutTarget, value: &Value, options: JsonSerializeOptions) -> Result<String> {
    if matches!(value, Value::Null) {
        return Err(ScribeError::format("serializeJson expects a non-null model value."));
    }
    let projected = match target {
        LayoutTarget::Model(model) => match value {
            Value::Model(row) => write_model_object(model, row)?,
            _ => return Err(ScribeError::format("serializeJson expects a model value.")),
        },
        LayoutTarget::Union(union) => match value {
            Value::Union { tag, value: row } => write_union_object(union, *tag, row, &union.name)?,
            _ => return Err(ScribeError::format("serializeJson expects a union value.")),
        },
    };
    Ok(if options.indented {
        projected.to_indented()
    } else {
        projected.to_compact()
    })
}

/// Deserializes JSON text into a model value. Literal `null` JSON yields
/// [`Value::Null`]. Unknown properties are ignored; missing properties keep
/// type defaults.
pub fn deserialize_json(target: &LayoutTarget, json: &str) -> Result<Value> {
    let parsed = JsonValue::parse(json)?;
    if matches!(parsed, JsonValue::Null) {
        return Ok(Value::Null);
    }
    match target {
        LayoutTarget::Model(model) => Ok(Value::Model(read_model_object(model, &parsed, &model.name)?)),
        LayoutTarget::Union(union) => read_union_object(union, &parsed, &union.name),
    }
}

/// [`serialize_json`] for a union root.
pub fn serialize_json_union(union: &UnionDef, value: &Value) -> Result<String> {
    serialize_json(&LayoutTarget::Union(union.clone()), value)
}

/// [`deserialize_json`] for a union root.
pub fn deserialize_json_union(union: &UnionDef, json: &str) -> Result<Value> {
    deserialize_json(&LayoutTarget::Union(union.clone()), json)
}
