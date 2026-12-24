//! Removes metadata from JPEG, PNG and WebP without touching the picture itself.

pub const MAX_IMAGE: u64 = 32 << 20;

/// Returns `None` when the data is not a supported picture or is malformed.
pub fn strip(data: &[u8]) -> Option<Vec<u8>> {
    if data.starts_with(&[0xff, 0xd8]) {
        jpeg(data)
    } else if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        png(data)
    } else if data.len() > 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        webp(data)
    } else {
        None
    }
}

fn jpeg(d: &[u8]) -> Option<Vec<u8>> {
    let mut out = vec![0xff, 0xd8];
    let mut i = 2;
    if let Some(o) = jpeg_orientation(d).filter(|o| (2..=8).contains(o)) {
        out.extend_from_slice(&orientation_segment(o));
    }
    loop {
        if *d.get(i)? != 0xff {
            return None;
        }
        let marker = *d.get(i + 1)?;
        match marker {
            0xff => i += 1,
            0xd9 => {
                out.extend_from_slice(&[0xff, 0xd9]);
                return Some(out);
            }
            0x01 | 0xd0..=0xd7 => {
                out.extend_from_slice(&d[i..i + 2]);
                i += 2;
            }
            _ => {
                let len = u16::from_be_bytes([*d.get(i + 2)?, *d.get(i + 3)?]) as usize;
                let end = i + 2 + len;
                let seg = d.get(i..end)?;
                let icc = marker == 0xe2 && seg.get(4..).is_some_and(|s| s.starts_with(b"ICC_PROFILE\0"));
                let drop = (marker == 0xfe || (0xe1..=0xef).contains(&marker)) && !icc && marker != 0xee;
                if !drop {
                    out.extend_from_slice(seg);
                }
                i = end;
                if marker == 0xda {
                    let mut j = i;
                    loop {
                        let k = j + d.get(j..)?.iter().position(|b| *b == 0xff)?;
                        match *d.get(k + 1)? {
                            0x00 | 0xd0..=0xd7 => j = k + 2,
                            0xff => j = k + 1,
                            _ => {
                                out.extend_from_slice(&d[i..k]);
                                i = k;
                                break;
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Orientation is the only useful EXIF field: without it phone photos lie on their side.
fn jpeg_orientation(d: &[u8]) -> Option<u16> {
    let mut i = 2;
    while *d.get(i)? == 0xff {
        let marker = *d.get(i + 1)?;
        if marker == 0xda || marker == 0xd9 {
            return None;
        }
        let len = u16::from_be_bytes([*d.get(i + 2)?, *d.get(i + 3)?]) as usize;
        let seg = d.get(i + 4..i + 2 + len)?;
        if marker == 0xe1 && seg.starts_with(b"Exif\0\0") {
            let t = &seg[6..];
            let le = t.starts_with(b"II");
            let u16_at = |p: usize| -> Option<u16> {
                let b = [*t.get(p)?, *t.get(p + 1)?];
                Some(if le { u16::from_le_bytes(b) } else { u16::from_be_bytes(b) })
            };
            let u32_at = |p: usize| -> Option<usize> {
                let b = t.get(p..p + 4)?.try_into().ok()?;
                Some(if le { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) } as usize)
            };
            let ifd = u32_at(4)?;
            for n in 0..u16_at(ifd)? as usize {
                let e = ifd + 2 + n * 12;
                if u16_at(e)? == 0x0112 {
                    return u16_at(e + 8);
                }
            }
        }
        i += 2 + len;
    }
    None
}

fn orientation_segment(o: u16) -> Vec<u8> {
    let mut s = vec![0xff, 0xe1, 0, 34];
    s.extend_from_slice(b"Exif\0\0MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01");
    s.extend_from_slice(&o.to_be_bytes());
    s.extend_from_slice(&[0; 6]);
    s
}

fn png(d: &[u8]) -> Option<Vec<u8>> {
    let mut out = d[..8].to_vec();
    let mut i = 8;
    loop {
        let len = u32::from_be_bytes(d.get(i..i + 4)?.try_into().ok()?) as usize;
        let end = i.checked_add(12)?.checked_add(len)?;
        let chunk = d.get(i..end)?;
        let kind = &chunk[4..8];
        if !matches!(kind, b"tEXt" | b"zTXt" | b"iTXt" | b"eXIf" | b"tIME") {
            out.extend_from_slice(chunk);
        }
        if kind == b"IEND" {
            return Some(out);
        }
        i = end;
    }
}

fn webp(d: &[u8]) -> Option<Vec<u8>> {
    let mut out = d[..12].to_vec();
    let mut i = 12;
    while i < d.len() {
        let len = u32::from_le_bytes(d.get(i + 4..i + 8)?.try_into().ok()?) as usize;
        let end = i.checked_add(8)?.checked_add(len)?.checked_add(len & 1)?;
        let chunk = d.get(i..end)?;
        match &chunk[..4] {
            b"EXIF" | b"XMP " => {}
            b"VP8X" => {
                let at = out.len() + 8;
                out.extend_from_slice(chunk);
                *out.get_mut(at)? &= !(0x08 | 0x04);
            }
            _ => out.extend_from_slice(chunk),
        }
        i = end;
    }
    let size = (out.len() - 8) as u32;
    out[4..8].copy_from_slice(&size.to_le_bytes());
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(marker: u8, body: &[u8]) -> Vec<u8> {
        [&[0xff, marker][..], &((body.len() + 2) as u16).to_be_bytes(), body].concat()
    }

    #[test]
    fn jpeg_loses_gps_and_keeps_pixels_and_orientation() {
        let mut tiff = b"Exif\0\0II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0".to_vec();
        tiff.extend_from_slice(b"GPS 55.75 37.61");
        let scan = [&seg(0xda, &[1, 2, 3])[..], &[9, 0xff, 0, 8, 0xff, 0xd0, 7]].concat();
        let img = [&[0xff, 0xd8][..], &seg(0xe0, b"JFIF\0"), &seg(0xe1, &tiff), &seg(0xfe, b"GPS"), &scan, &[0xff, 0xd9], b"GPS tail"].concat();
        let out = strip(&img).unwrap();
        assert!(!out.windows(3).any(|w| w == b"GPS"));
        assert!(out.windows(scan.len()).any(|w| w == scan));
        assert_eq!(jpeg_orientation(&out), Some(6));
        assert_eq!(strip(&out).unwrap(), out);
    }

    #[test]
    fn png_loses_text() {
        let chunk = |k: &[u8], b: &[u8]| [&(b.len() as u32).to_be_bytes()[..], k, b, &[0; 4]].concat();
        let img = [b"\x89PNG\r\n\x1a\n".to_vec(), chunk(b"IHDR", &[1; 13]), chunk(b"tEXt", b"secret"), chunk(b"IDAT", b"px"), chunk(b"IEND", b"")].concat();
        let out = strip(&img).unwrap();
        assert!(!out.windows(6).any(|w| w == b"secret"));
        assert!(out.windows(2).any(|w| w == b"px"));
    }

    #[test]
    fn malformed_input_never_panics() {
        for head in [&b"\xff\xd8"[..], b"\x89PNG\r\n\x1a\n", b"RIFF\0\0\0\0WEBPVP8X"] {
            for _ in 0..3000 {
                let mut d = head.to_vec();
                d.extend_from_slice(&crate::random::<64>());
                for i in (0..d.len()).step_by(3) {
                    let _ = strip(&d[..i]);
                }
                let _ = strip(&d);
            }
        }
    }
}
