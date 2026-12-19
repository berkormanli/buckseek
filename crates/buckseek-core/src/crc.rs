//! Pure-Rust Castagnoli CRC-32C checksum (polynomial 0x82F63B78).

const POLY: u32 = 0x82F6_3B78;

const fn make_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut crc = i as u32;
        let mut j = 0;
        while j < 8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ POLY;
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

const CRC32C_TABLE: [u32; 256] = make_table();

pub fn crc32c(data: &[u8]) -> u32 {
    crc32c_append(0, data)
}

pub fn crc32c_append(crc: u32, data: &[u8]) -> u32 {
    let mut c = !crc;
    for &b in data {
        let idx = ((c ^ b as u32) & 0xFF) as usize;
        c = (c >> 8) ^ CRC32C_TABLE[idx];
    }
    !c
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_crc32c_check_value() {
        assert_eq!(crc32c(b"123456789"), 0xE306_9283);
    }

    #[test]
    fn test_crc32c_append() {
        let full = crc32c(b"buckseek-block");
        let part = crc32c_append(crc32c(b"buckseek-"), b"block");
        assert_eq!(full, part);
    }
}
