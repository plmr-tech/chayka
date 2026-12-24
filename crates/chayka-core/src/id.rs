use std::{fmt, str::FromStr};

use anyhow::{Result, bail, ensure};
use data_encoding::{BASE32_NOPAD, HEXLOWER};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error as _};
use sha2::Sha256;
use sha3::{Digest, Sha3_256};

const ONION_VERSION: u8 = 3;

/// A user is an ed25519 public key. Its text form is the v3 onion address without `.onion`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PeerId(pub [u8; 32]);

impl PeerId {
    fn checksum(&self) -> [u8; 2] {
        let mut h = Sha3_256::new();
        h.update(b".onion checksum");
        h.update(self.0);
        h.update([ONION_VERSION]);
        let d = h.finalize();
        [d[0], d[1]]
    }

    pub fn onion(&self) -> String {
        format!("{self}.onion")
    }

    pub fn verify(&self, message: &[u8], signature: &[u8; 64]) -> Result<()> {
        let key = VerifyingKey::from_bytes(&self.0)?;
        ensure!(!key.is_weak(), "weak identity key");
        key.verify_strict(message, &Signature::from_bytes(signature))?;
        Ok(())
    }
}

impl fmt::Display for PeerId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut raw = [0u8; 35];
        raw[..32].copy_from_slice(&self.0);
        raw[32..34].copy_from_slice(&self.checksum());
        raw[34] = ONION_VERSION;
        f.write_str(&BASE32_NOPAD.encode(&raw).to_ascii_lowercase())
    }
}

impl fmt::Debug for PeerId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PeerId({}…)", &self.to_string()[..6])
    }
}

impl FromStr for PeerId {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self> {
        let raw = BASE32_NOPAD.decode(s.trim().to_ascii_uppercase().as_bytes())?;
        ensure!(raw.len() == 35 && raw[34] == ONION_VERSION, "bad address");
        let mut key = [0u8; 32];
        key.copy_from_slice(&raw[..32]);
        let id = PeerId(key);
        ensure!(id.checksum() == raw[32..34], "address has a typo");
        VerifyingKey::from_bytes(&key)?;
        Ok(id)
    }
}

impl Serialize for PeerId {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for PeerId {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d)?.parse().map_err(D::Error::custom)
    }
}

pub struct Identity {
    key: SigningKey,
}

impl Identity {
    pub fn generate() -> Self {
        Self::from_seed(&crate::random())
    }

    pub fn from_seed(seed: &[u8; 32]) -> Self {
        Self { key: SigningKey::from_bytes(seed) }
    }

    pub fn seed(&self) -> [u8; 32] {
        self.key.to_bytes()
    }

    pub fn id(&self) -> PeerId {
        PeerId(self.key.verifying_key().to_bytes())
    }

    pub fn sign(&self, message: &[u8]) -> [u8; 64] {
        self.key.sign(message).to_bytes()
    }
}

/// `chayka:<address>-<pass>`. The pass is a replaceable secret that filters contact requests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Invite {
    pub id: PeerId,
    pub pass: String,
}

impl Invite {
    pub fn new_pass() -> String {
        BASE32_NOPAD.encode(&crate::random::<10>()).to_ascii_lowercase()
    }
}

impl fmt::Display for Invite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "chayka:{}-{}", self.id, self.pass)
    }
}

impl FromStr for Invite {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self> {
        let s: String = s.chars().filter(|c| !c.is_whitespace()).collect();
        let s = s.strip_prefix("chayka:").unwrap_or(&s);
        let Some((id, pass)) = s.split_once('-') else { bail!("the invite is incomplete") };
        ensure!(pass.len() == 16 && pass.bytes().all(|b| b.is_ascii_alphanumeric()), "the invite is incomplete");
        Ok(Self { id: id.parse()?, pass: pass.to_ascii_lowercase() })
    }
}

/// The same 48 digits on both sides. People compare them out of band.
pub fn safety_code(a: &PeerId, b: &PeerId) -> String {
    let (lo, hi) = if a < b { (a, b) } else { (b, a) };
    let mut h = Sha256::digest([b"chayka safety code v1".as_slice(), &lo.0, &hi.0].concat());
    for _ in 0..4096 {
        h = Sha256::digest([h.as_slice(), &lo.0, &hi.0].concat());
    }
    h.chunks(4)
        .map(|c| format!("{:06}", u32::from_be_bytes([c[0], c[1], c[2], c[3]]) % 1_000_000))
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn hex(b: &[u8]) -> String {
    HEXLOWER.encode(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn address_round_trip_and_typo() {
        let id = Identity::generate().id();
        let s = id.to_string();
        assert_eq!(s.len(), 56);
        assert_eq!(s.parse::<PeerId>().unwrap(), id);
        let c = if s.starts_with('a') { "b" } else { "a" };
        assert!(format!("{c}{}", &s[1..]).parse::<PeerId>().is_err());
    }

    #[test]
    fn address_matches_tor() {
        let id = Identity::generate().id();
        let hs: tor_hscrypto::pk::HsId = id.onion().parse().unwrap();
        assert_eq!(hs.as_ref(), &id.0);
    }

    #[test]
    fn invite_round_trip() {
        let i = Invite { id: Identity::generate().id(), pass: Invite::new_pass() };
        assert_eq!(i.to_string().parse::<Invite>().unwrap(), i);
        assert_eq!(format!("  {}\n", i).parse::<Invite>().unwrap(), i);
        assert!(i.id.to_string().parse::<Invite>().is_err());
    }

    #[test]
    fn safety_code_is_symmetric() {
        let (a, b) = (Identity::generate().id(), Identity::generate().id());
        assert_eq!(safety_code(&a, &b), safety_code(&b, &a));
        assert_ne!(safety_code(&a, &b), safety_code(&a, &a));
    }
}
