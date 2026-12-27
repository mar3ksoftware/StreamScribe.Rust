//! Message framing and tagged envelopes (WIRE-SPEC §14): by default 4-byte
//! little-endian length-prefixed frames (configurable to 1- or 2-byte
//! prefixes, byte order, and per-frame LZ4 compression via
//! [`ScribeFramingOptions`]), plus strictly-increasing tag+length+payload
//! envelopes for independently versioned fields.
//!
//! The Rust API is buffer-oriented: frames are `[length][payload]` byte
//! strings ([`write_message_frame`]), read back from a byte slice at an offset
//! ([`read_message_frame`]) or scanned ([`scan_frames`]). Model convenience helpers
//! ([`write_message`]/[`read_message`]) mirror the other ports' frame APIs.

use crate::errors::*;
use crate::lz4;
use crate::model::{deserialize_with_options, serialize_with_options};
use crate::reader::WireReader;
use crate::types::*;
use crate::writer::WireWriter;

/// Width of a frame's payload-length prefix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ScribeFrameLengthPrefix {
    /// One byte (max payload 255).
    U8,
    /// Two bytes (max payload 65,535).
    U16,
    /// Four bytes (the default; frames are byte-identical to earlier releases).
    #[default]
    U32,
}

impl ScribeFrameLengthPrefix {
    /// Header size in bytes.
    pub fn header_size(&self) -> usize {
        match self {
            ScribeFrameLengthPrefix::U8 => 1,
            ScribeFrameLengthPrefix::U16 => 2,
            ScribeFrameLengthPrefix::U32 => 4,
        }
    }
    /// Maximum payload the prefix can declare.
    pub fn max_payload(&self) -> u64 {
        match self {
            ScribeFrameLengthPrefix::U8 => 0xFF,
            ScribeFrameLengthPrefix::U16 => 0xFFFF,
            ScribeFrameLengthPrefix::U32 => 0xFFFF_FFFF,
        }
    }
    /// Stable config name.
    pub fn as_str(&self) -> &'static str {
        match self {
            ScribeFrameLengthPrefix::U8 => "u8",
            ScribeFrameLengthPrefix::U16 => "u16",
            ScribeFrameLengthPrefix::U32 => "u32",
        }
    }
}

/// Per-frame payload compression.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ScribeFrameCompression {
    /// Payloads are written verbatim.
    #[default]
    None,
    /// Each payload is wrapped as VarUInt32 original + VarUInt32 compressed
    /// length + LZ4 block (the frame length then covers compressed bytes).
    Lz4,
}

/// Frame length-prefix options. Defaults (`u32`, little, no compression)
/// produce frames byte-identical to earlier releases.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScribeFramingOptions {
    /// Length prefix width.
    pub length_prefix: ScribeFrameLengthPrefix,
    /// Byte order for u16/u32 prefixes.
    pub endian: Endian,
    /// Per-frame compression.
    pub compression: ScribeFrameCompression,
    /// Maximum accepted frame payload length on read (default 1,000,000 is
    /// applied by callers via the reader cap; scan uses this field's value
    /// when set through `with_max_payload`).
    pub max_payload: u64,
}

impl Default for ScribeFramingOptions {
    fn default() -> Self {
        ScribeFramingOptions {
            length_prefix: ScribeFrameLengthPrefix::U32,
            endian: Endian::Little,
            compression: ScribeFrameCompression::None,
            max_payload: DEFAULT_MAX_ARRAY_LENGTH as u64,
        }
    }
}

impl ScribeFramingOptions {
    /// Builder: set the prefix width.
    pub fn with_prefix(mut self, prefix: ScribeFrameLengthPrefix) -> Self {
        self.length_prefix = prefix;
        self
    }
    /// Builder: set the prefix byte order.
    pub fn with_endian(mut self, endian: Endian) -> Self {
        self.endian = endian;
        self
    }
    /// Builder: set compression.
    pub fn with_compression(mut self, compression: ScribeFrameCompression) -> Self {
        self.compression = compression;
        self
    }
    /// Builder: set the read cap.
    pub fn with_max_payload(mut self, max: u64) -> Self {
        self.max_payload = max;
        self
    }
}

/// Wraps a frame payload for LZ4 compression framing (see [`ScribeFrameCompression::Lz4`]).
pub fn compress_frame_payload(payload: &[u8], max_length: usize) -> Result<Vec<u8>> {
    if payload.len() > max_length {
        return Err(ScribeError::format(format!(
            "Frame payload of {} byte(s) exceeds the maximum of {max_length} (MaxArrayLength) and cannot be LZ4-compressed.",
            payload.len()
        )));
    }
    let mut writer = WireWriter::new();
    if payload.is_empty() {
        writer.write_var_uint32(0);
        writer.write_var_uint32(0);
        return Ok(writer.into_bytes());
    }
    let compressed = lz4::encode_lz4_block(payload);
    writer.write_var_uint32(payload.len() as u32);
    writer.write_var_uint32(compressed.len() as u32);
    writer.write_bytes(&compressed);
    Ok(writer.into_bytes())
}

/// Reverses [`compress_frame_payload`]; rejects trailing bytes.
pub fn decompress_frame_payload(payload: &[u8], max_length: usize) -> Result<Vec<u8>> {
    let mut reader = WireReader::with_cap(payload, max_length);
    let original_length = reader.read_var_uint32()? as usize;
    let compressed_length = reader.read_var_uint32()? as usize;
    if original_length > max_length {
        return Err(ScribeError::format(format!(
            "Compressed frame declares an original length of {original_length} byte(s), which exceeds the maximum of {max_length} (MaxArrayLength)."
        )));
    }
    if compressed_length > max_length {
        return Err(ScribeError::format(format!(
            "Compressed frame declares a compressed length of {compressed_length} byte(s), which exceeds the maximum of {max_length} (MaxArrayLength)."
        )));
    }
    if original_length == 0 && compressed_length == 0 {
        if !reader.at_end() {
            return Err(ScribeError::format("Compressed frame has trailing bytes after the LZ4 block."));
        }
        return Ok(Vec::new());
    }
    let compressed = reader.read_bytes(compressed_length)?;
    if !reader.at_end() {
        return Err(ScribeError::format("Compressed frame has trailing bytes after the LZ4 block."));
    }
    lz4::decode_lz4_block(&compressed, original_length, max_length)
}

fn check_frame_payload_length(length: usize, options: &ScribeFramingOptions) -> Result<()> {
    let max = options.length_prefix.max_payload();
    if length as u64 > max {
        return Err(ScribeError::format(format!(
            "Frame payload is {length} bytes, which exceeds the maximum of {max} bytes for a {} length prefix. Use a wider lengthPrefix (ScribeFramingOptions).",
            options.length_prefix.as_str()
        )));
    }
    Ok(())
}

/// Wraps `payload` as one frame (prefix + possibly-compressed payload).
pub fn write_message_frame(payload: &[u8], options: &ScribeFramingOptions) -> Result<Vec<u8>> {
    let framed_payload: Vec<u8> = match options.compression {
        ScribeFrameCompression::None => payload.to_vec(),
        ScribeFrameCompression::Lz4 => compress_frame_payload(payload, DEFAULT_MAX_ARRAY_LENGTH)?,
    };
    check_frame_payload_length(framed_payload.len(), options)?;
    let mut out = Vec::with_capacity(options.length_prefix.header_size() + framed_payload.len());
    match options.length_prefix {
        ScribeFrameLengthPrefix::U8 => out.push(framed_payload.len() as u8),
        ScribeFrameLengthPrefix::U16 => match options.endian {
            Endian::Little => out.extend_from_slice(&(framed_payload.len() as u16).to_le_bytes()),
            Endian::Big => out.extend_from_slice(&(framed_payload.len() as u16).to_be_bytes()),
        },
        ScribeFrameLengthPrefix::U32 => match options.endian {
            Endian::Little => out.extend_from_slice(&(framed_payload.len() as u32).to_le_bytes()),
            Endian::Big => out.extend_from_slice(&(framed_payload.len() as u32).to_be_bytes()),
        },
    }
    out.extend_from_slice(&framed_payload);
    Ok(out)
}

/// Serializes `row` under `model` and wraps it as one frame.
pub fn write_message(model: &ModelDef, row: &Row, options: &ScribeFramingOptions) -> Result<Vec<u8>> {
    let payload = serialize_with_options(model, row, ScribeOptions::default())?;
    write_message_frame(&payload, options)
}

/// Reads one frame from `bytes` at `offset`.
/// Returns `(payload, next_offset)`; payload is decompressed when the
/// options request LZ4. Clean end-of-input at `offset == bytes.len()` is
/// reported as a truncated error (callers scanning use [`scan_frames`]).
pub fn read_message_frame(bytes: &[u8], offset: usize, options: &ScribeFramingOptions) -> Result<(Vec<u8>, usize)> {
    let header = options.length_prefix.header_size();
    if offset + header > bytes.len() {
        return Err(ScribeError::TruncatedInput(format!(
            "Cannot read {header} bytes at position {offset} (got {}).",
            bytes.len().saturating_sub(offset)
        )));
    }
    let declared: u64 = match (options.length_prefix, options.endian) {
        (ScribeFrameLengthPrefix::U8, _) => bytes[offset] as u64,
        (ScribeFrameLengthPrefix::U16, Endian::Little) => {
            u16::from_le_bytes([bytes[offset], bytes[offset + 1]]) as u64
        }
        (ScribeFrameLengthPrefix::U16, Endian::Big) => {
            u16::from_be_bytes([bytes[offset], bytes[offset + 1]]) as u64
        }
        (ScribeFrameLengthPrefix::U32, Endian::Little) => {
            u32::from_le_bytes([bytes[offset], bytes[offset + 1], bytes[offset + 2], bytes[offset + 3]]) as u64
        }
        (ScribeFrameLengthPrefix::U32, Endian::Big) => {
            u32::from_be_bytes([bytes[offset], bytes[offset + 1], bytes[offset + 2], bytes[offset + 3]]) as u64
        }
    };
    if declared > options.max_payload {
        return Err(ScribeError::format(format!(
            "Frame payload is {declared} bytes, which exceeds the maximum of {} (MaxArrayLength).",
            options.max_payload
        )));
    }
    let start = offset + header;
    let end = start + declared as usize;
    if end > bytes.len() {
        return Err(ScribeError::TruncatedInput(format!(
            "Cannot read {declared} bytes at position {start} (got {}).",
            bytes.len() - start
        )));
    }
    let raw = &bytes[start..end];
    let payload = match options.compression {
        ScribeFrameCompression::None => raw.to_vec(),
        ScribeFrameCompression::Lz4 => decompress_frame_payload(raw, DEFAULT_MAX_ARRAY_LENGTH)?,
    };
    Ok((payload, end))
}

/// Deserializes the first frame in `bytes` under `model`.
pub fn read_message(model: &ModelDef, bytes: &[u8], options: &ScribeFramingOptions) -> Result<Row> {
    let (payload, _next) = read_message_frame(bytes, 0, options)?;
    deserialize_with_options(model, &payload, ScribeOptions::default())
}

/// Information about one scanned frame ([`scan_frames`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScribeFrameInfo {
    /// Zero-based frame index.
    pub index: usize,
    /// Byte offset of the frame header.
    pub offset: usize,
    /// Declared payload length in bytes (as framed, i.e. compressed length
    /// when LZ4 framing is in use).
    pub payload_length: usize,
    /// Offset of the payload within the buffer.
    pub payload_offset: usize,
    /// Total frame size (header + payload).
    pub total_length: usize,
    /// False when the declared payload extends past the buffer end.
    pub complete: bool,
}

/// Scans a buffer of concatenated frames without throwing on a truncated
/// final frame (it is reported with `complete = false`).
pub fn scan_frames(bytes: &[u8], options: &ScribeFramingOptions) -> Vec<ScribeFrameInfo> {
    let mut frames = Vec::new();
    let mut offset = 0usize;
    let header = options.length_prefix.header_size();
    let mut index = 0usize;
    loop {
        if offset >= bytes.len() {
            break;
        }
        if offset + header > bytes.len() {
            frames.push(ScribeFrameInfo {
                index,
                offset,
                payload_length: 0,
                payload_offset: offset,
                total_length: bytes.len() - offset,
                complete: false,
            });
            break;
        }
        let declared: usize = match (options.length_prefix, options.endian) {
            (ScribeFrameLengthPrefix::U8, _) => bytes[offset] as usize,
            (ScribeFrameLengthPrefix::U16, Endian::Little) => {
                u16::from_le_bytes([bytes[offset], bytes[offset + 1]]) as usize
            }
            (ScribeFrameLengthPrefix::U16, Endian::Big) => {
                u16::from_be_bytes([bytes[offset], bytes[offset + 1]]) as usize
            }
            (ScribeFrameLengthPrefix::U32, Endian::Little) => {
                u32::from_le_bytes([bytes[offset], bytes[offset + 1], bytes[offset + 2], bytes[offset + 3]]) as usize
            }
            (ScribeFrameLengthPrefix::U32, Endian::Big) => {
                u32::from_be_bytes([bytes[offset], bytes[offset + 1], bytes[offset + 2], bytes[offset + 3]]) as usize
            }
        };
        let payload_offset = offset + header;
        let complete = payload_offset + declared <= bytes.len();
        frames.push(ScribeFrameInfo {
            index,
            offset,
            payload_length: declared,
            payload_offset,
            total_length: header + declared,
            complete,
        });
        if !complete {
            break;
        }
        offset = payload_offset + declared;
        index += 1;
    }
    frames
}

// ---------------------------------------------------------------------------
// Tagged envelopes (WIRE-SPEC §14): strictly increasing u32 tag, u32 length
// (both little-endian), payload. Tag 0 is reserved.
// ---------------------------------------------------------------------------

/// Options for tagged-envelope writing.
#[derive(Debug, Clone, Default)]
pub struct TaggedOptions {
    /// Tags that must never be written (writing one throws) and are rejected
    /// when known on read.
    pub reserved_tags: Vec<u32>,
    /// Maximum message length accepted on read (0 = default 1,000,000).
    pub max_message_length: usize,
}

/// One preserved tagged field (unknown-field preservation API).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScribeTaggedField {
    /// The field tag.
    pub tag: u32,
    /// The raw field payload.
    pub payload: Vec<u8>,
}

fn tagged_writer(fields: &[(u32, &[u8])], reserved: &[u32], sort: bool, what: &str) -> Result<Vec<u8>> {
    let mut sorted: Vec<(u32, &[u8])> = fields.to_vec();
    if sort {
        sorted.sort_by_key(|(t, _)| *t);
    }
    let mut writer = WireWriter::new();
    let mut prev: Option<u32> = None;
    for (tag, payload) in &sorted {
        if *tag == 0 {
            return Err(ScribeError::format(format!(
                "Tagged {what} uses reserved tag 0; tags are 1-based."
            )));
        }
        if reserved.contains(tag) {
            return Err(ScribeError::format(format!(
                "Tagged {what} uses reserved tag {tag}."
            )));
        }
        if let Some(p) = prev {
            if *tag <= p {
                return Err(ScribeError::format(format!(
                    "Tagged fields must be strictly increasing by tag (got {p} then {tag})."
                )));
            }
        }
        writer.write_u32(*tag, Endian::Little);
        writer.write_u32(payload.len() as u32, Endian::Little);
        writer.write_bytes(payload);
        prev = Some(*tag);
    }
    Ok(writer.into_bytes())
}

/// Writes a tagged envelope from `(tag, payload)` pairs (sorted ascending;
/// duplicate/non-increasing tags throw). Tag 0 is reserved.
pub fn write_tagged(fields: &[(u32, &[u8])]) -> Result<Vec<u8>> {
    tagged_writer(fields, &[], true, "envelope")
}

/// Writes a tagged envelope with reserved-tag enforcement.
pub fn write_tagged_with_options(fields: &[(u32, &[u8])], options: &TaggedOptions) -> Result<Vec<u8>> {
    tagged_writer(fields, &options.reserved_tags, true, "envelope")
}

/// Reads all fields of a tagged envelope in wire order, validating strictly
/// increasing tags, reserved tag 0, and the length cap.
pub fn read_all_fields(bytes: &[u8], options: &TaggedOptions) -> Result<Vec<ScribeTaggedField>> {
    let cap = if options.max_message_length == 0 { DEFAULT_MAX_ARRAY_LENGTH } else { options.max_message_length };
    if bytes.len() > cap {
        return Err(ScribeError::format(format!(
            "Tagged envelope of {} byte(s) exceeds the maximum message length {cap}.",
            bytes.len()
        )));
    }
    let mut reader = WireReader::with_cap(bytes, cap);
    let mut fields = Vec::new();
    let mut prev: Option<u32> = None;
    while !reader.at_end() {
        let tag = reader.read_u32(Endian::Little)?;
        let len = reader.read_u32(Endian::Little)? as usize;
        if tag == 0 {
            return Err(ScribeError::format("Tagged envelope uses reserved tag 0; tags are 1-based."));
        }
        if options.reserved_tags.contains(&tag) {
            return Err(ScribeError::format(format!("Tagged envelope uses reserved tag {tag}.")));
        }
        if let Some(p) = prev {
            if tag <= p {
                return Err(ScribeError::format(format!(
                    "Tagged fields must be strictly increasing by tag (got {p} then {tag})."
                )));
            }
        }
        let payload = reader.read_bytes(len)?;
        fields.push(ScribeTaggedField { tag, payload });
        prev = Some(tag);
    }
    Ok(fields)
}

/// Writes preserved fields back (unknown-field preservation round-trip).
/// Fields are written in the order given and must be strictly increasing.
pub fn write_all_fields(fields: &[ScribeTaggedField], options: &TaggedOptions) -> Result<Vec<u8>> {
    let pairs: Vec<(u32, &[u8])> = fields.iter().map(|f| (f.tag, f.payload.as_slice())).collect();
    tagged_writer(&pairs, &options.reserved_tags, false, "envelope")
}

/// Information about one scanned tagged field ([`scan_tagged_fields`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScribeTaggedFieldInfo {
    /// The field tag.
    pub tag: u32,
    /// Byte offset of the field header.
    pub offset: usize,
    /// Declared payload length.
    pub payload_length: usize,
    /// Offset of the payload.
    pub payload_offset: usize,
    /// False when truncated or out of order.
    pub complete: bool,
}

/// Scans a tagged envelope without throwing; truncated/out-of-order fields
/// are flagged `complete = false`.
pub fn scan_tagged_fields(bytes: &[u8]) -> Vec<ScribeTaggedFieldInfo> {
    let mut fields = Vec::new();
    let mut offset = 0usize;
    let mut prev: Option<u32> = None;
    while offset + 8 <= bytes.len() {
        let tag = u32::from_le_bytes([bytes[offset], bytes[offset + 1], bytes[offset + 2], bytes[offset + 3]]);
        let len = u32::from_le_bytes([bytes[offset + 4], bytes[offset + 5], bytes[offset + 6], bytes[offset + 7]]) as usize;
        let payload_offset = offset + 8;
        let in_order = prev.map(|p| tag > p).unwrap_or(true);
        let complete = in_order && tag != 0 && payload_offset + len <= bytes.len();
        fields.push(ScribeTaggedFieldInfo {
            tag,
            offset,
            payload_length: len,
            payload_offset,
            complete,
        });
        if !complete {
            break;
        }
        prev = Some(tag);
        offset = payload_offset + len;
    }
    if offset < bytes.len() && (fields.is_empty() || fields.last().map(|f| f.complete).unwrap_or(false)) {
        // Trailing partial header.
        fields.push(ScribeTaggedFieldInfo {
            tag: 0,
            offset,
            payload_length: 0,
            payload_offset: offset,
            complete: false,
        });
    }
    fields
}
