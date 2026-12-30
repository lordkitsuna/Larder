//! Pictures inside documents (D-081): which parts a page may show, their
//! type and their size, from their bytes.

/// The extensions of the picture types a page shows, with their types.
const PICTURE_TYPES: [(&str, &str); 6] = [
    ("png", "image/png"),
    ("jpg", "image/jpeg"),
    ("jpeg", "image/jpeg"),
    ("gif", "image/gif"),
    ("webp", "image/webp"),
    ("bmp", "image/bmp"),
];

/// Whether `part` names a picture a page may show from inside a package:
/// a relative path of letters, digits, `.`, `_`, `-` and `/`, without
/// `..`, ending in a raster picture's extension. (Drawings such as SVG,
/// WMF and EMF are left out: they show as a placeholder.)
#[must_use]
pub fn is_picture_part(part: &str) -> bool {
    let plain = part
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/'));
    let extension = part
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase());
    plain
        && !part.is_empty()
        && part.len() <= 255
        && !part.starts_with('/')
        && !part
            .split('/')
            .any(|piece| piece.is_empty() || piece == "..")
        && extension
            .is_some_and(|extension| PICTURE_TYPES.iter().any(|(known, _)| *known == extension))
}

/// The media type of a raster picture from its first bytes, whatever its
/// name says: PNG, JPEG, GIF, WebP or BMP. `None` for anything else.
#[must_use]
pub fn picture_type(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else if bytes.len() >= 14 && bytes.starts_with(b"BM") {
        Some("image/bmp")
    } else {
        None
    }
}

/// A picture's size in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PictureSize {
    pub width: u32,
    pub height: u32,
}

/// The width and height in pixels of a PNG, JPEG, GIF, WebP or BMP
/// picture as it is shown, from its header; `None` if it can't be read or
/// either is 0. A JPEG turned a quarter by its Exif orientation (as
/// phones store photos) has its sides swapped, as browsers show it.
#[must_use]
pub fn picture_size(bytes: &[u8]) -> Option<PictureSize> {
    let (width, height) = match picture_type(bytes)? {
        "image/png" => (be32(bytes, 16)?, be32(bytes, 20)?),
        "image/gif" => (u32::from(le16(bytes, 6)?), u32::from(le16(bytes, 8)?)),
        "image/bmp" => bmp_size(bytes)?,
        "image/webp" => webp_size(bytes)?,
        "image/jpeg" => jpeg_size(bytes)?,
        _ => return None,
    };
    (width > 0 && height > 0).then_some(PictureSize { width, height })
}

/// The size in a BMP's header: 16-bit sides in the old OS/2 header (12
/// bytes long), signed 32-bit ones in the others.
fn bmp_size(bytes: &[u8]) -> Option<(u32, u32)> {
    if u32::from_le_bytes(bytes.get(14..18)?.try_into().ok()?) == 12 {
        return Some((u32::from(le16(bytes, 18)?), u32::from(le16(bytes, 20)?)));
    }
    let width = i32::from_le_bytes(bytes.get(18..22)?.try_into().ok()?);
    // Negative when the rows are stored top down.
    let height = i32::from_le_bytes(bytes.get(22..26)?.try_into().ok()?);
    Some((width.unsigned_abs(), height.unsigned_abs()))
}

fn be32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn le16(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}

fn le24(bytes: &[u8], at: usize) -> Option<u32> {
    let three = bytes.get(at..at + 3)?;
    Some(u32::from(three[0]) | u32::from(three[1]) << 8 | u32::from(three[2]) << 16)
}

/// The size in a WebP's first chunk: lossy (`VP8 `), lossless (`VP8L`)
/// or extended (`VP8X`).
fn webp_size(bytes: &[u8]) -> Option<(u32, u32)> {
    match bytes.get(12..16)? {
        b"VP8 " => {
            // After a 3-byte frame tag, a start code, then 14-bit sides.
            (bytes.get(23..26)? == [0x9d, 0x01, 0x2a]).then_some(())?;
            Some((
                u32::from(le16(bytes, 26)? & 0x3fff),
                u32::from(le16(bytes, 28)? & 0x3fff),
            ))
        }
        b"VP8L" => {
            (*bytes.get(20)? == 0x2f).then_some(())?;
            let bits = u32::from_le_bytes(bytes.get(21..25)?.try_into().ok()?);
            Some(((bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1))
        }
        b"VP8X" => Some((le24(bytes, 24)? + 1, le24(bytes, 27)? + 1)),
        _ => None,
    }
}

/// The size in a JPEG's start-of-frame segment, found by walking the
/// segments before it.
fn jpeg_size(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut at = 2;
    let mut turned = false;
    loop {
        // Markers may be padded with any number of 0xFF.
        if *bytes.get(at)? != 0xff {
            return None;
        }
        while *bytes.get(at)? == 0xff {
            at += 1;
        }
        let marker = *bytes.get(at)?;
        at += 1;
        match marker {
            // Markers without a length.
            0x01 | 0xd0..=0xd7 => continue,
            // The end of the picture, or the start of its data: no frame.
            0xd9 | 0xda => return None,
            // Start of frame, but not DHT, JPG or DAC, which share the range.
            0xc0..=0xcf if !matches!(marker, 0xc4 | 0xc8 | 0xcc) => {
                let height = u16::from_be_bytes(bytes.get(at + 3..at + 5)?.try_into().ok()?);
                let width = u16::from_be_bytes(bytes.get(at + 5..at + 7)?.try_into().ok()?);
                let (width, height) = (u32::from(width), u32::from(height));
                return Some(if turned {
                    (height, width)
                } else {
                    (width, height)
                });
            }
            _ => {
                let length = u16::from_be_bytes(bytes.get(at..at + 2)?.try_into().ok()?);
                let end = at.checked_add(usize::from(length))?;
                // APP1: Exif data, which may say the picture is turned.
                if marker == 0xe1
                    && let Some(segment) = bytes.get(at + 2..end)
                {
                    turned |= exif_turned(segment);
                }
                at = end;
            }
        }
    }
}

/// Whether an APP1 segment's Exif data turns the picture a quarter:
/// orientations 5 to 8. Its first directory is read for the tag (0x0112).
fn exif_turned(segment: &[u8]) -> bool {
    exif_orientation(segment).is_some_and(|orientation| (5..=8).contains(&orientation))
}

fn exif_orientation(segment: &[u8]) -> Option<u16> {
    let tiff = segment.strip_prefix(b"Exif\0\0")?;
    let big = match tiff.get(0..2)? {
        b"MM" => true,
        b"II" => false,
        _ => return None,
    };
    let u16_at = |at: usize| -> Option<u16> {
        let two: [u8; 2] = tiff.get(at..at.checked_add(2)?)?.try_into().ok()?;
        Some(if big {
            u16::from_be_bytes(two)
        } else {
            u16::from_le_bytes(two)
        })
    };
    let u32_at = |at: usize| -> Option<u32> {
        let four: [u8; 4] = tiff.get(at..at.checked_add(4)?)?.try_into().ok()?;
        Some(if big {
            u32::from_be_bytes(four)
        } else {
            u32::from_le_bytes(four)
        })
    };
    let directory = usize::try_from(u32_at(4)?).ok()?;
    let count = usize::from(u16_at(directory)?);
    (0..count).find_map(|index| {
        // Each entry is 12 bytes: tag, type, count, then the value.
        let entry = directory
            .checked_add(2)?
            .checked_add(index.checked_mul(12)?)?;
        if u16_at(entry)? == 0x0112 {
            u16_at(entry.checked_add(8)?)
        } else {
            None
        }
    })
}

/// The usual extension of a picture of `media_type`.
#[must_use]
pub fn picture_extension(media_type: &str) -> Option<&'static str> {
    match media_type {
        "image/png" => Some("png"),
        "image/jpeg" => Some("jpg"),
        "image/gif" => Some("gif"),
        "image/webp" => Some("webp"),
        "image/bmp" => Some("bmp"),
        _ => None,
    }
}
