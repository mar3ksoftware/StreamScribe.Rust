//! Sequential wire reader over an owned byte buffer (the input is copied on
//! construction; see `WireReader::new` / `WireReader::from_vec`).

use crate::decimal::ScribeDecimal;
use crate::errors::*;
use crate::float16;
use crate::guid::ScribeGuid;
use crate::text;
use crate::times::ScribeDateTimeOffset;
use crate::types::{Endian, ScribeLengthPrefix, ScribeTextEncoding};

/// A forward-only cursor over a byte buffer with a maximum-length cap.
#[derive(Debug)]
pub struct WireReader {
    bytes: Vec<u8>,
    pos: usize,
    max_array_length: usize,
}

impl Default for WireReader {
    fn default() -> Self {
        WireReader { bytes: Vec::new(), pos: 0, max_array_length: DEFAULT_MAX_ARRAY_LENGTH }
    }
}

impl WireReader {
    /// A reader over a copy of `bytes` with the default cap.
    pub fn new(bytes: &[u8]) -> Self {
        WireReader { bytes: bytes.to_vec(), pos: 0, max_array_length: DEFAULT_MAX_ARRAY_LENGTH }
    }

    /// A reader taking ownership of `bytes` with the default cap.
    pub fn from_vec(bytes: Vec<u8>) -> Self {
        WireReader { bytes, pos: 0, max_array_length: DEFAULT_MAX_ARRAY_LENGTH }
    }

    /// A reader over a copy of `bytes` with an explicit cap.
    pub fn with_cap(bytes: &[u8], max_array_length: usize) -> Self {
        WireReader { bytes: bytes.to_vec(), pos: 0, max_array_length }
    }

    /// Sets the maximum-length cap for prefixed reads.
    pub fn set_max_array_length(&mut self, cap: usize) {
        self.max_array_length = cap;
    }

    /// The current cap.
    pub fn max_array_length(&self) -> usize {
        self.max_array_length
    }

    /// Current read position.
    pub fn position(&self) -> usize {
        self.pos
    }

    /// Absolute cursor set.
    pub fn set_position(&mut self, pos: usize) -> Result<()> {
        if pos > self.bytes.len() {
            return Err(ScribeError::PointerOverflow(format!(
                "Index {pos} is outside the stream (length {}).",
                self.bytes.len()
            )));
        }
        self.pos = pos;
        Ok(())
    }

    /// Relative cursor move (negative moves backward).
    pub fn move_by(&mut self, delta: isize) -> Result<()> {
        let next = self.pos as isize + delta;
        if next < 0 || next as usize > self.bytes.len() {
            return Err(ScribeError::PointerOverflow(format!(
                "Index {} is outside the stream (length {}).",
                next,
                self.bytes.len()
            )));
        }
        self.pos = next as usize;
        Ok(())
    }

    /// Total input length.
    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    /// Whether the input is empty.
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    /// Bytes not yet consumed.
    pub fn remaining(&self) -> usize {
        self.bytes.len() - self.pos
    }

    /// True at end of input.
    pub fn at_end(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    /// The whole input (including already-consumed bytes).
    pub fn to_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Unconsumed input.
    pub fn remaining_bytes(&self) -> &[u8] {
        &self.bytes[self.pos..]
    }

    /// Byte at an absolute index.
    pub fn byte_at(&self, index: usize) -> Result<u8> {
        self.bytes.get(index).copied().ok_or_else(|| {
            ScribeError::TruncatedInput(format!(
                "Index {index} is outside the stream (length {}).",
                self.bytes.len()
            ))
        })
    }

    fn need(&self, count: usize) -> Result<()> {
        if self.pos + count > self.bytes.len() {
            return Err(ScribeError::TruncatedInput(format!(
                "Cannot read {count} bytes at position {} (got {}).",
                self.pos,
                self.bytes.len().saturating_sub(self.pos)
            )));
        }
        Ok(())
    }

    /// Reads `count` bytes (fresh copy).
    pub fn read_bytes(&mut self, count: usize) -> Result<Vec<u8>> {
        self.need(count)?;
        let out = self.bytes[self.pos..self.pos + count].to_vec();
        self.pos += count;
        Ok(out)
    }

    /// Reads `count` bytes; returns `None` (cursor unchanged) if short.
    pub fn try_read_bytes(&mut self, count: usize) -> Option<Vec<u8>> {
        if self.pos + count > self.bytes.len() {
            return None;
        }
        let out = self.bytes[self.pos..self.pos + count].to_vec();
        self.pos += count;
        Some(out)
    }

    /// Reads exactly `len` bytes into `dest`; truncated error mirrors .NET.
    pub fn read_exactly_into(&mut self, dest: &mut [u8]) -> Result<()> {
        let got = self.remaining().min(dest.len());
        if got < dest.len() {
            return Err(ScribeError::TruncatedInput(format!(
                "Cannot read {} bytes at position {} (got {}).",
                dest.len(),
                self.pos,
                got
            )));
        }
        dest.copy_from_slice(&self.bytes[self.pos..self.pos + dest.len()]);
        self.pos += dest.len();
        Ok(())
    }

    /// Skips bytes without copying.
    pub fn skip(&mut self, count: usize) -> Result<()> {
        self.need(count)?;
        self.pos += count;
        Ok(())
    }

    /// Aligns the cursor up to a multiple of `alignment` (from buffer start).
    pub fn align(&mut self, alignment: usize) {
        if alignment == 0 {
            return;
        }
        let rem = self.pos % alignment;
        if rem != 0 {
            self.pos = (self.pos + (alignment - rem)).min(self.bytes.len());
        }
    }

    /// Reads one byte.
    pub fn read_u8(&mut self) -> Result<u8> {
        self.need(1)?;
        let v = self.bytes[self.pos];
        self.pos += 1;
        Ok(v)
    }

    /// Reads one signed byte.
    pub fn read_i8(&mut self) -> Result<i8> {
        Ok(self.read_u8()? as i8)
    }

    /// Reads one byte; returns `None` at end of input.
    pub fn try_read_u8(&mut self) -> Option<u8> {
        if self.pos >= self.bytes.len() {
            return None;
        }
        let v = self.bytes[self.pos];
        self.pos += 1;
        Some(v)
    }

    /// Reads a boolean byte (nonzero = true).
    pub fn read_bool(&mut self) -> Result<bool> {
        Ok(self.read_u8()? != 0)
    }

    fn take_u16(&mut self, e: Endian) -> Result<u16> {
        self.need(2)?;
        let b = [self.bytes[self.pos], self.bytes[self.pos + 1]];
        self.pos += 2;
        Ok(match e {
            Endian::Little => u16::from_le_bytes(b),
            Endian::Big => u16::from_be_bytes(b),
        })
    }
    fn take_u32(&mut self, e: Endian) -> Result<u32> {
        self.need(4)?;
        let b = [
            self.bytes[self.pos],
            self.bytes[self.pos + 1],
            self.bytes[self.pos + 2],
            self.bytes[self.pos + 3],
        ];
        self.pos += 4;
        Ok(match e {
            Endian::Little => u32::from_le_bytes(b),
            Endian::Big => u32::from_be_bytes(b),
        })
    }
    fn take_u64(&mut self, e: Endian) -> Result<u64> {
        self.need(8)?;
        let mut b = [0u8; 8];
        b.copy_from_slice(&self.bytes[self.pos..self.pos + 8]);
        self.pos += 8;
        Ok(match e {
            Endian::Little => u64::from_le_bytes(b),
            Endian::Big => u64::from_be_bytes(b),
        })
    }

    /// 16-bit unsigned.
    pub fn read_u16(&mut self, e: Endian) -> Result<u16> {
        self.take_u16(e)
    }
    /// 16-bit signed.
    pub fn read_i16(&mut self, e: Endian) -> Result<i16> {
        Ok(self.take_u16(e)? as i16)
    }
    /// 32-bit unsigned.
    pub fn read_u32(&mut self, e: Endian) -> Result<u32> {
        self.take_u32(e)
    }
    /// 32-bit signed.
    pub fn read_i32(&mut self, e: Endian) -> Result<i32> {
        Ok(self.take_u32(e)? as i32)
    }
    /// 64-bit unsigned.
    pub fn read_u64(&mut self, e: Endian) -> Result<u64> {
        self.take_u64(e)
    }
    /// 64-bit signed.
    pub fn read_i64(&mut self, e: Endian) -> Result<i64> {
        Ok(self.take_u64(e)? as i64)
    }
    /// IEEE binary32.
    pub fn read_f32(&mut self, e: Endian) -> Result<f32> {
        Ok(f32::from_bits(self.take_u32(e)?))
    }
    /// IEEE binary64.
    pub fn read_f64(&mut self, e: Endian) -> Result<f64> {
        Ok(f64::from_bits(self.take_u64(e)?))
    }
    /// IEEE binary16 as f32.
    pub fn read_f16(&mut self, e: Endian) -> Result<f32> {
        Ok(float16::f16_bits_to_f32(self.take_u16(e)?))
    }
    /// IEEE binary16 raw bits.
    pub fn read_f16_bits(&mut self, e: Endian) -> Result<u16> {
        self.take_u16(e)
    }
    /// A UTF-16 code unit as char (lone surrogates become U+FFFD).
    pub fn read_char(&mut self, e: Endian) -> Result<char> {
        let u = self.take_u16(e)?;
        Ok(char::from_u32(u as u32).unwrap_or('\u{FFFD}'))
    }

    /// 16-bit unsigned, host byte order.
    pub fn read_u16_native(&mut self) -> Result<u16> {
        self.take_u16(crate::types::host_endian())
    }
    /// 32-bit unsigned, host byte order.
    pub fn read_u32_native(&mut self) -> Result<u32> {
        self.take_u32(crate::types::host_endian())
    }
    /// 64-bit unsigned, host byte order.
    pub fn read_u64_native(&mut self) -> Result<u64> {
        self.take_u64(crate::types::host_endian())
    }
    /// 32-bit signed, host byte order.
    pub fn read_i32_native(&mut self) -> Result<i32> {
        Ok(self.take_u32(crate::types::host_endian())? as i32)
    }
    /// 64-bit signed, host byte order.
    pub fn read_i64_native(&mut self) -> Result<i64> {
        Ok(self.take_u64(crate::types::host_endian())? as i64)
    }

    /// Unsigned 24-bit.
    pub fn read_uint24(&mut self, e: Endian) -> Result<u32> {
        self.need(3)?;
        let b = [
            self.bytes[self.pos],
            self.bytes[self.pos + 1],
            self.bytes[self.pos + 2],
        ];
        self.pos += 3;
        Ok(match e {
            Endian::Little => b[0] as u32 | (b[1] as u32) << 8 | (b[2] as u32) << 16,
            Endian::Big => (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32,
        })
    }
    /// Signed 24-bit (sign-extended).
    pub fn read_int24(&mut self, e: Endian) -> Result<i32> {
        let v = self.read_uint24(e)?;
        Ok(if v & 0x0080_0000 != 0 { v as i32 - 0x0100_0000 } else { v as i32 })
    }
    /// Unsigned 48-bit.
    pub fn read_uint48(&mut self, e: Endian) -> Result<u64> {
        self.need(6)?;
        let raw: Vec<u8> = self.bytes[self.pos..self.pos + 6].to_vec();
        self.pos += 6;
        let mut v: u64 = 0;
        match e {
            Endian::Little => {
                for (i, b) in raw.iter().enumerate() {
                    v |= (*b as u64) << (8 * i);
                }
            }
            Endian::Big => {
                for b in &raw {
                    v = (v << 8) | *b as u64;
                }
            }
        }
        Ok(v)
    }
    /// Signed 48-bit (sign-extended).
    pub fn read_int48(&mut self, e: Endian) -> Result<i64> {
        let v = self.read_uint48(e)?;
        Ok(if v & 0x0000_8000_0000_0000 != 0 {
            v as i64 - 0x0001_0000_0000_0000
        } else {
            v as i64
        })
    }

    /// 7-bit-group variable-length unsigned 32-bit.
    pub fn read_var_uint32(&mut self) -> Result<u32> {
        let mut result: u32 = 0;
        let mut shift = 0u32;
        loop {
            let b = self.read_u8()?;
            if shift >= 35 {
                return Err(ScribeError::format("Variable-length value is too long."));
            }
            result |= ((b & 0x7F) as u32) << shift;
            if b & 0x80 == 0 {
                return Ok(result);
            }
            shift += 7;
        }
    }

    /// 7-bit-group variable-length unsigned 64-bit.
    pub fn read_var_uint64(&mut self) -> Result<u64> {
        let mut result: u64 = 0;
        let mut shift = 0u32;
        loop {
            let b = self.read_u8()?;
            if shift >= 70 {
                return Err(ScribeError::format("Variable-length value is too long."));
            }
            if shift == 63 {
                result |= ((b & 0x7F) as u64) << shift;
                // bits above 63 are discarded like .NET's unchecked shift
            } else if shift < 64 {
                result |= ((b & 0x7F) as u64) << shift;
            }
            if b & 0x80 == 0 {
                return Ok(result);
            }
            shift += 7;
        }
    }

    /// .NET 7-bit-encoded signed 32-bit.
    pub fn read_var_int32(&mut self) -> Result<i32> {
        Ok(self.read_var_uint32()? as i32)
    }
    /// .NET 7-bit-encoded signed 64-bit.
    pub fn read_var_int64(&mut self) -> Result<i64> {
        Ok(self.read_var_uint64()? as i64)
    }

    /// Reads a length prefix (cap-checked against `max_array_length`).
    pub fn read_length_prefix(&mut self, prefix: ScribeLengthPrefix, e: Endian) -> Result<usize> {
        let v: u64 = match prefix {
            ScribeLengthPrefix::VarUInt32 => self.read_var_uint32()? as u64,
            ScribeLengthPrefix::U8 => self.read_u8()? as u64,
            ScribeLengthPrefix::U16 => self.take_u16(e)? as u64,
            ScribeLengthPrefix::U32 => self.take_u32(e)? as u64,
            ScribeLengthPrefix::None => return Ok(self.remaining()),
        };
        if v > self.max_array_length as u64 {
            return Err(ScribeError::format(format!(
                "Length {v} exceeds the maximum of {} (MaxArrayLength).",
                self.max_array_length
            )));
        }
        Ok(v as usize)
    }

    /// GUID in .NET wire byte order.
    pub fn read_guid(&mut self) -> Result<ScribeGuid> {
        let b = self.read_bytes(16)?;
        let mut arr = [0u8; 16];
        arr.copy_from_slice(&b);
        Ok(ScribeGuid(arr))
    }

    /// .NET decimal (four little-endian words).
    pub fn read_decimal(&mut self) -> Result<ScribeDecimal> {
        let lo = self.take_u32(Endian::Little)?;
        let mid = self.take_u32(Endian::Little)?;
        let hi = self.take_u32(Endian::Little)?;
        let flags = self.take_u32(Endian::Little)?;
        Ok(ScribeDecimal::from_bits(lo, mid, hi, flags))
    }

    /// DateTime ticks (int64).
    pub fn read_datetime_ticks(&mut self, e: Endian) -> Result<i64> {
        self.read_i64(e)
    }

    /// DateTimeOffset: clock ticks + offset minutes.
    pub fn read_datetime_offset(&mut self, e: Endian) -> Result<ScribeDateTimeOffset> {
        let clock = self.take_u64(e)? as i64;
        let offset = self.take_u16(e)? as i16;
        Ok(ScribeDateTimeOffset::from_clock(clock, offset))
    }

    /// Reads a prefixed string.
    pub fn read_string(&mut self, encoding: ScribeTextEncoding, prefix: ScribeLengthPrefix, e: Endian) -> Result<String> {
        let len = self.read_length_prefix(prefix, e)?;
        let payload = self.read_bytes(len)?;
        text::decode_string(&payload, encoding, e)
    }

    /// Reads a prefixed blob.
    pub fn read_blob(&mut self, prefix: ScribeLengthPrefix, e: Endian) -> Result<Vec<u8>> {
        let len = self.read_length_prefix(prefix, e)?;
        self.read_bytes(len)
    }

    /// UTF-8 string with a U8 length prefix.
    pub fn read_string_u8(&mut self) -> Result<String> {
        let len = self.read_u8()? as usize;
        let payload = self.read_bytes(len)?;
        text::decode_string(&payload, ScribeTextEncoding::Utf8, Endian::Little)
    }

    /// UTF-8 string with a U16-LE length prefix.
    pub fn read_string_u16(&mut self) -> Result<String> {
        let len = self.take_u16(Endian::Little)? as usize;
        if len > self.max_array_length {
            return Err(ScribeError::format(format!(
                "Length {len} exceeds the maximum of {} (MaxArrayLength).",
                self.max_array_length
            )));
        }
        let payload = self.read_bytes(len)?;
        text::decode_string(&payload, ScribeTextEncoding::Utf8, Endian::Little)
    }

    /// UTF-8 string with a U32-LE length prefix.
    pub fn read_string_u32(&mut self) -> Result<String> {
        let len = self.read_length_prefix(ScribeLengthPrefix::U32, Endian::Little)?;
        let payload = self.read_bytes(len)?;
        text::decode_string(&payload, ScribeTextEncoding::Utf8, Endian::Little)
    }

    /// CRC-32 (IEEE) over the whole input.
    pub fn crc32(&self) -> u32 {
        crate::crc32::crc32(&self.bytes)
    }

    /// CRC-32C (Castagnoli) over the whole input.
    pub fn crc32c(&self) -> u32 {
        crate::crc32::crc32c(&self.bytes)
    }
}
