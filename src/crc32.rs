//! CRC-32 (IEEE) and CRC-32C (Castagnoli), table-driven, no dependencies.
//!
//! Check values: CRC32("123456789") = 0xCBF43926, CRC32C("123456789") =
//! 0xE3069283 — the same values the .NET `ScribeCrc32Converter` and the
//! stream-layer `Crc32()`/`Crc32C()` helpers produce.

/// Generates a CRC lookup table for a reflected polynomial at compile time.
const fn make_table(poly: u32) -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut crc = i as u32;
        let mut j = 0;
        while j < 8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ poly;
            } else {
                crc >>= 1;
            }
            j += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
}

const CRC32_TABLE: [u32; 256] = make_table(0xEDB88320);
const CRC32C_TABLE: [u32; 256] = make_table(0x82F63B78);

fn crc_with(table: &[u32; 256], data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in data {
        let idx = ((crc ^ b as u32) & 0xFF) as usize;
        crc = table[idx] ^ (crc >> 8);
    }
    crc ^ 0xFFFF_FFFF
}

/// CRC-32 (IEEE 802.3) of `data`.
pub fn crc32(data: &[u8]) -> u32 {
    crc_with(&CRC32_TABLE, data)
}

/// CRC-32C (Castagnoli) of `data`.
pub fn crc32c(data: &[u8]) -> u32 {
    crc_with(&CRC32C_TABLE, data)
}
