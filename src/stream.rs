//! Unified mutable/immutable streams and the consume-once builder
//! (mirrors the .NET `MutableStream`/`ImmutableStream`/`StreamBuilder` trio
//! as adapted in the other ports).
//!
//! `MutableStream` has a single cursor: writes overwrite at the cursor and
//! extend at the end (zero-filling any gap); reads advance the cursor.
//! `ImmutableStream` is read-only over an owned copy of the bytes.

use crate::errors::*;
use crate::model::{read_object, write_object};
use crate::reader::WireReader;
use crate::types::*;
use crate::writer::WireWriter;

/// A cursor-based read/write stream over a growable buffer.
#[derive(Debug, Default)]
pub struct MutableStream {
    buf: Vec<u8>,
    pos: usize,
}

impl MutableStream {
    /// An empty stream.
    pub fn new() -> Self {
        MutableStream { buf: Vec::new(), pos: 0 }
    }

    /// A stream over a copy of `bytes`, cursor at 0.
    pub fn from_bytes(bytes: &[u8]) -> Self {
        MutableStream { buf: bytes.to_vec(), pos: 0 }
    }

    /// A stream taking ownership of `bytes`, cursor at 0.
    pub fn from_vec(bytes: Vec<u8>) -> Self {
        MutableStream { buf: bytes, pos: 0 }
    }

    /// Current cursor position.
    pub fn position(&self) -> usize {
        self.pos
    }

    /// Moves the cursor (must be within the buffer... beyond-end positions
    /// are allowed and zero-filled on the next write).
    pub fn set_position(&mut self, pos: usize) {
        self.pos = pos;
    }

    /// Buffer length.
    pub fn len(&self) -> usize {
        self.buf.len()
    }

    /// Whether the buffer is empty.
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    /// Bytes not yet consumed from the cursor.
    pub fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }

    /// The whole buffer.
    pub fn as_bytes(&self) -> &[u8] {
        &self.buf
    }

    /// The whole buffer as an owned vector.
    pub fn to_bytes(&self) -> Vec<u8> {
        self.buf.clone()
    }

    /// Consumes the stream, returning the buffer.
    pub fn into_bytes(self) -> Vec<u8> {
        self.buf
    }

    /// A copy of the unconsumed tail.
    pub fn slice(&self) -> Vec<u8> {
        self.buf[self.pos.min(self.buf.len())..].to_vec()
    }

    /// An independent copy (buffer + cursor).
    pub fn clone_stream(&self) -> MutableStream {
        MutableStream { buf: self.buf.clone(), pos: self.pos }
    }

    /// Replaces every buffer byte with `value` (length unchanged; the
    /// cursor parks at the end, like the other ports' `fillWith`).
    pub fn fill_with(&mut self, value: u8) {
        self.buf.fill(value);
        self.pos = self.buf.len();
    }

    /// CRC-32 over the whole buffer.
    pub fn crc32(&self) -> u32 {
        crate::crc32::crc32(&self.buf)
    }

    /// CRC-32C over the whole buffer.
    pub fn crc32c(&self) -> u32 {
        crate::crc32::crc32c(&self.buf)
    }

    fn write_at_cursor(&mut self, bytes: &[u8]) {
        if self.pos > self.buf.len() {
            self.buf.resize(self.pos, 0);
        }
        let end = self.pos + bytes.len();
        if end <= self.buf.len() {
            self.buf[self.pos..end].copy_from_slice(bytes);
        } else {
            let overwrite = self.buf.len() - self.pos;
            if overwrite > 0 {
                self.buf[self.pos..].copy_from_slice(&bytes[..overwrite]);
            }
            self.buf.extend_from_slice(&bytes[overwrite..]);
        }
        self.pos = end;
    }

    /// Writes raw bytes at the cursor (overwrite/append semantics).
    pub fn write_bytes(&mut self, bytes: &[u8]) {
        self.write_at_cursor(bytes);
    }

    /// Writes a model row at the cursor (into a scratch writer first, then
    /// spliced at the cursor — so CRC-converter fields see only the model's
    /// own preceding bytes, as in the other ports).
    pub fn write_model(&mut self, model: &ModelDef, row: &Row, options: ScribeOptions) -> Result<()> {
        let mut scratch = WireWriter::new();
        write_object(&mut scratch, model, row, options)?;
        self.write_at_cursor(scratch.as_bytes());
        Ok(())
    }

    /// Reads a model row from the cursor.
    pub fn read_model(&mut self, model: &ModelDef, options: ScribeOptions) -> Result<Row> {
        let mut reader = WireReader::with_cap(&self.buf, options.max_array_length);
        reader.set_position(self.pos.min(reader.len()))?;
        let row = read_object(&mut reader, model, options)?;
        self.pos = reader.position();
        Ok(row)
    }

    /// Reads `count` bytes at the cursor into a fresh vector.
    pub fn read_bytes(&mut self, count: usize) -> Result<Vec<u8>> {
        let mut reader = WireReader::from_vec(self.buf.clone());
        reader.set_position(self.pos)?;
        let out = reader.read_bytes(count)?;
        self.pos = reader.position();
        Ok(out)
    }

    /// Serializes `row` under `model` at the cursor.
    pub fn write_object_at_cursor(&mut self, model: &ModelDef, row: &Row) -> Result<()> {
        self.write_model(model, row, ScribeOptions::default())
    }
}

/// A read-only stream over an owned copy of the bytes.
#[derive(Debug)]
pub struct ImmutableStream {
    reader: WireReader,
}

impl ImmutableStream {
    /// A stream over a copy of `bytes`.
    pub fn new(bytes: &[u8]) -> Self {
        ImmutableStream { reader: WireReader::new(bytes) }
    }

    /// A stream taking ownership of `bytes`.
    pub fn from_vec(bytes: Vec<u8>) -> Self {
        ImmutableStream { reader: WireReader::from_vec(bytes) }
    }

    /// The underlying reader (cursor shared).
    pub fn reader(&mut self) -> &mut WireReader {
        &mut self.reader
    }

    /// Current cursor position.
    pub fn position(&self) -> usize {
        self.reader.position()
    }

    /// Buffer length.
    pub fn len(&self) -> usize {
        self.reader.len()
    }

    /// Whether the buffer is empty.
    pub fn is_empty(&self) -> bool {
        self.reader.is_empty()
    }

    /// Unconsumed tail.
    pub fn slice(&self) -> &[u8] {
        self.reader.remaining_bytes()
    }

    /// Reads a model row from the cursor.
    pub fn read_model(&mut self, model: &ModelDef, options: ScribeOptions) -> Result<Row> {
        read_object(&mut self.reader, model, options)
    }
}

/// Consume-once factory for streams (mirrors .NET's `StreamBuilder`):
/// each slot may be built exactly once.
#[derive(Debug, Default)]
pub struct StreamBuilder {
    mutable: Option<MutableStream>,
    immutable: Option<ImmutableStream>,
}

impl StreamBuilder {
    /// An empty builder.
    pub fn new() -> Self {
        StreamBuilder { mutable: None, immutable: None }
    }

    /// The shared empty builder.
    pub fn get_instance() -> StreamBuilder {
        StreamBuilder::new()
    }

    /// Supplies the mutable stream to build.
    pub fn with_mutable(mut self, stream: MutableStream) -> Self {
        self.mutable = Some(stream);
        self
    }

    /// Supplies the immutable stream to build.
    pub fn with_immutable(mut self, stream: ImmutableStream) -> Self {
        self.immutable = Some(stream);
        self
    }

    /// Consumes the mutable slot.
    pub fn build_mutable_stream(&mut self) -> Result<MutableStream> {
        self.mutable.take().ok_or_else(|| {
            ScribeError::ContextNull("Mutable stream context has already been consumed or was not set.".to_string())
        })
    }

    /// Consumes the immutable slot.
    pub fn build_immutable_stream(&mut self) -> Result<ImmutableStream> {
        self.immutable.take().ok_or_else(|| {
            ScribeError::ContextNull("Immutable stream context has already been consumed or was not set.".to_string())
        })
    }
}

/// Creates an empty mutable stream.
pub fn create_mutable_stream() -> MutableStream {
    MutableStream::new()
}

/// Creates an immutable stream over a copy of `bytes`.
pub fn create_immutable_stream(bytes: &[u8]) -> ImmutableStream {
    ImmutableStream::new(bytes)
}

/// Creates a builder.
pub fn create_stream_builder() -> StreamBuilder {
    StreamBuilder::new()
}
