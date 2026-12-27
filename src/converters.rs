//! Built-in member converters (WIRE-SPEC §11), the LZ4 converter, and the
//! process-wide named-converter registry (mirrors `ScribeConverters.Register`).

use crate::errors::*;
use crate::lz4;
use crate::reader::WireReader;
use crate::types::*;
use crate::writer::WireWriter;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

/// IEEE CRC32 of all preceding bytes, stored as uint32 (member endian).
pub struct ScribeCrc32Converter;

impl ScribeConverter for ScribeCrc32Converter {
    fn name(&self) -> &str {
        "StreamScribe.Serialization.ScribeCrc32Converter"
    }
    fn write(&self, writer: &mut WireWriter, _value: &Value, ctx: &ConverterContext) -> Result<()> {
        let crc = crate::crc32::crc32(writer.as_bytes());
        writer.write_u32(crc, ctx.endian);
        Ok(())
    }
    fn read(&self, reader: &mut WireReader, ctx: &ConverterContext) -> Result<Value> {
        let pos = reader.position();
        let computed = crate::crc32::crc32(&reader.to_bytes()[..pos]);
        let stored = reader.read_u32(ctx.endian)?;
        if stored != computed {
            return Err(ScribeError::format(format!(
                "CRC32 mismatch: stored {stored}, computed {computed}."
            )));
        }
        Ok(Value::UInt(stored as u64))
    }
}

/// The shared CRC32 converter instance.
pub fn crc32_converter() -> Arc<dyn ScribeConverter> {
    Arc::new(ScribeCrc32Converter)
}

/// The `ScribeLz4Converter` field converter for `bytes` members:
/// VarUInt32 original length + VarUInt32 compressed length + raw block.
pub struct ScribeLz4Converter {
    /// Maximum accepted original/compressed length.
    pub max_array_length: usize,
}

impl ScribeLz4Converter {
    /// A converter with the default 1,000,000 cap.
    pub fn new() -> Self {
        ScribeLz4Converter { max_array_length: DEFAULT_MAX_ARRAY_LENGTH }
    }
    /// A converter with an explicit cap.
    pub fn with_cap(max_array_length: usize) -> Self {
        ScribeLz4Converter { max_array_length }
    }
}

impl Default for ScribeLz4Converter {
    fn default() -> Self {
        ScribeLz4Converter::new()
    }
}

impl ScribeConverter for ScribeLz4Converter {
    fn name(&self) -> &str {
        "StreamScribe.Serialization.ScribeLz4Converter"
    }
    fn write(&self, writer: &mut WireWriter, value: &Value, _ctx: &ConverterContext) -> Result<()> {
        let payload: &[u8] = match value {
            Value::Bytes(b) => b,
            Value::Null => &[],
            _ => return Err(ScribeError::format("LZ4 converter requires a Bytes value")),
        };
        if payload.len() > self.max_array_length {
            return Err(ScribeError::format(format!(
                "LZ4 original length {} exceeds the maximum of {}.",
                payload.len(),
                self.max_array_length
            )));
        }
        if payload.is_empty() {
            writer.write_var_uint32(0);
            writer.write_var_uint32(0);
            return Ok(());
        }
        let compressed = lz4::encode_lz4_block(payload);
        writer.write_var_uint32(payload.len() as u32);
        writer.write_var_uint32(compressed.len() as u32);
        writer.write_bytes(&compressed);
        Ok(())
    }
    fn read(&self, reader: &mut WireReader, _ctx: &ConverterContext) -> Result<Value> {
        let original_length = reader.read_var_uint32()? as usize;
        if original_length > self.max_array_length {
            return Err(ScribeError::format(format!(
                "LZ4 original length {original_length} exceeds the maximum of {}.",
                self.max_array_length
            )));
        }
        let compressed_length = reader.read_var_uint32()? as usize;
        if compressed_length > self.max_array_length {
            return Err(ScribeError::format(format!(
                "LZ4 compressed length {compressed_length} exceeds the maximum of {}.",
                self.max_array_length
            )));
        }
        let compressed = reader.read_bytes(compressed_length)?;
        if original_length == 0 {
            return Ok(Value::Bytes(Vec::new()));
        }
        let decoded = lz4::decode_lz4_block(&compressed, original_length, self.max_array_length)?;
        Ok(Value::Bytes(decoded))
    }
}

/// The shared LZ4 converter (default cap).
pub fn lz4_converter() -> Arc<dyn ScribeConverter> {
    Arc::new(ScribeLz4Converter::new())
}

struct RegistryEntry {
    converter: Arc<dyn ScribeConverter>,
    value_type: Option<String>,
}

fn registry() -> &'static Mutex<HashMap<String, RegistryEntry>> {
    static REGISTRY: OnceLock<Mutex<HashMap<String, RegistryEntry>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Registers a converter under a process-wide name for use via
/// `converter_name` on fields. Names are case-sensitive; duplicates throw;
/// there is no unregister. Registration must happen before first use.
pub fn register_converter(
    name: impl Into<String>,
    converter: Arc<dyn ScribeConverter>,
    value_type: Option<String>,
) -> Result<()> {
    let name = name.into();
    if name.trim().is_empty() {
        return Err(ScribeError::format(
            "Inline converter name must not be null, empty or whitespace.",
        ));
    }
    let mut map = registry().lock().unwrap();
    if map.contains_key(&name) {
        return Err(ScribeError::format(format!(
            "Inline converter '{name}' is already registered. ScribeConverter names are process-wide; use a unique name (e.g. with a type prefix)."
        )));
    }
    map.insert(name, RegistryEntry { converter, value_type });
    Ok(())
}

/// Resolves a registered named converter (used by the typed codec).
pub fn resolve_named_converter(name: &str, field_type: Option<&str>, label: &str) -> Result<Arc<dyn ScribeConverter>> {
    let map = registry().lock().unwrap();
    let entry = map.get(name).ok_or_else(|| {
        ScribeError::format(format!(
            "Member '{label}' names unknown inline converter '{name}'. Register it with register_converter before serializing."
        ))
    })?;
    if let (Some(want), Some(got)) = (&entry.value_type, field_type) {
        if want != got {
            return Err(ScribeError::format(format!(
                "Member '{label}' has type '{got}' but inline converter '{name}' handles '{want}'. They must match exactly."
            )));
        }
    }
    Ok(entry.converter.clone())
}

/// Test/maintenance helper: clears the named registry. The other ports have
/// no unregister by design; this exists so Rust test suites can isolate
/// cases (not used by library code).
pub fn clear_named_converters_for_tests() {
    registry().lock().unwrap().clear();
}
