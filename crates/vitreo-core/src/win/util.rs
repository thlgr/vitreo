use std::path::PathBuf;

/// An image read from the clipboard, re-encoded as PNG so every host returns the same format.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClipboardImage {
    pub width: u32,
    pub height: u32,
    pub png: Vec<u8>,
}

/// What `gdbus` prints of the settings portal's `color-scheme`: 1 is dark, 2 light, and 0 no
/// preference, which is how GNOME says light.
#[cfg(any(target_os = "linux", test))]
pub(super) fn portal_scheme(said: &str) -> Option<super::ColorScheme> {
    match said.split("uint32 ").nth(1)?.as_bytes().first()? {
        b'1' => Some(super::ColorScheme::Dark),
        b'0' | b'2' => Some(super::ColorScheme::Light),
        _ => None,
    }
}

const CRC32_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut bit = 0;
        while bit < 8 {
            c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
            bit += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
};

fn crc32(chunks: &[&[u8]]) -> u32 {
    let mut crc = !0u32;
    for chunk in chunks {
        for &byte in *chunk {
            crc = CRC32_TABLE[((crc ^ byte as u32) & 0xFF) as usize] ^ (crc >> 8);
        }
    }
    !crc
}

fn push_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    out.extend_from_slice(&crc32(&[kind, data]).to_be_bytes());
}

fn adler32_update(a: &mut u32, b: &mut u32, bytes: &[u8]) {
    // 5552 is the largest chunk size before `b` can overflow u32.
    for chunk in bytes.chunks(5552) {
        for &byte in chunk {
            *a += byte as u32;
            *b += *a;
        }
        *a %= 65_521;
        *b %= 65_521;
    }
}

/// Encodes straight RGBA pixels as a PNG using stored (uncompressed) deflate blocks;
/// dependency-free and valid for every decoder, at the cost of size.
pub fn encode_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let stride = width as usize * 4;
    let h = height as usize;
    assert_eq!(rgba.len(), stride * h, "encode_png: buffer size mismatch");
    let raw_len = (stride + 1) * h;
    let block_count = raw_len.div_ceil(65_535).max(1);
    let idat_len = 2 + raw_len + block_count * 5 + 4;
    let mut out = Vec::with_capacity(8 + 25 + 12 + idat_len + 12);
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8..13].copy_from_slice(&[8, 6, 0, 0, 0]);
    push_chunk(&mut out, b"IHDR", &ihdr);

    // Stream IDAT directly into `out` (single allocation, no intermediate raw/zlib copies).
    out.extend_from_slice(&(idat_len as u32).to_be_bytes());
    let crc_start = out.len();
    out.extend_from_slice(b"IDAT");
    out.extend_from_slice(&[0x78, 0x01]);
    let (mut a, mut b) = (1u32, 0u32);
    if raw_len == 0 {
        out.extend_from_slice(&[1, 0, 0, 0xFF, 0xFF]);
    } else {
        let mut remaining = raw_len;
        let mut block_left = 0usize;
        let mut emit = |out: &mut Vec<u8>, mut slice: &[u8]| {
            adler32_update(&mut a, &mut b, slice);
            while !slice.is_empty() {
                if block_left == 0 {
                    block_left = remaining.min(65_535);
                    let len = block_left as u16;
                    out.push((remaining <= 65_535) as u8);
                    out.extend_from_slice(&len.to_le_bytes());
                    out.extend_from_slice(&(!len).to_le_bytes());
                }
                let take = slice.len().min(block_left);
                out.extend_from_slice(&slice[..take]);
                slice = &slice[take..];
                block_left -= take;
                remaining -= take;
            }
        };
        for row in rgba.chunks(stride.max(1)).take(h) {
            emit(&mut out, &[0]);
            emit(&mut out, row);
        }
    }
    out.extend_from_slice(&((b << 16) | a).to_be_bytes());
    let crc = crc32(&[&out[crc_start..]]);
    out.extend_from_slice(&crc.to_be_bytes());
    push_chunk(&mut out, b"IEND", &[]);
    out
}

#[cfg_attr(target_os = "windows", allow(dead_code))]
/// Width and height from a PNG's IHDR chunk.
pub(crate) fn png_size(png: &[u8]) -> Option<(u32, u32)> {
    if png.len() < 24 || &png[..8] != b"\x89PNG\r\n\x1a\n" || &png[12..16] != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes(png[16..20].try_into().ok()?);
    let h = u32::from_be_bytes(png[20..24].try_into().ok()?);
    Some((w, h))
}

#[cfg_attr(target_os = "windows", allow(dead_code))]
fn hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg_attr(target_os = "windows", allow(dead_code))]
fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push(h << 4 | l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg_attr(target_os = "windows", allow(dead_code))]
/// Local paths from a `text/uri-list` (XDND, clipboard); comments and remote URIs are skipped.
pub(crate) fn parse_uri_list(list: &str) -> Vec<PathBuf> {
    list.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter_map(|line| {
            if let Some(rest) = line.strip_prefix("file://") {
                let path = rest.find('/').map_or(rest, |i| &rest[i..]);
                Some(PathBuf::from(percent_decode(path)))
            } else if line.starts_with('/') {
                Some(PathBuf::from(line))
            } else {
                None
            }
        })
        .collect()
}

/// A packed 32-bit DIB (`CF_DIB`) of straight RGBA pixels, over white: what reads it has no alpha.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn rgba_to_dib(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(40 + rgba.len());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(width as i32).to_le_bytes());
    out.extend_from_slice(&(height as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.resize(40, 0);
    for line in rgba.chunks_exact((width as usize * 4).max(1)).rev() {
        for px in line.chunks_exact(4) {
            let over = |c: u8| ((c as u32 * px[3] as u32 + 255 * (255 - px[3] as u32)) / 255) as u8;
            out.extend_from_slice(&[over(px[2]), over(px[1]), over(px[0]), 255]);
        }
    }
    out
}

/// Straight RGBA pixels from a packed DIB (`CF_DIB`): 24/32-bit, `BI_RGB` or `BI_BITFIELDS`,
/// bottom-up or top-down. A 32-bit DIB whose alpha is all zero is treated as opaque.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn dib_to_rgba(dib: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let u32_at = |o: usize| Some(u32::from_le_bytes(dib.get(o..o + 4)?.try_into().ok()?));
    let header = u32_at(0)? as usize;
    let width = u32_at(4)? as i32;
    let height = u32_at(8)? as i32;
    let bits = u16::from_le_bytes(dib.get(14..16)?.try_into().ok()?);
    let compression = u32_at(16)?;
    let colors = u32_at(32)? as usize;
    if width <= 0 || height == 0 || !matches!(bits, 24 | 32) || !matches!(compression, 0 | 3) {
        return None;
    }
    let masks = if compression == 3 && header == 40 { 12 } else { 0 };
    let offset = header + masks + colors * 4;
    let (w, h) = (width as usize, height.unsigned_abs() as usize);
    let bpp = bits as usize / 8;
    let stride = (w * bpp + 3) & !3;
    let pixels = dib.get(offset..offset + stride * h)?;
    let mut rgba = vec![0u8; w * h * 4];
    let mut any_alpha = false;
    for row in 0..h {
        let src_row = if height > 0 { h - 1 - row } else { row };
        let src = &pixels[src_row * stride..];
        for x in 0..w {
            let px = &src[x * bpp..x * bpp + bpp];
            let d = &mut rgba[(row * w + x) * 4..(row * w + x) * 4 + 4];
            d[0] = px[2];
            d[1] = px[1];
            d[2] = px[0];
            d[3] = if bpp == 4 { px[3] } else { 255 };
            any_alpha |= bpp == 4 && px[3] != 0;
        }
    }
    if bpp == 4 && !any_alpha {
        rgba.iter_mut().skip(3).step_by(4).for_each(|a| *a = 255);
    }
    Some((w as u32, h as u32, rgba))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_portal_says_dark_light_or_neither() {
        use crate::win::ColorScheme::{Dark, Light};
        for (said, scheme) in [("(<<uint32 1>>,)\n", Some(Dark)), ("(<<uint32 2>>,)\n", Some(Light)), ("(<<uint32 0>>,)\n", Some(Light)), ("", None)] {
            assert_eq!(portal_scheme(said), scheme, "{said:?}");
        }
        let changed = "/org/freedesktop/portal/desktop: org.freedesktop.portal.Settings.SettingChanged \
            ('org.freedesktop.appearance', 'color-scheme', <uint32 1>)";
        assert_eq!(portal_scheme(changed), Some(Dark));
    }

    #[test]
    fn bottom_up_24bit_dib_flips_rows_and_swaps_channels() {
        let mut dib = vec![0u8; 40];
        dib[0] = 40;
        dib[4] = 1;
        dib[8] = 2;
        dib[14] = 24;
        dib.extend_from_slice(&[1, 2, 3, 0]);
        dib.extend_from_slice(&[4, 5, 6, 0]);
        let (w, h, rgba) = dib_to_rgba(&dib).unwrap();
        assert_eq!((w, h), (1, 2));
        assert_eq!(rgba, vec![6, 5, 4, 255, 3, 2, 1, 255]);
    }

    #[test]
    fn png_round_trips_size_and_checksums() {
        let png = encode_png(2, 1, &[255, 0, 0, 255, 0, 255, 0, 128]);
        assert_eq!(png_size(&png), Some((2, 1)));
        assert_eq!(crc32(&[b"IEND"]), 0xAE42_6082);
        assert_eq!(&png[png.len() - 8..png.len() - 4], b"IEND");
    }

    #[test]
    fn uri_lists_decode_local_files_only() {
        let list = "# comment\r\nfile:///home/ana/My%20File.txt\r\nfile://host/tmp/a\r\nhttps://x.y/z\r\n";
        assert_eq!(
            parse_uri_list(list),
            vec![PathBuf::from("/home/ana/My File.txt"), PathBuf::from("/tmp/a")]
        );
    }

    #[test]
    fn png_multi_block_deflate_matches_raw_payload_and_checksums() {
        let (w, h) = (200u32, 200u32);
        let rgba: Vec<u8> = (0..(w * h * 4) as usize).map(|i| ((i * 37 + 13) & 0xff) as u8).collect();
        let png = encode_png(w, h, &rgba);
        assert_eq!(png_size(&png), Some((w, h)));
        // IDAT starts at byte 33 (8 sig + 25 IHDR).
        let idat_len = u32::from_be_bytes(png[33..37].try_into().unwrap()) as usize;
        assert_eq!(&png[37..41], b"IDAT");
        let idat = &png[41..41 + idat_len];
        let stored_crc = u32::from_be_bytes(png[41 + idat_len..45 + idat_len].try_into().unwrap());
        assert_eq!(stored_crc, crc32(&[b"IDAT", idat]));
        // Parse stored deflate blocks and verify exact raw bytes + Adler32.
        assert_eq!(&idat[..2], &[0x78, 0x01]);
        let mut pos = 2;
        let mut decoded = Vec::new();
        let mut blocks = 0;
        loop {
            let final_flag = idat[pos];
            let len = u16::from_le_bytes(idat[pos + 1..pos + 3].try_into().unwrap());
            let nlen = u16::from_le_bytes(idat[pos + 3..pos + 5].try_into().unwrap());
            assert_eq!(len, !nlen);
            pos += 5;
            decoded.extend_from_slice(&idat[pos..pos + len as usize]);
            pos += len as usize;
            blocks += 1;
            if final_flag == 1 { break; }
            assert_eq!(final_flag, 0);
        }
        assert!(blocks >= 3, "200x200 RGBA spans multiple 65535-byte deflate blocks");
        assert_eq!(pos + 4, idat.len());
        let (mut a, mut b) = (1u32, 0u32);
        for &byte in &decoded {
            a = (a + byte as u32) % 65_521;
            b = (b + a) % 65_521;
        }
        assert_eq!(u32::from_be_bytes(idat[pos..pos + 4].try_into().unwrap()), (b << 16) | a);
        assert_eq!(decoded.len(), (w as usize * 4 + 1) * h as usize);
        for row in 0..h as usize {
            let start = row * (w as usize * 4 + 1);
            assert_eq!(decoded[start], 0);
            assert_eq!(&decoded[start + 1..start + 1 + w as usize * 4], &rgba[row * w as usize * 4..(row + 1) * w as usize * 4]);
        }
    }
}
