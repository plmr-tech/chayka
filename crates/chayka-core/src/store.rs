//! An encrypted record store on SQLite. The file shows only how many records there are
//! and their padded sizes. Everything is decrypted into memory when the profile is opened.

use std::{
    fs::{self, File, OpenOptions},
    path::{Path, PathBuf},
    sync::Mutex,
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::{
    Key, KeyInit, XChaCha20Poly1305, XNonce,
    aead::{Aead, Payload},
};
use hmac::{Hmac, Mac};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Serialize, de::DeserializeOwned};
use sha2::Sha256;
use zeroize::Zeroizing;

const DB: &str = "profile.db";
const MEM_KIB: u32 = if cfg!(test) { 64 } else { 256 * 1024 };
const PASSES: u32 = 3;
const PAD: usize = 256;

pub struct Store {
    db: Mutex<Connection>,
    keys: Keys,
    dir: PathBuf,
    _lock: File,
}

struct Keys {
    seal: Zeroizing<[u8; 32]>,
    index: Zeroizing<[u8; 32]>,
}

impl Keys {
    fn new(master: &[u8; 32]) -> Self {
        Self { seal: mac(master, b"seal"), index: mac(master, b"index") }
    }

    fn row(&self, key: &str) -> [u8; 32] {
        *mac(&*self.index, key.as_bytes())
    }
}

fn mac(key: &[u8], data: &[u8]) -> Zeroizing<[u8; 32]> {
    let mut m = <Hmac<Sha256> as hmac::KeyInit>::new_from_slice(key).expect("any key length works");
    m.update(data);
    Zeroizing::new(m.finalize().into_bytes().into())
}

fn seal(key: &[u8; 32], aad: &[u8], msg: &[u8]) -> Result<Vec<u8>> {
    let nonce: [u8; 24] = crate::random();
    let ct = XChaCha20Poly1305::new(&Key::from(*key))
        .encrypt(&XNonce::from(nonce), Payload { msg, aad })
        .map_err(|_| anyhow!("encryption failed"))?;
    Ok([nonce.as_slice(), &ct].concat())
}

fn open(key: &[u8; 32], aad: &[u8], data: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    ensure!(data.len() > 24, "record is damaged");
    let nonce: [u8; 24] = data[..24].try_into()?;
    XChaCha20Poly1305::new(&Key::from(*key))
        .decrypt(&XNonce::from(nonce), Payload { msg: &data[24..], aad })
        .map(Zeroizing::new)
        .map_err(|_| anyhow!("record is damaged"))
}

fn derive(password: &str, salt: &[u8], mem: u32, passes: u32) -> Result<Zeroizing<[u8; 32]>> {
    ensure!((8..=1 << 21).contains(&mem) && (1..=64).contains(&passes), "bad key parameters");
    let params = Params::new(mem, passes, 1, Some(32)).map_err(|e| anyhow!("{e}"))?;
    let mut key = Zeroizing::new([0u8; 32]);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(password.as_bytes(), salt, &mut *key)
        .map_err(|e| anyhow!("{e}"))?;
    Ok(key)
}

fn lock(dir: &Path) -> Result<File> {
    let f = OpenOptions::new().create(true).truncate(false).write(true).open(dir.join("lock"))?;
    // A profile that was closed a moment ago may still be letting go of the file.
    for _ in 0..20 {
        if f.try_lock().is_ok() {
            return Ok(f);
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    bail!("this profile is already open")
}

fn private_dir(dir: &Path) -> Result<()> {
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn connect(path: &Path) -> Result<Connection> {
    let db = Connection::open(path)?;
    db.execute_batch(
        "PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA secure_delete=ON;
         CREATE TABLE IF NOT EXISTS head(id INTEGER PRIMARY KEY CHECK(id=1), salt BLOB, mem INTEGER, passes INTEGER, key BLOB);
         CREATE TABLE IF NOT EXISTS rec(id BLOB PRIMARY KEY, v BLOB NOT NULL) WITHOUT ROWID;",
    )?;
    Ok(db)
}

fn write_head(db: &Connection, password: &str, master: &[u8; 32]) -> Result<()> {
    let salt: [u8; 16] = crate::random();
    let kek = derive(password, &salt, MEM_KIB, PASSES)?;
    let wrapped = seal(&kek, b"chayka master key", master)?;
    db.execute(
        "INSERT INTO head VALUES(1,?1,?2,?3,?4) ON CONFLICT(id) DO UPDATE SET salt=?1, mem=?2, passes=?3, key=?4",
        params![salt.as_slice(), MEM_KIB, PASSES, wrapped],
    )?;
    Ok(())
}

fn read_head(db: &Connection, password: &str) -> Result<Zeroizing<[u8; 32]>> {
    let (salt, mem, passes, wrapped): (Vec<u8>, u32, u32, Vec<u8>) = db
        .query_row("SELECT salt, mem, passes, key FROM head", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .optional()?
        .context("this is not a Chayka profile")?;
    let kek = derive(password, &salt, mem, passes)?;
    let master = open(&kek, b"chayka master key", &wrapped).map_err(|_| anyhow!("wrong password"))?;
    Ok(Zeroizing::new(master.as_slice().try_into()?))
}

pub type Records = Vec<(String, Vec<u8>)>;

impl Store {
    pub fn exists(dir: &Path) -> bool {
        dir.join(DB).exists()
    }

    pub fn create(dir: &Path, password: &str) -> Result<Self> {
        private_dir(dir)?;
        let _lock = lock(dir)?;
        ensure!(!Self::exists(dir), "a profile already exists here");
        let tmp = dir.join("profile.new");
        let _ = fs::remove_file(&tmp);
        let master = Zeroizing::new(crate::random::<32>());
        {
            let db = connect(&tmp)?;
            write_head(&db, password, &master)?;
            db.close().map_err(|(_, e)| e)?;
        }
        fs::rename(&tmp, dir.join(DB))?;
        Ok(Self { db: Mutex::new(connect(&dir.join(DB))?), keys: Keys::new(&master), dir: dir.into(), _lock })
    }

    pub fn open(dir: &Path, password: &str) -> Result<(Self, Records)> {
        ensure!(Self::exists(dir), "there is no profile here");
        private_dir(dir)?;
        let _lock = lock(dir)?;
        let db = connect(&dir.join(DB))?;
        let keys = Keys::new(&*read_head(&db, password)?);
        let mut records = Vec::new();
        {
            let mut q = db.prepare("SELECT id, v FROM rec")?;
            let mut rows = q.query([])?;
            while let Some(row) = rows.next()? {
                let id: Vec<u8> = row.get(0)?;
                let sealed: Vec<u8> = row.get(1)?;
                match open(&keys.seal, &id, &sealed).and_then(|p| unpack(&p)) {
                    Ok(r) => records.push(r),
                    Err(e) => tracing::warn!("skipped a record: {e}"),
                }
            }
        }
        Ok((Self { db: Mutex::new(db), keys, dir: dir.into(), _lock }, records))
    }

    pub fn put<T: Serialize>(&self, key: &str, value: &T) -> Result<()> {
        let id = self.keys.row(key);
        let sealed = seal(&self.keys.seal, &id, &pack(key, &rmp_serde::to_vec_named(value)?))?;
        self.db().execute("INSERT OR REPLACE INTO rec VALUES(?1,?2)", params![id.as_slice(), sealed])?;
        Ok(())
    }

    pub fn del(&self, key: &str) -> Result<()> {
        self.db().execute("DELETE FROM rec WHERE id=?1", params![self.keys.row(key).as_slice()])?;
        Ok(())
    }

    pub fn change_password(&self, old: &str, new: &str) -> Result<()> {
        let db = self.db();
        let master = read_head(&db, old)?;
        write_head(&db, new, &master)?;
        db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
        Ok(())
    }

    pub fn backup(&self, to: &Path) -> Result<()> {
        ensure!(!to.exists(), "the file already exists");
        let to = to.to_str().context("unsupported path")?;
        self.db().execute("VACUUM INTO ?1", [to])?;
        Ok(())
    }

    pub fn restore(dir: &Path, from: &Path, password: &str) -> Result<()> {
        ensure!(!Self::exists(dir), "a profile already exists here");
        private_dir(dir)?;
        let tmp = dir.join("profile.new");
        fs::copy(from, &tmp)?;
        let check = (|| -> Result<()> {
            let db = connect(&tmp)?;
            read_head(&db, password)?;
            db.close().map_err(|(_, e)| e)?;
            Ok(())
        })();
        if let Err(e) = check {
            for ext in ["profile.new", "profile.new-wal", "profile.new-shm"] {
                let _ = fs::remove_file(dir.join(ext));
            }
            bail!(e);
        }
        fs::rename(&tmp, dir.join(DB))?;
        Ok(())
    }

    /// Destroys the wrapped key first: without it the rest is noise.
    pub fn wipe(&self) -> Result<()> {
        let db = self.db();
        db.execute_batch("UPDATE head SET key=zeroblob(72), salt=zeroblob(16); DELETE FROM rec; DELETE FROM head;")?;
        db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
        Ok(())
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn db(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.db.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Removes the files of a wiped profile after its `Store` is dropped.
pub fn remove_files(dir: &Path) {
    for f in ["profile.db", "profile.db-wal", "profile.db-shm", "lock"] {
        let _ = fs::remove_file(dir.join(f));
    }
    let _ = fs::remove_dir_all(dir.join("tor"));
}

fn pack(key: &str, value: &[u8]) -> Zeroizing<Vec<u8>> {
    let mut out = Vec::with_capacity(key.len() + value.len() + PAD + 6);
    out.extend_from_slice(&(key.len() as u16).to_be_bytes());
    out.extend_from_slice(&(value.len() as u32).to_be_bytes());
    out.extend_from_slice(key.as_bytes());
    out.extend_from_slice(value);
    out.resize(out.len().next_multiple_of(PAD), 0);
    Zeroizing::new(out)
}

fn unpack(p: &[u8]) -> Result<(String, Vec<u8>)> {
    ensure!(p.len() >= 6, "record is damaged");
    let k = u16::from_be_bytes([p[0], p[1]]) as usize;
    let v = u32::from_be_bytes([p[2], p[3], p[4], p[5]]) as usize;
    let key = p.get(6..6 + k).context("record is damaged")?;
    let value = p.get(6 + k..6 + k + v).context("record is damaged")?;
    Ok((String::from_utf8(key.to_vec())?, value.to_vec()))
}

pub fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    Ok(rmp_serde::from_slice(bytes)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_password_and_nothing_in_the_clear() {
        let d = tempfile::tempdir().unwrap();
        let s = Store::create(d.path(), "correct horse").unwrap();
        s.put("msg/1", &"TOPSECRETTEXT").unwrap();
        s.put("msg/2", &"second").unwrap();
        s.del("msg/2").unwrap();
        assert!(Store::open(d.path(), "correct horse").is_err(), "locked while open");
        drop(s);

        for f in fs::read_dir(d.path()).unwrap() {
            let raw = fs::read(f.unwrap().path()).unwrap();
            assert!(!raw.windows(9).any(|w| w == b"TOPSECRET"));
            assert!(!raw.windows(5).any(|w| w == b"msg/1"));
        }
        assert_eq!(Store::open(d.path(), "wrong").err().unwrap().to_string(), "wrong password");
        let (s, r) = Store::open(d.path(), "correct horse").unwrap();
        assert_eq!(r.len(), 1);
        assert_eq!(decode::<String>(&r[0].1).unwrap(), "TOPSECRETTEXT");
        s.change_password("correct horse", "new").unwrap();
        assert!(s.change_password("correct horse", "x").is_err());
        drop(s);
        assert!(Store::open(d.path(), "correct horse").is_err());
        assert!(Store::open(d.path(), "new").is_ok());
    }

    #[test]
    fn swapped_records_are_rejected() {
        let d = tempfile::tempdir().unwrap();
        let s = Store::create(d.path(), "p").unwrap();
        s.put("a", &1).unwrap();
        s.put("b", &2).unwrap();
        s.db().execute_batch("UPDATE rec SET v=(SELECT v FROM rec ORDER BY id LIMIT 1)").unwrap();
        drop(s);
        assert_eq!(Store::open(d.path(), "p").unwrap().1.len(), 1);
    }

    #[test]
    fn backup_restore_wipe() {
        let (a, b, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let s = Store::create(a.path(), "p").unwrap();
        s.put("k", &42).unwrap();
        let file = out.path().join("x.chayka");
        s.backup(&file).unwrap();
        assert!(Store::restore(b.path(), &file, "bad").is_err());
        assert!(!Store::exists(b.path()));
        Store::restore(b.path(), &file, "p").unwrap();
        assert_eq!(Store::open(b.path(), "p").unwrap().1.len(), 1);
        s.wipe().unwrap();
        drop(s);
        assert!(Store::open(a.path(), "p").is_err());
        remove_files(a.path());
        assert!(!Store::exists(a.path()));
    }
}
