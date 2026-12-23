use crate::{bytes, u16_at, u8_at, Error, Result};

const CHUNK: usize = 4096;

/// Expands one NTFS compression unit to exactly `size` bytes.
pub fn decompress(input: &[u8], size: usize) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(size);
    let mut pos = 0;
    while out.len() < size && pos + 2 <= input.len() {
        let header = u16_at(input, pos)?;
        if header == 0 {
            break;
        }
        let chunk = bytes(input, pos + 2, (header & 0x0fff) as usize + 1)?;
        pos += 2 + chunk.len();
        let start = out.len();
        if header & 0x8000 == 0 {
            out.extend_from_slice(chunk);
        } else {
            expand(chunk, &mut out)?;
        }
        if out.len() - start > CHUNK {
            return Err(Error::Corrupt("compressed chunk is too long"));
        }
        out.resize(start + CHUNK, 0);
    }
    out.resize(size, 0);
    Ok(out)
}

fn expand(chunk: &[u8], out: &mut Vec<u8>) -> Result<()> {
    let start = out.len();
    let mut pos = 0;
    while pos < chunk.len() {
        let flags = chunk[pos];
        pos += 1;
        for bit in 0..8 {
            if pos >= chunk.len() {
                break;
            }
            if flags & (1 << bit) == 0 {
                out.push(u8_at(chunk, pos)?);
                pos += 1;
                continue;
            }
            let token = u16_at(chunk, pos)? as usize;
            pos += 2;
            let written = out.len() - start;
            if written == 0 || written >= CHUNK {
                return Err(Error::Corrupt("compressed data refers outside its chunk"));
            }
            // The split between distance and length depends on the position.
            let mut length_bits = 12;
            let mut reach = written - 1;
            while reach >= 0x10 {
                length_bits -= 1;
                reach >>= 1;
            }
            let length = (token & ((1 << length_bits) - 1)) + 3;
            let distance = (token >> length_bits) + 1;
            if distance > written || written + length > CHUNK {
                return Err(Error::Corrupt("compressed data refers outside its chunk"));
            }
            for _ in 0..length {
                out.push(out[out.len() - distance]);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeats_and_padding() {
        // "abc", then copy 9 bytes from distance 3.
        let input = [0x05, 0xb0, 0x08, b'a', b'b', b'c', 0x06, 0x20, 0, 0];
        let input = [&(0xb000u16 | 5).to_le_bytes()[..], &input[2..]].concat();
        let out = decompress(&input, 8192).unwrap();
        assert_eq!(&out[..12], b"abcabcabcabc");
        assert!(out[12..].iter().all(|b| *b == 0));
        assert_eq!(out.len(), 8192);
    }

    #[test]
    fn stored_chunk() {
        let mut input = 0x3fffu16.to_le_bytes().to_vec();
        input.extend((0..4096).map(|i| i as u8));
        assert_eq!(decompress(&input, 4096).unwrap(), input[2..]);
    }

    #[test]
    fn bad_distance_is_an_error() {
        let input = [0x03, 0xb0, 0x02, b'a', 0xff, 0xff];
        assert!(decompress(&input, 4096).is_err());
    }
}
