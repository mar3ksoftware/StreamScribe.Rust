//! The Brotli member converter (WIRE-SPEC §11) with a pluggable codec.
//!
//! Rust's standard library has no Brotli, and this crate is dependency-free,
//! so the codec is an injected trait object: pass any Brotli implementation
//! (for example a wrapper around the `brotli` crate) to
//! [`make_brotli_converter`]. Without a codec, reads/writes fail with a clear
//! "codec unavailable" format error — mirroring the Dart port, which is in
//! the same position. The wire form is identical to .NET's
//! `ScribeBrotliConverter`: VarUInt32 compressed length + raw stream
//! (empty payload = a zero length prefix).

use crate::errors::*;
use crate::reader::WireReader;
use crate::types::*;
use crate::writer::WireWriter;
use std::sync::Arc;

/// A Brotli compressor/decompressor supplied by the caller.
pub trait BrotliCodec: Send + Sync {
    /// Compresses `data` into a complete Brotli stream.
    fn compress(&self, data: &[u8]) -> Result<Vec<u8>>;
    /// Decompresses a complete Brotli stream, refusing output larger than
    /// `max_output` bytes.
    fn decompress(&self, data: &[u8], max_output: usize) -> Result<Vec<u8>>;
}

/// Builds the Brotli converter around an optional caller-supplied codec.
pub fn make_brotli_converter(max_array_length: usize, codec: Option<Arc<dyn BrotliCodec>>) -> Arc<dyn ScribeConverter> {
    Arc::new(ScribeBrotliConverter { max_array_length, codec })
}

/// The Brotli converter (see module docs).
pub struct ScribeBrotliConverter {
    /// Maximum accepted compressed/decompressed length.
    pub max_array_length: usize,
    /// The caller-supplied codec, if any.
    pub codec: Option<Arc<dyn BrotliCodec>>,
}

const UNAVAILABLE: &str =
    "Brotli codec unavailable: pass a BrotliCodec (e.g. wrapping the `brotli` crate) to make_brotli_converter.";

impl ScribeConverter for ScribeBrotliConverter {
    fn name(&self) -> &str {
        "StreamScribe.Serialization.ScribeBrotliConverter"
    }
    fn write(&self, writer: &mut WireWriter, value: &Value, _ctx: &ConverterContext) -> Result<()> {
        let payload: &[u8] = match value {
            Value::Bytes(b) => b,
            Value::Null => &[],
            _ => return Err(ScribeError::format("Brotli converter requires a Bytes value")),
        };
        if payload.is_empty() {
            writer.write_var_uint32(0);
            return Ok(());
        }
        let codec = self.codec.as_ref().ok_or_else(|| ScribeError::format(UNAVAILABLE))?;
        let compressed = codec.compress(payload)?;
        if compressed.len() > self.max_array_length {
            return Err(ScribeError::format(format!(
                "Compressed payload of {} bytes exceeds the maximum of {}.",
                compressed.len(),
                self.max_array_length
            )));
        }
        writer.write_var_uint32(compressed.len() as u32);
        writer.write_bytes(&compressed);
        Ok(())
    }
    fn read(&self, reader: &mut WireReader, _ctx: &ConverterContext) -> Result<Value> {
        let length = reader.read_var_uint32()? as usize;
        if length > self.max_array_length {
            return Err(ScribeError::format(format!(
                "Compressed payload declares {length} bytes, which exceeds the maximum of {}.",
                self.max_array_length
            )));
        }
        if length == 0 {
            return Ok(Value::Bytes(Vec::new()));
        }
        let codec = self.codec.as_ref().ok_or_else(|| ScribeError::format(UNAVAILABLE))?;
        let compressed = reader.read_bytes(length)?;
        let decompressed = codec.decompress(&compressed, self.max_array_length)?;
        if decompressed.len() > self.max_array_length {
            return Err(ScribeError::format(format!(
                "Decompressed payload exceeds the maximum of {} bytes.",
                self.max_array_length
            )));
        }
        Ok(Value::Bytes(decompressed))
    }
}
