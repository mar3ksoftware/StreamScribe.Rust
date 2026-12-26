//! LZ4 block codec for the `ScribeLz4Converter` wire form (WIRE-SPEC §11):
//! VarUInt32 original length + VarUInt32 compressed length + raw LZ4 block.
//! An empty payload is two zero prefixes and no block bytes.
//!
//! The decoder implements the full LZ4 block format with bounds checks on
//! every run/offset/output position, mirroring .NET. The encoder is a
//! hash-table match finder producing standard LZ4 blocks (any StreamScribe
//! decoder reads them; byte-identity with the .NET encoder is not required).

use crate::errors::*;

/// Decodes one raw LZ4 block.
pub fn decode_lz4_block(source: &[u8], expected_length: usize, max_output_length: usize) -> Result<Vec<u8>> {
    if expected_length > max_output_length {
        return Err(ScribeError::format(format!(
            "LZ4 original length {expected_length} exceeds the maximum of {max_output_length}."
        )));
    }
    let mut out = vec![0u8; expected_length];
    let mut sp = 0usize;
    let mut op = 0usize;

    fn read_len_ext(source: &[u8], sp: &mut usize) -> Result<usize> {
        let mut sum = 0usize;
        loop {
            if *sp >= source.len() {
                return Err(ScribeError::format("LZ4 block ends inside a length extension."));
            }
            let b = source[*sp];
            *sp += 1;
            sum += b as usize;
            if b != 0xFF {
                return Ok(sum);
            }
        }
    }

    while sp < source.len() {
        let token = source[sp] as usize;
        sp += 1;
        let mut literal_length = token >> 4;
        if literal_length == 0x0F {
            literal_length += read_len_ext(source, &mut sp)?;
        }
        if literal_length > 0 {
            if sp + literal_length > source.len() {
                return Err(ScribeError::format("LZ4 literal run overruns the block."));
            }
            if op + literal_length > out.len() {
                return Err(ScribeError::format("LZ4 literal run overruns the output."));
            }
            out[op..op + literal_length].copy_from_slice(&source[sp..sp + literal_length]);
            sp += literal_length;
            op += literal_length;
        }
        if sp >= source.len() {
            break; // last sequence is literals-only
        }
        if sp + 2 > source.len() {
            return Err(ScribeError::format("LZ4 block ends inside a match offset."));
        }
        let offset = source[sp] as usize | (source[sp + 1] as usize) << 8;
        sp += 2;
        if offset == 0 || offset > op {
            return Err(ScribeError::format(format!(
                "LZ4 match offset {offset} is invalid at output position {op}."
            )));
        }
        let mut match_length = token & 0x0F;
        if match_length == 0x0F {
            match_length += read_len_ext(source, &mut sp)?;
        }
        match_length += 4;
        if op + match_length > out.len() {
            return Err(ScribeError::format("LZ4 match overruns the output."));
        }
        for from in (op - offset..).take(match_length) {
            out[op] = out[from];
            op += 1;
        }
    }
    if op != out.len() {
        return Err(ScribeError::format(format!(
            "LZ4 decoded {op} byte(s), expected {expected_length}."
        )));
    }
    Ok(out)
}

fn read32(source: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([source[at], source[at + 1], source[at + 2], source[at + 3]])
}

fn hash32(v: u32) -> usize {
    (v.wrapping_mul(2654435761) >> (32 - 12)) as usize
}

/// Encodes bytes as an LZ4 block with real match compression (hash-table
/// match finder; matches never extend into the last 5 bytes and never start
/// in the last 12 bytes, per the LZ4 block spec end conditions).
pub fn encode_lz4_block(source: &[u8]) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    let len = source.len();

    fn emit_last_literals(out: &mut Vec<u8>, source: &[u8], from: usize) {
        let literal_length = source.len() - from;
        if literal_length == 0 {
            return;
        }
        if literal_length < 0x0F {
            out.push((literal_length as u8) << 4);
        } else {
            out.push(0xF0);
            let mut rest = literal_length - 0x0F;
            while rest >= 0xFF {
                out.push(0xFF);
                rest -= 0xFF;
            }
            out.push(rest as u8);
        }
        out.extend_from_slice(&source[from..]);
    }

    if len < 13 {
        emit_last_literals(&mut out, source, 0);
        return out;
    }

    const TABLE_SIZE: usize = 1 << 12;
    let mut table = vec![-1i32; TABLE_SIZE];
    let match_limit = len - 5;
    let search_limit = len - 12;
    let mut anchor = 0usize;
    let mut ip = 0usize;
    while ip < search_limit {
        let seq = read32(source, ip);
        let slot = hash32(seq);
        let reference = table[slot];
        table[slot] = ip as i32;
        if reference < 0 || ip - reference as usize >= 65536 || read32(source, reference as usize) != seq {
            ip += 1;
            continue;
        }
        let reference = reference as usize;
        let mut match_length = 4usize;
        while ip + match_length < match_limit && source[reference + match_length] == source[ip + match_length] {
            match_length += 1;
        }
        let literal_length = ip - anchor;
        let match_code = match_length - 4;
        out.push(((literal_length.min(0x0F) as u8) << 4) | (match_code.min(0x0F) as u8));
        if literal_length >= 0x0F {
            let mut rest = literal_length - 0x0F;
            while rest >= 0xFF {
                out.push(0xFF);
                rest -= 0xFF;
            }
            out.push(rest as u8);
        }
        out.extend_from_slice(&source[anchor..ip]);
        let offset = ip - reference;
        out.push((offset & 0xFF) as u8);
        out.push(((offset >> 8) & 0xFF) as u8);
        if match_code >= 0x0F {
            let mut rest = match_code - 0x0F;
            while rest >= 0xFF {
                out.push(0xFF);
                rest -= 0xFF;
            }
            out.push(rest as u8);
        }
        ip += match_length;
        anchor = ip;
        if ip >= 2 && ip - 2 < search_limit {
            table[hash32(read32(source, ip - 2))] = (ip - 2) as i32;
        }
    }
    emit_last_literals(&mut out, source, anchor);
    out
}
