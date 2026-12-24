use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};

use crate::{proto::is_bidi, strip};

pub enum Source {
    Disk(File),
    Memory(Arc<Vec<u8>>),
}

pub struct Prepared {
    pub name: String,
    pub size: u64,
    pub hash: [u8; 32],
    pub stripped: bool,
}

pub fn prepare(path: &Path, strip_metadata: bool) -> Result<Prepared> {
    let meta = std::fs::metadata(path)?;
    ensure!(meta.is_file(), "this is not a file");
    let name = safe_name(&path.file_name().context("no file name")?.to_string_lossy());
    if strip_metadata && meta.len() <= strip::MAX_IMAGE && let Some(clean) = strip::strip(&std::fs::read(path)?) {
        return Ok(Prepared { name, size: clean.len() as u64, hash: Sha256::digest(&clean).into(), stripped: true });
    }
    let (size, hash) = hash_file(path)?;
    Ok(Prepared { name, size, hash, stripped: false })
}

pub fn hash_file(path: &Path) -> Result<(u64, [u8; 32])> {
    let mut f = File::open(path)?;
    let (mut h, mut buf, mut size) = (Sha256::new(), vec![0u8; 1 << 16], 0u64);
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            return Ok((size, h.finalize().into()));
        }
        h.update(&buf[..n]);
        size += n as u64;
    }
}

impl Source {
    pub fn open(path: &Path, stripped: bool) -> Result<Self> {
        if stripped {
            return Ok(Self::Memory(Arc::new(strip::strip(&std::fs::read(path)?).context("the picture has changed")?)));
        }
        Ok(Self::Disk(File::open(path)?))
    }

    pub fn read_at(&mut self, offset: u64, max: usize) -> Result<Vec<u8>> {
        match self {
            Self::Memory(d) => {
                let from = (offset as usize).min(d.len());
                Ok(d[from..(from + max).min(d.len())].to_vec())
            }
            Self::Disk(f) => {
                f.seek(SeekFrom::Start(offset))?;
                let mut out = Vec::with_capacity(max);
                f.take(max as u64).read_to_end(&mut out)?;
                Ok(out)
            }
        }
    }
}

/// A file name from a stranger must stay inside the download folder and look like what it is.
pub fn safe_name(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or("");
    let s: String = base
        .chars()
        .filter(|c| !c.is_control() && !is_bidi(*c))
        .map(|c| if matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') { '_' } else { c })
        .collect();
    let s = s.trim_matches(|c: char| c == '.' || c.is_whitespace());
    let (stem, ext) = match s.rsplit_once('.') {
        Some((a, b)) if !a.is_empty() && b.chars().count() <= 16 => (a, format!(".{b}")),
        _ => (s, String::new()),
    };
    let mut stem: String = stem.chars().take(100).collect();
    let device = stem.split('.').next().unwrap_or("").trim().to_ascii_uppercase();
    let numbered = device.len() == 4 && (device.starts_with("COM") || device.starts_with("LPT"));
    if stem.is_empty() || numbered || matches!(device.as_str(), "CON" | "PRN" | "AUX" | "NUL") {
        stem = format!("file_{stem}");
    }
    stem + &ext
}

pub fn part_path(target: &Path) -> PathBuf {
    let mut s = target.as_os_str().to_owned();
    s.push(".part");
    s.into()
}

pub fn free_path(dir: &Path, name: &str) -> PathBuf {
    let (stem, ext) = name.rsplit_once('.').map(|(a, b)| (a, format!(".{b}"))).unwrap_or((name, String::new()));
    let mut path = dir.join(name);
    let mut n = 1;
    while path.exists() || part_path(&path).exists() {
        path = dir.join(format!("{stem} ({n}){ext}"));
        n += 1;
    }
    path
}

/// Lets Windows warn before a received program is started.
pub fn mark_downloaded(path: &Path) {
    if cfg!(windows) {
        let mut s = path.as_os_str().to_owned();
        s.push(":Zone.Identifier");
        let _ = std::fs::write(PathBuf::from(s), "[ZoneTransfer]\r\nZoneId=3\r\n");
    }
}

pub fn is_image(name: &str) -> bool {
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    matches!(ext.as_str(), "jpg" | "jpeg" | "png" | "webp" | "gif")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_cannot_escape_or_lie() {
        assert_eq!(safe_name("../../etc/passwd"), "passwd");
        assert_eq!(safe_name("C:\\Windows\\a.exe"), "a.exe");
        assert_eq!(safe_name("photo\u{202e}gpj.exe"), "photogpj.exe");
        assert_eq!(safe_name("con.txt"), "file_con.txt");
        assert_eq!(safe_name("a:b.txt"), "a_b.txt");
        assert_eq!(safe_name(".."), "file_");
        assert_eq!(safe_name(""), "file_");
        assert!(safe_name(&"é".repeat(500)).chars().count() <= 117);
        assert_eq!(safe_name("résumé.pdf"), "résumé.pdf");
    }
}
