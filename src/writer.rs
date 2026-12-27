//! Append-only wire writer: every primitive of the wire format (WIRE-SPEC §2)
//! plus length-prefixed strings/blobs. Multi-byte methods take an explicit
//! [`Endian`]; the `*_le`/`*_be`/`*_native` convenience forms mirror the other
//! ports' method families.

use crate::decimal::ScribeDecimal;
use crate::errors::*;
use crate::float16;
use crate::guid::ScribeGuid;
use crate::text;
use crate::types::{Endian, ScribeLengthPrefix, ScribeTextEncoding};

/// An append-only byte sink.
#[derive(Debug, Default)]
pub struct WireWriter {
    buf: Vec<u8>,
}

impl WireWriter {
    /// An empty writer.
    pub fn new() -> Self {
        WireWriter { buf: Vec::new() }
    }

    /// A writer pre-sized for `capacity` bytes.
    pub fn with_capacity(capacity: usize) -> Self {
        WireWriter { buf: Vec::with_capacity(capacity) }
    }

    /// Current byte count.
    pub fn position(&self) -> usize {
        self.buf.len()
    }

    /// Whether nothing has been written.
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    /// The written bytes.
    pub fn as_bytes(&self) -> &[u8] {
        &self.buf
    }

    /// The written bytes as an owned vector.
    pub fn to_bytes(&self) -> Vec<u8> {
        self.buf.clone()
    }

    /// Consumes the writer, returning the bytes.
    pub fn into_bytes(self) -> Vec<u8> {
        self.buf
    }

    /// Raw access to the buffer (used by the mutable stream layer).
    pub fn buffer_mut(&mut self) -> &mut Vec<u8> {
        &mut self.buf
    }

    /// Resets to empty (capacity retained).
    pub fn clear(&mut self) {
        self.buf.clear();
    }

    /// Appends raw bytes.
    pub fn write_bytes(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// Appends a single byte.
    pub fn write_u8(&mut self, v: u8) {
        self.buf.push(v);
    }

    /// Appends a single signed byte.
    pub fn write_i8(&mut self, v: i8) {
        self.buf.push(v as u8);
    }

    /// Appends a boolean (0x01/0x00).
    pub fn write_bool(&mut self, v: bool) {
        self.buf.push(if v { 1 } else { 0 });
    }

    fn push_u16(&mut self, v: u16, e: Endian) {
        match e {
            Endian::Little => self.buf.extend_from_slice(&v.to_le_bytes()),
            Endian::Big => self.buf.extend_from_slice(&v.to_be_bytes()),
        }
    }
    fn push_u32(&mut self, v: u32, e: Endian) {
        match e {
            Endian::Little => self.buf.extend_from_slice(&v.to_le_bytes()),
            Endian::Big => self.buf.extend_from_slice(&v.to_be_bytes()),
        }
    }
    fn push_u64(&mut self, v: u64, e: Endian) {
        match e {
            Endian::Little => self.buf.extend_from_slice(&v.to_le_bytes()),
            Endian::Big => self.buf.extend_from_slice(&v.to_be_bytes()),
        }
    }

    /// 16-bit unsigned in the given byte order.
    pub fn write_u16(&mut self, v: u16, e: Endian) {
        self.push_u16(v, e);
    }
    /// 16-bit signed in the given byte order.
    pub fn write_i16(&mut self, v: i16, e: Endian) {
        self.push_u16(v as u16, e);
    }
    /// 32-bit unsigned in the given byte order.
    pub fn write_u32(&mut self, v: u32, e: Endian) {
        self.push_u32(v, e);
    }
    /// 32-bit signed in the given byte order.
    pub fn write_i32(&mut self, v: i32, e: Endian) {
        self.push_u32(v as u32, e);
    }
    /// 64-bit unsigned in the given byte order.
    pub fn write_u64(&mut self, v: u64, e: Endian) {
        self.push_u64(v, e);
    }
    /// 64-bit signed in the given byte order.
    pub fn write_i64(&mut self, v: i64, e: Endian) {
        self.push_u64(v as u64, e);
    }
    /// IEEE binary32 in the given byte order.
    pub fn write_f32(&mut self, v: f32, e: Endian) {
        self.push_u32(v.to_bits(), e);
    }
    /// IEEE binary64 in the given byte order.
    pub fn write_f64(&mut self, v: f64, e: Endian) {
        self.push_u64(v.to_bits(), e);
    }
    /// IEEE binary16 in the given byte order.
    pub fn write_f16(&mut self, v: f32, e: Endian) {
        self.push_u16(float16::f32_to_f16_bits(v), e);
    }
    /// Binary16 from raw bits in the given byte order.
    pub fn write_f16_bits(&mut self, bits: u16, e: Endian) {
        self.push_u16(bits, e);
    }
    /// A UTF-16 code unit (char) in the given byte order.
    pub fn write_char(&mut self, v: char, e: Endian) {
        self.push_u16(v as u32 as u16, e);
    }

    /// 16-bit unsigned in host byte order.
    pub fn write_u16_native(&mut self, v: u16) {
        self.push_u16(v, crate::types::host_endian());
    }
    /// 32-bit unsigned in host byte order.
    pub fn write_u32_native(&mut self, v: u32) {
        self.push_u32(v, crate::types::host_endian());
    }
    /// 64-bit unsigned in host byte order.
    pub fn write_u64_native(&mut self, v: u64) {
        self.push_u64(v, crate::types::host_endian());
    }
    /// 32-bit signed in host byte order.
    pub fn write_i32_native(&mut self, v: i32) {
        self.push_u32(v as u32, crate::types::host_endian());
    }
    /// 64-bit signed in host byte order.
    pub fn write_i64_native(&mut self, v: i64) {
        self.push_u64(v as u64, crate::types::host_endian());
    }

    /// Unsigned 24-bit (low three bytes in the member endian).
    pub fn write_uint24(&mut self, v: u32, e: Endian) {
        let b = v.to_le_bytes(); // [b0,b1,b2,b3]
        match e {
            Endian::Little => self.buf.extend_from_slice(&b[..3]),
            Endian::Big => self.buf.extend_from_slice(&[b[2], b[1], b[0]]),
        }
    }

    /// Signed 24-bit two's complement.
    pub fn write_int24(&mut self, v: i32, e: Endian) {
        self.write_uint24(v as u32, e);
    }

    /// Unsigned 48-bit.
    pub fn write_uint48(&mut self, v: u64, e: Endian) {
        let bytes = match e {
            Endian::Little => v.to_le_bytes(),
            Endian::Big => v.to_be_bytes(),
        };
        match e {
            Endian::Little => self.buf.extend_from_slice(&bytes[..6]),
            Endian::Big => self.buf.extend_from_slice(&bytes[2..]),
        }
    }

    /// Signed 48-bit two's complement.
    pub fn write_int48(&mut self, v: i64, e: Endian) {
        self.write_uint48(v as u64, e);
    }

    /// 7-bit-group variable-length unsigned 32-bit.
    pub fn write_var_uint32(&mut self, mut v: u32) {
        loop {
            if v < 0x80 {
                self.buf.push(v as u8);
                return;
            }
            self.buf.push((v as u8 & 0x7F) | 0x80);
            v >>= 7;
        }
    }

    /// 7-bit-group variable-length unsigned 64-bit.
    pub fn write_var_uint64(&mut self, mut v: u64) {
        loop {
            if v < 0x80 {
                self.buf.push(v as u8);
                return;
            }
            self.buf.push((v as u8 & 0x7F) | 0x80);
            v >>= 7;
        }
    }

    /// .NET 7-bit-encoded signed 32-bit (varint of the two's-complement bits).
    pub fn write_var_int32(&mut self, v: i32) {
        self.write_var_uint32(v as u32);
    }

    /// .NET 7-bit-encoded signed 64-bit.
    pub fn write_var_int64(&mut self, v: i64) {
        self.write_var_uint64(v as u64);
    }

    /// Writes a length prefix for `len` in the given framing/endian.
    pub fn write_length_prefix(&mut self, len: usize, prefix: ScribeLengthPrefix, e: Endian) -> Result<()> {
        match prefix {
            ScribeLengthPrefix::VarUInt32 => self.write_var_uint32(len as u32),
            ScribeLengthPrefix::U8 => {
                if len > u8::MAX as usize {
                    return Err(ScribeError::format(format!(
                        "Length {len} exceeds the maximum of 255 for a U8 length prefix."
                    )));
                }
                self.buf.push(len as u8);
            }
            ScribeLengthPrefix::U16 => {
                if len > u16::MAX as usize {
                    return Err(ScribeError::format(format!(
                        "Length {len} exceeds the maximum of 65535 for a U16 length prefix."
                    )));
                }
                self.push_u16(len as u16, e);
            }
            ScribeLengthPrefix::U32 => self.push_u32(len as u32, e),
            ScribeLengthPrefix::None => {}
        }
        Ok(())
    }

    /// GUID in .NET wire byte order.
    pub fn write_guid(&mut self, v: &ScribeGuid) {
        self.buf.extend_from_slice(v.as_bytes());
    }

    /// .NET decimal (lo, mid, hi, flags — always little-endian words).
    pub fn write_decimal(&mut self, v: &ScribeDecimal) {
        let (lo, mid, hi, flags) = v.to_bits();
        self.push_u32(lo, Endian::Little);
        self.push_u32(mid, Endian::Little);
        self.push_u32(hi, Endian::Little);
        self.push_u32(flags, Endian::Little);
    }

    /// DateTime ticks (int64) in the given byte order.
    pub fn write_datetime_ticks(&mut self, ticks: i64, e: Endian) {
        self.push_u64(ticks as u64, e);
    }

    /// DateTimeOffset: clock ticks (int64) then offset minutes (int16),
    /// both in the given byte order.
    pub fn write_datetime_offset(&mut self, dto: &crate::times::ScribeDateTimeOffset, e: Endian) {
        self.push_u64(dto.clock_ticks() as u64, e);
        self.push_u16(dto.offset_minutes as u16, e);
    }

    /// Writes `count` zero bytes of padding.
    pub fn write_padding(&mut self, count: usize) {
        self.buf.extend(std::iter::repeat(0u8).take(count));
    }

    /// Encodes and writes a prefixed string.
    pub fn write_string(&mut self, s: &str, encoding: ScribeTextEncoding, prefix: ScribeLengthPrefix, e: Endian) -> Result<()> {
        let payload = text::encode_string(s, encoding, e);
        self.write_length_prefix(payload.len(), prefix, e)?;
        self.buf.extend_from_slice(&payload);
        Ok(())
    }

    /// Writes a prefixed byte blob.
    pub fn write_blob(&mut self, bytes: &[u8], prefix: ScribeLengthPrefix, e: Endian) -> Result<()> {
        self.write_length_prefix(bytes.len(), prefix, e)?;
        self.buf.extend_from_slice(bytes);
        Ok(())
    }

    /// UTF-8 string with a U8 length prefix (cap 255).
    pub fn write_string_u8(&mut self, s: &str) -> Result<()> {
        let payload = s.as_bytes();
        if payload.len() > 255 {
            return Err(ScribeError::format(format!(
                "UTF-8 payload is {} bytes, exceeds U8 max 255.",
                payload.len()
            )));
        }
        self.buf.push(payload.len() as u8);
        self.buf.extend_from_slice(payload);
        Ok(())
    }

    /// UTF-8 string with a U16-LE length prefix.
    pub fn write_string_u16(&mut self, s: &str) -> Result<()> {
        let payload = s.as_bytes();
        if payload.len() > u16::MAX as usize {
            return Err(ScribeError::format(format!(
                "UTF-8 payload is {} bytes, exceeds U16 max.",
                payload.len()
            )));
        }
        self.push_u16(payload.len() as u16, Endian::Little);
        self.buf.extend_from_slice(payload);
        Ok(())
    }

    /// UTF-8 string with a U32-LE length prefix.
    pub fn write_string_u32(&mut self, s: &str) -> Result<()> {
        let payload = s.as_bytes();
        self.push_u32(payload.len() as u32, Endian::Little);
        self.buf.extend_from_slice(payload);
        Ok(())
    }

    /// CRC-32 (IEEE) over everything written so far.
    pub fn crc32(&self) -> u32 {
        crate::crc32::crc32(&self.buf)
    }

    /// CRC-32C (Castagnoli) over everything written so far.
    pub fn crc32c(&self) -> u32 {
        crate::crc32::crc32c(&self.buf)
    }
}
