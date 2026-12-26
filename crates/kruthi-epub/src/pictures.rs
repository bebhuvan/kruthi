//! How large a picture is, read from the start of its file. Few books say so, and a page
//! cannot be set without it.

/// Enough to reach the size, also after a preview picture and a colour profile.
pub const HEAD_BYTES: u64 = 512 * 1024;

/// Width and height in pixels as it is shown, of a PNG, GIF, JPEG or WebP picture.
pub fn size(head: &[u8]) -> Option<(u32, u32)> {
    let (w, h) = if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        (be32(head, 16)?, be32(head, 20)?)
    } else if head.starts_with(b"GIF8") {
        (le16(head, 6)?, le16(head, 8)?)
    } else if head.starts_with(b"\xFF\xD8") {
        jpeg(head)?
    } else if head.starts_with(b"RIFF") && head.get(8..12)? == b"WEBP" {
        webp(head)?
    } else {
        return None;
    };
    (w > 0 && h > 0).then_some((w, h))
}

fn be16(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from(u16::from_be_bytes(data.get(at..at + 2)?.try_into().ok()?)))
}

fn be32(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

fn le16(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from(u16::from_le_bytes(data.get(at..at + 2)?.try_into().ok()?)))
}

fn le32(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

fn jpeg(data: &[u8]) -> Option<(u32, u32)> {
    let mut at = 2;
    let mut is_on_its_side = false;
    loop {
        if *data.get(at)? != 0xFF {
            return None;
        }
        let marker = *data.get(at + 1)?;
        match marker {
            // Filling, and markers without anything in them.
            0xFF => at += 1,
            0x01 | 0xD0..=0xD8 => at += 2,
            0xC0..=0xCF if !matches!(marker, 0xC4 | 0xC8 | 0xCC) => {
                let (h, w) = (be16(data, at + 5)?, be16(data, at + 7)?);
                return Some(if is_on_its_side { (h, w) } else { (w, h) });
            }
            _ => {
                let len = be16(data, at + 2)? as usize;
                if marker == 0xE1 {
                    let part = data.get(at + 4..(at + 2 + len).min(data.len()))?;
                    is_on_its_side |= part.strip_prefix(b"Exif\0\0").and_then(orientation).is_some_and(|o| o >= 5);
                }
                at += 2 + len.max(2);
            }
        }
    }
}

/// How a camera was held, from 1 to 8. From 5 on, the picture lies on its side.
fn orientation(tiff: &[u8]) -> Option<u32> {
    let is_little = tiff.starts_with(b"II");
    let two = |at| if is_little { le16(tiff, at) } else { be16(tiff, at) };
    let four = |at| if is_little { le32(tiff, at) } else { be32(tiff, at) };
    let list = four(4)? as usize;
    let count = two(list)? as usize;
    let entry = (0..count).map(|i| list + 2 + i * 12).find(|&at| two(at) == Some(0x0112))?;
    two(entry + 8).filter(|o| (1..=8).contains(o))
}

fn webp(data: &[u8]) -> Option<(u32, u32)> {
    match data.get(12..16)? {
        b"VP8 " => Some((le16(data, 26)? & 0x3FFF, le16(data, 28)? & 0x3FFF)),
        b"VP8L" => {
            let bits = le32(data, 21)?;
            Some(((bits & 0x3FFF) + 1, ((bits >> 14) & 0x3FFF) + 1))
        }
        b"VP8X" => {
            let side = |at: usize| Some((le16(data, at)? | u32::from(*data.get(at + 2)?) << 16) + 1);
            Some((side(24)?, side(27)?))
        }
        _ => None,
    }
}

/// The size to show a picture at, in the shape that it has, from what the book asks for.
pub fn shown(real: (u32, u32), width: Option<u32>, height: Option<u32>) -> (u32, u32) {
    let (w, h) = (f64::from(real.0), f64::from(real.1));
    let by_width = width.filter(|&v| v > 0).map(|v| f64::from(v) / w);
    let by_height = height.filter(|&v| v > 0).map(|v| f64::from(v) / h);
    let scale = match (by_width, by_height) {
        (Some(a), Some(b)) => a.min(b),
        (a, b) => a.or(b).unwrap_or(1.0),
    };
    let side = |v: f64| (v * scale).round().clamp(1.0, 1e6) as u32;
    (side(w), side(h))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_read_from_every_kind_of_picture() {
        let png = [b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".as_slice(), &600_u32.to_be_bytes(), &900_u32.to_be_bytes()].concat();
        assert_eq!(size(&png), Some((600, 900)));
        assert_eq!(size(b"GIF89a\x2C\x01\xC8\x00"), Some((300, 200)));
        let frame = b"\xFF\xC0\x00\x11\x08\x00\xC8\x01\x2C\x03";
        let jpeg = [b"\xFF\xD8\xFF\xE0\x00\x04ab".as_slice(), frame].concat();
        assert_eq!(size(&jpeg), Some((300, 200)));
        // Held on its side.
        let exif = b"\xFF\xE1\x00\x22Exif\0\0MM\0\x2A\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0";
        let turned = [b"\xFF\xD8".as_slice(), exif, frame].concat();
        assert_eq!(size(&turned), Some((200, 300)));
        let webp = b"RIFF\0\0\0\0WEBPVP8X\x0A\0\0\0\0\0\0\0\x2B\x01\0\xC7\0\0";
        assert_eq!(size(webp), Some((300, 200)));
    }

    #[test]
    fn broken_pictures_have_no_size() {
        for head in [b"".as_slice(), b"GIF89a", b"\xFF\xD8\xFF", b"\xFF\xD8\xFF\xE1\0\0", b"<svg/>", b"RIFF\0\0\0\0WEBPVP8L"] {
            assert_eq!(size(head), None);
        }
        assert_eq!(size(b"GIF89a\0\0\0\0"), None);
    }

    #[test]
    fn a_picture_keeps_its_shape() {
        assert_eq!(shown((600, 900), None, None), (600, 900));
        assert_eq!(shown((600, 900), Some(200), None), (200, 300));
        assert_eq!(shown((600, 900), None, Some(300)), (200, 300));
        assert_eq!(shown((600, 900), Some(200), Some(200)), (133, 200));
        assert_eq!(shown((600, 900), Some(0), None), (600, 900));
    }
}
