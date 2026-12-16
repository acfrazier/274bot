//! Deterministic PNG encoding for the terrain fixture tiles.

/// Complete deterministic PNG: IHDR + a zlib stream containing one filtered
/// RGBA row per pixel. Real enough for A's PNG guard and the ReadyImages
/// reader; no mocked payload is published.
pub fn fixture_png(seed: u8) -> Vec<u8> {
    let width = 258u32;
    let height = 258u32;
    let raw = fixture_raw_rows(seed, width, height);
    let zlib = zlib_stored_stream(&raw);
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    png_chunk(&mut out, b"IHDR", &ihdr);
    png_chunk(&mut out, b"IDAT", &zlib);
    png_chunk(&mut out, b"IEND", &[]);
    out
}

/// Filter-type-0 scanlines of RGBA pixels derived from `seed` and the coordinates.
fn fixture_raw_rows(seed: u8, width: u32, height: u32) -> Vec<u8> {
    let row_bytes = width as usize * 4 + 1;
    let raw_len = row_bytes * height as usize;
    let mut raw = vec![0u8; raw_len];
    for y in 0..height as usize {
        raw[y * row_bytes] = 0;
        for x in 0..width as usize {
            let offset = y * row_bytes + 1 + x * 4;
            raw[offset] = seed;
            raw[offset + 1] = x as u8;
            raw[offset + 2] = y as u8;
            raw[offset + 3] = 255;
        }
    }
    raw
}

/// A zlib stream of uncompressed (stored) DEFLATE blocks over `raw`.
fn zlib_stored_stream(raw: &[u8]) -> Vec<u8> {
    let mut zlib = vec![0x78, 0x01];
    let mut index = 0;
    while index < raw.len() {
        let remaining = raw.len() - index;
        let chunk = remaining.min(65_535);
        let final_block = index + chunk == raw.len();
        zlib.push(u8::from(final_block));
        let length = chunk as u16;
        zlib.extend_from_slice(&length.to_le_bytes());
        zlib.extend_from_slice(&(!length).to_le_bytes());
        zlib.extend_from_slice(&raw[index..index + chunk]);
        index += chunk;
    }
    zlib.extend_from_slice(&adler32(raw).to_be_bytes());
    zlib
}

fn adler32(bytes: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for byte in bytes {
        a = (a + u32::from(*byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    (b << 16) | a
}

fn png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], payload: &[u8]) {
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(payload);
    out.extend_from_slice(&crc32(&[kind.as_slice(), payload].concat()).to_be_bytes());
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for byte in bytes {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}
