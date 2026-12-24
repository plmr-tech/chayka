//! Handshake: Noise XX with fresh static keys, ML-KEM-768 on top, ed25519 identities signed inside.
//! Transport: Noise outside, a per-message symmetric ratchet keyed by ML-KEM inside.
//! Both layers have to be broken to read a message.

use std::sync::Arc;

use anyhow::{Context, Result, anyhow, ensure};
use chacha20poly1305::{ChaCha20Poly1305, Key, KeyInit, Nonce, aead::Aead};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use ml_kem::{
    EncapsulationKey, MlKem768,
    kem::{Decapsulate, Encapsulate, Kem, KeyExport, TryKeyInit},
};
use sha2::{Digest, Sha256};
use snow::{HandshakeState, StatelessTransportState};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use zeroize::Zeroizing;

use crate::id::{Identity, PeerId};

const PATTERN: &str = "Noise_XX_25519_ChaChaPoly_SHA256";
const PROLOGUE: &[u8] = b"chayka/1";
const EK_LEN: usize = 1184;
const CT_LEN: usize = 1088;
const BUCKETS: [usize; 5] = [512, 2048, 8192, 33_792, 65_000];
const TAGS: usize = 32;
const HEAD: usize = 3;
const MAX_DATA: usize = BUCKETS[BUCKETS.len() - 1] - HEAD;
pub const MAX_PACKET: usize = 1 << 20;

pub struct Session<R, W> {
    pub peer: PeerId,
    pub reader: Reader<R>,
    pub writer: Writer<W>,
}

struct Ratchet(Zeroizing<[u8; 32]>);

impl Ratchet {
    fn next(&mut self) -> Zeroizing<[u8; 32]> {
        let step = |tag: u8| -> Zeroizing<[u8; 32]> {
            let mut m = <Hmac<Sha256> as hmac::KeyInit>::new_from_slice(&*self.0).expect("any key length works");
            m.update(&[tag]);
            Zeroizing::new(m.finalize().into_bytes().into())
        };
        let (key, chain) = (step(1), step(2));
        self.0 = chain;
        key
    }
}

fn aead(key: &[u8; 32]) -> ChaCha20Poly1305 {
    ChaCha20Poly1305::new(&Key::from(*key))
}

pub struct Writer<W> {
    io: W,
    noise: Arc<StatelessTransportState>,
    ratchet: Ratchet,
    n: u64,
}

pub struct Reader<R> {
    io: R,
    noise: Arc<StatelessTransportState>,
    ratchet: Ratchet,
    n: u64,
}

impl<W: AsyncWrite + Unpin> Writer<W> {
    pub async fn send(&mut self, packet: &[u8]) -> Result<()> {
        ensure!(packet.len() <= MAX_PACKET, "packet is too large");
        let mut rest = packet;
        loop {
            let (part, tail) = rest.split_at(rest.len().min(MAX_DATA));
            rest = tail;
            let need = HEAD + part.len();
            let size = *BUCKETS.iter().find(|b| **b >= need).expect("part fits the largest bucket");
            let mut plain = Zeroizing::new(vec![0u8; size]);
            plain[0] = u8::from(!rest.is_empty());
            plain[1..3].copy_from_slice(&(part.len() as u16).to_be_bytes());
            plain[HEAD..need].copy_from_slice(part);

            let inner = aead(&self.ratchet.next())
                .encrypt(&Nonce::default(), plain.as_slice())
                .map_err(|_| anyhow!("encryption failed"))?;
            let mut wire = vec![0u8; 2 + inner.len() + 16];
            let len = self.noise.write_message(self.n, &inner, &mut wire[2..])?;
            self.n += 1;
            wire[..2].copy_from_slice(&(len as u16).to_be_bytes());
            self.io.write_all(&wire[..2 + len]).await?;
            if rest.is_empty() {
                break;
            }
        }
        self.io.flush().await?;
        Ok(())
    }
}

impl<R: AsyncRead + Unpin> Reader<R> {
    /// Not cancel safe: run it in its own task.
    pub async fn recv(&mut self) -> Result<Vec<u8>> {
        let mut packet = Vec::new();
        loop {
            let wire = read_frame(&mut self.io).await?;
            let mut inner = vec![0u8; wire.len()];
            let len = self.noise.read_message(self.n, &wire, &mut inner)?;
            self.n += 1;
            let plain = Zeroizing::new(
                aead(&self.ratchet.next())
                    .decrypt(&Nonce::default(), &inner[..len])
                    .map_err(|_| anyhow!("decryption failed"))?,
            );
            ensure!(plain.len() >= HEAD, "short frame");
            let size = u16::from_be_bytes([plain[1], plain[2]]) as usize;
            packet.extend_from_slice(plain.get(HEAD..HEAD + size).context("bad frame length")?);
            ensure!(packet.len() <= MAX_PACKET, "packet is too large");
            if plain[0] == 0 {
                return Ok(packet);
            }
            ensure!(size > 0, "empty fragment");
        }
    }
}

async fn read_frame<R: AsyncRead + Unpin>(io: &mut R) -> Result<Vec<u8>> {
    let len = io.read_u16().await? as usize;
    ensure!(len >= TAGS / 2, "short frame");
    let mut buf = vec![0u8; len];
    io.read_exact(&mut buf).await?;
    Ok(buf)
}

async fn hs_write<W: AsyncWrite + Unpin>(hs: &mut HandshakeState, io: &mut W, payload: &[u8]) -> Result<()> {
    let mut buf = vec![0u8; payload.len() + 256];
    let len = hs.write_message(payload, &mut buf)?;
    io.write_all(&(len as u16).to_be_bytes()).await?;
    io.write_all(&buf[..len]).await?;
    io.flush().await?;
    Ok(())
}

async fn hs_read<R: AsyncRead + Unpin>(hs: &mut HandshakeState, io: &mut R) -> Result<Vec<u8>> {
    let wire = read_frame(io).await?;
    let mut buf = vec![0u8; wire.len()];
    let len = hs.read_message(&wire, &mut buf)?;
    buf.truncate(len);
    Ok(buf)
}

fn claim(role: &str, noise_key: &[u8], peer: Option<&PeerId>, ek: &[u8], ct: &[u8]) -> Vec<u8> {
    let mut m = format!("chayka/1 {role}\0").into_bytes();
    m.extend_from_slice(noise_key);
    m.extend_from_slice(&peer.map(|p| p.0).unwrap_or_default());
    m.extend_from_slice(&Sha256::digest(ek));
    m.extend_from_slice(&Sha256::digest(ct));
    m
}

fn open_claim(payload: &[u8]) -> Result<(PeerId, [u8; 64])> {
    ensure!(payload.len() == 96, "bad identity payload");
    Ok((PeerId(payload[..32].try_into()?), payload[32..].try_into()?))
}

fn finish<R, W>(hs: HandshakeState, initiator: bool, peer: PeerId, secret: &[u8], r: R, w: W) -> Result<Session<R, W>> {
    let kdf = Hkdf::<Sha256>::new(Some(hs.get_handshake_hash()), secret);
    let key = |info: &[u8]| {
        let mut k = Zeroizing::new([0u8; 32]);
        kdf.expand(info, &mut *k).expect("32 bytes is a valid length");
        Ratchet(k)
    };
    let (i2r, r2i) = (key(b"chayka i2r"), key(b"chayka r2i"));
    let (tx, rx) = if initiator { (i2r, r2i) } else { (r2i, i2r) };
    let noise = Arc::new(hs.into_stateless_transport_mode()?);
    Ok(Session {
        peer,
        reader: Reader { io: r, noise: noise.clone(), ratchet: rx, n: 0 },
        writer: Writer { io: w, noise, ratchet: tx, n: 0 },
    })
}

pub async fn initiate<R, W>(me: &Identity, expected: PeerId, mut r: R, mut w: W) -> Result<Session<R, W>>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let builder = snow::Builder::new(PATTERN.parse()?);
    let local = builder.generate_keypair()?;
    let private = Zeroizing::new(local.private);
    let mut hs = builder.local_private_key(&private)?.prologue(PROLOGUE)?.build_initiator()?;

    let (dk, ek) = MlKem768::generate_keypair();
    let ek = ek.to_bytes();
    hs_write(&mut hs, &mut w, &ek).await?;

    let reply = hs_read(&mut hs, &mut r).await?;
    ensure!(reply.len() == CT_LEN + 96, "bad handshake reply");
    let (ct, identity) = reply.split_at(CT_LEN);
    let (peer, signature) = open_claim(identity)?;
    ensure!(peer == expected, "a different identity answered");
    let remote = hs.get_remote_static().context("no remote key")?;
    peer.verify(&claim("responder", remote, None, &ek, ct), &signature)?;

    let signature = me.sign(&claim("initiator", &local.public, Some(&peer), &ek, ct));
    hs_write(&mut hs, &mut w, &[me.id().0.as_slice(), &signature].concat()).await?;

    let secret = dk.decapsulate_slice(ct)?;
    finish(hs, true, peer, &secret, r, w)
}

pub async fn respond<R, W>(me: &Identity, mut r: R, mut w: W) -> Result<Session<R, W>>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let builder = snow::Builder::new(PATTERN.parse()?);
    let local = builder.generate_keypair()?;
    let private = Zeroizing::new(local.private);
    let mut hs = builder.local_private_key(&private)?.prologue(PROLOGUE)?.build_responder()?;

    let ek = hs_read(&mut hs, &mut r).await?;
    ensure!(ek.len() == EK_LEN, "bad handshake");
    let kem = EncapsulationKey::<MlKem768>::new_from_slice(&ek).map_err(|_| anyhow!("bad ML-KEM key"))?;
    let (ct, secret) = kem.encapsulate();

    let signature = me.sign(&claim("responder", &local.public, None, &ek, &ct));
    hs_write(&mut hs, &mut w, &[ct.as_slice(), &me.id().0, &signature].concat()).await?;

    let (peer, signature) = open_claim(&hs_read(&mut hs, &mut r).await?)?;
    let remote = hs.get_remote_static().context("no remote key")?;
    peer.verify(&claim("initiator", remote, Some(&me.id()), &ek, &ct), &signature)?;
    ensure!(peer != me.id(), "connected to self");
    finish(hs, false, peer, &secret, r, w)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{DuplexStream, ReadHalf, WriteHalf, duplex, split};

    type S = Session<ReadHalf<DuplexStream>, WriteHalf<DuplexStream>>;

    async fn pair(a: &Identity, b: &Identity) -> (S, S) {
        let (x, y) = duplex(1 << 18);
        let ((xr, xw), (yr, yw)) = (split(x), split(y));
        let (i, r) = tokio::join!(initiate(a, b.id(), xr, xw), respond(b, yr, yw));
        (i.unwrap(), r.unwrap())
    }

    #[tokio::test]
    async fn both_ways_and_identities() {
        let (a, b) = (Identity::generate(), Identity::generate());
        let (mut x, mut y) = pair(&a, &b).await;
        assert_eq!((x.peer, y.peer), (b.id(), a.id()));
        for size in [0, 1, 509, 510, 5000, MAX_DATA, MAX_DATA + 1, 200_000] {
            let m = vec![7u8; size];
            let (s, r) = tokio::join!(x.writer.send(&m), y.reader.recv());
            s.unwrap();
            assert_eq!(r.unwrap(), m);
            let (s, r) = tokio::join!(y.writer.send(&m), x.reader.recv());
            s.unwrap();
            assert_eq!(r.unwrap(), m);
        }
    }

    #[tokio::test]
    async fn wrong_identity_is_rejected() {
        let (a, b, c) = (Identity::generate(), Identity::generate(), Identity::generate());
        let (x, y) = duplex(1 << 16);
        let ((xr, xw), (yr, yw)) = (split(x), split(y));
        let (i, r) = tokio::join!(initiate(&a, c.id(), xr, xw), respond(&b, yr, yw));
        assert!(i.is_err());
        assert!(r.is_err());
    }

    #[tokio::test]
    async fn short_messages_look_the_same_on_the_wire() {
        let (a, b) = (Identity::generate(), Identity::generate());
        let (mut x, mut y) = pair(&a, &b).await;
        let mut sizes = vec![];
        for m in [&b"hi"[..], &[1u8; 400][..]] {
            x.writer.send(m).await.unwrap();
            sizes.push(read_frame(&mut y.reader.io).await.unwrap().len());
        }
        assert_eq!(sizes[0], sizes[1]);
        assert_eq!(sizes[0], BUCKETS[0] + TAGS);
    }

    #[tokio::test]
    async fn tampered_and_replayed_frames_fail() {
        let (a, b) = (Identity::generate(), Identity::generate());
        let (mut x, mut y) = pair(&a, &b).await;
        x.writer.send(b"one").await.unwrap();
        let mut frame = read_frame(&mut y.reader.io).await.unwrap();
        frame[40] ^= 1;
        let mut out = vec![0u8; frame.len()];
        assert!(y.reader.noise.read_message(0, &frame, &mut out).is_err());
        frame[40] ^= 1;
        assert!(y.reader.noise.read_message(0, &frame, &mut out).is_ok());
        assert!(y.reader.noise.read_message(1, &frame, &mut out).is_err());
    }

    #[test]
    fn ratchet_never_repeats() {
        let mut r = Ratchet(Zeroizing::new([1; 32]));
        let keys: std::collections::HashSet<_> = (0..1000).map(|_| *r.next()).collect();
        assert_eq!(keys.len(), 1000);
    }
}
