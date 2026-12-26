//! Memory-chunk partitioning (mirrors .NET `MemoryPartitioner`).
//!
//! Chunks are zero-copy *views* in .NET; Rust slices borrow the source
//! buffer, so [`generate_chunks`] returns `&[u8]` views with the source's
//! lifetime.

use crate::errors::*;

/// One chunk view plus its cursor (the .NET `MemoryChunk` analogue).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryChunk<'a> {
    /// The chunk bytes.
    pub data: &'a [u8],
    /// Starting offset of this chunk within the source buffer.
    pub position: usize,
}

impl<'a> MemoryChunk<'a> {
    /// A chunk over `data` with the cursor at 0.
    pub fn new(data: &'a [u8]) -> MemoryChunk<'a> {
        MemoryChunk { data, position: 0 }
    }

    /// The chunk bytes (`position` is the source offset, not a cursor).
    pub fn remaining(&self) -> &'a [u8] {
        self.data
    }
}

/// Splits `source` into `chunk_size`-byte views (the last may be short;
/// an empty source yields one empty chunk, like .NET).
pub fn generate_chunks<'a>(chunk_size: usize, source: &'a [u8]) -> Result<Vec<MemoryChunk<'a>>> {
    if chunk_size == 0 {
        return Err(ScribeError::format("Chunk size must be greater than zero."));
    }
    if source.is_empty() {
        return Ok(vec![MemoryChunk { data: &[], position: 0 }]);
    }
    let mut offset = 0usize;
    Ok(source
        .chunks(chunk_size)
        .map(|c| {
            let chunk = MemoryChunk { data: c, position: offset };
            offset += c.len();
            chunk
        })
        .collect())
}

/// Splits a byte stream (iterator of chunks) into `chunk_size`-byte owned
/// chunks, regrouping across producer boundaries.
pub fn generate_chunks_from<'a, I>(chunk_size: usize, source: I) -> Result<Vec<Vec<u8>>>
where
    I: Iterator<Item = &'a [u8]>,
{
    if chunk_size == 0 {
        return Err(ScribeError::format("Chunk size must be greater than zero."));
    }
    let mut pending: Vec<u8> = Vec::new();
    let mut out: Vec<Vec<u8>> = Vec::new();
    for piece in source {
        pending.extend_from_slice(piece);
        while pending.len() >= chunk_size {
            out.push(pending.drain(..chunk_size).collect());
        }
    }
    if !pending.is_empty() || out.is_empty() {
        out.push(pending);
    }
    Ok(out)
}
