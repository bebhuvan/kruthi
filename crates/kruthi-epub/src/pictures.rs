//! The size of a picture, read from the start of its file.
//!
//! Books seldom say how large their pictures are. Without the size, the room left for a
//! picture on the page has the wrong shape.

/// How much of a picture file is read at first, and how much if the size is not in that.
/// Photographs can have long notes before it.
pub const SHORT_START: u64 = 64 * 1024;
pub const LONG_START: u64 = 1024 * 1024;

/// Width and height in pixels, as shown. `None` if the format is unknown, or the start of
/// the file is too short.
pub fn picture_size(start: &[u8]) -> Option<(u32, u32)> {
    let size = png(start).or_else(|| gif(start)).or_else(|| webp(start)).or_else(|| jpeg(start))?;
    (size.0 > 0 && size.1 > 0).then_some(size)
}

fn be16(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from(u16::from_be_bytes(data.get(at..at + 2)?.try_into().ok()?)))
}

fn le16(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from(u16::from_le_bytes(data.get(at..at + 2)?.try_into().ok()?)))
}

fn png(data: &[u8]) -> Option<(u32, u32)> {
    if !data.starts_with(b"\x89PNG\r\n\x1a\n") || data.get(12..16)? != b"IHDR" {
        return None;
    }
    let side = |at: usize| Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?));
    Some((side(16)?, side(20)?))
}

fn gif(data: &[u8]) -> Option<(u32, u32)> {
    (data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a")).then_some(())?;
    Some((le16(data, 6)?, le16(data, 8)?))
}

fn webp(data: &[u8]) -> Option<(u32, u32)> {
    if !data.starts_with(b"RIFF") || data.get(8..12)? != b"WEBP" {
        return None;
    }
    match data.get(12..16)? {
        b"VP8X" => {
            let side = |at: usize| Some((le16(data, at)? | u32::from(*data.get(at + 2)?) << 16) + 1);
            Some((side(24)?, side(27)?))
        }
        b"VP8L" => {
            let bits = le16(data, 21)? | le16(data, 23)? << 16;
            Some(((bits & 0x3FFF) + 1, (bits >> 14 & 0x3FFF) + 1))
        }
        b"VP8 " => Some((le16(data, 26)? & 0x3FFF, le16(data, 28)? & 0x3FFF)),
        _ => None,
    }
}

fn jpeg(data: &[u8]) -> Option<(u32, u32)> {
    if !data.starts_with(&[0xFF, 0xD8]) {
        return None;
    }
    let mut at = 2;
    let mut is_on_its_side = false;
    loop {
        if *data.get(at)? != 0xFF {
            return None;
        }
        let marker = *data.get(at + 1)?;
        match marker {
            0xFF => at += 1, // Filling.
            0x01 | 0xD0..=0xD8 => at += 2,
            0xC0..=0xCF if !matches!(marker, 0xC4 | 0xC8 | 0xCC) => {
                let (height, width) = (be16(data, at + 5)?, be16(data, at + 7)?);
                return Some(if is_on_its_side { (height, width) } else { (width, height) });
            }
            0xD9 | 0xDA => return None,
            _ => {
                let len = be16(data, at + 2)? as usize;
                if marker == 0xE1 {
                    let part = data.get(at + 4..(at + 2 + len).min(data.len())).unwrap_or_default();
                    is_on_its_side |= orientation(part).is_some_and(|turn| (5..=8).contains(&turn));
                }
                at += 2 + len.max(2);
            }
        }
    }
}

/// How the camera was held, from the notes it adds to a photograph.
fn orientation(part: &[u8]) -> Option<u32> {
    let notes = part.strip_prefix(b"Exif\0\0")?;
    let read16 = match notes.get(..2)? {
        b"II" => le16,
        b"MM" => be16,
        _ => return None,
    };
    let is_little = notes[0] == b'I';
    let (first, second) = (read16(notes, 4)?, read16(notes, 6)?);
    let list = if is_little { first | second << 16 } else { first << 16 | second } as usize;
    let count = read16(notes, list)? as usize;
    (0..count)
        .map(|i| list + 2 + i * 12)
        .take_while(|at| at + 12 <= notes.len())
        .find(|&at| read16(notes, at) == Some(0x0112))
        .and_then(|at| read16(notes, at + 8))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_read_from_each_format() {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\x0DIHDR".to_vec();
        png.extend([0, 0, 2, 88, 0, 0, 3, 132]);
        assert_eq!(picture_size(&png), Some((600, 900)));
        assert_eq!(picture_size(b"GIF89a\x58\x02\x84\x03"), Some((600, 900)));

        let extended = [&b"RIFF\0\0\0\0WEBPVP8X\x0A\0\0\0\0\0\0\0"[..], &[0x57, 2, 0, 0x83, 3, 0]].concat();
        assert_eq!(picture_size(&extended), Some((600, 900)));
        let bits: u32 = 599 | 899 << 14;
        let lossless = [&b"RIFF\0\0\0\0WEBPVP8L\0\0\0\0\x2F"[..], &bits.to_le_bytes()].concat();
        assert_eq!(picture_size(&lossless), Some((600, 900)));
        let lossy = [&b"RIFF\0\0\0\0WEBPVP8 \0\0\0\0\0\0\0\x9D\x01\x2A"[..], &[88, 2, 132, 3]].concat();
        assert_eq!(picture_size(&lossy), Some((600, 900)));
    }

    #[test]
    fn a_photograph_on_its_side_is_as_wide_as_it_is_shown() {
        let frame = [0xFF, 0xC2, 0, 11, 8, 3, 132, 2, 88, 1, 0, 0, 0];
        let plain = [&[0xFF, 0xD8, 0xFF, 0xE0, 0, 4, 0, 0][..], &frame].concat();
        assert_eq!(picture_size(&plain), Some((600, 900)));
        let notes = b"Exif\0\0MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0";
        let turned = [&[0xFF, 0xD8, 0xFF, 0xE1, 0, notes.len() as u8 + 2][..], notes, &frame].concat();
        assert_eq!(picture_size(&turned), Some((900, 600)));
    }

    #[test]
    fn damaged_files_have_no_size() {
        for data in [&b""[..], b"GIF89a", b"GIF89a\0\0\0\0", b"\xFF\xD8\xFF", b"\xFF\xD8\xFF\xE1\0\0", b"<svg/>"] {
            assert_eq!(picture_size(data), None);
        }
        let noise: Vec<u8> = (0..4000u32).map(|i| ((i * 7919) >> 3) as u8).collect();
        for start in [&b"\xFF\xD8\xFF\xE1\x01\0Exif\0\0II"[..], b"RIFF\0\0\0\0WEBPVP8X", b"\x89PNG\r\n\x1a\n"] {
            for len in 0..noise.len() / 40 {
                let _ = picture_size(&[start, &noise[len..len * 9]].concat());
            }
        }
    }
}
