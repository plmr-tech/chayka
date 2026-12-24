# CHAYKA protocol, version 1

This text follows the code in `crates/chayka-core/src/`.

## Address

A user is an ed25519 key.
Its text form is a v3 onion service address without `.onion`, 56 characters.
An invite is `chayka:<address>-<pass>`. The pass is 80 random bits and can be replaced.

## Transport

- Every user runs an onion service on port 9559.
- Every outgoing connection gets its own Tor circuit.
- From the outside, Tor can be hidden inside Snowflake, obfs4 or WebTunnel.

## Handshake

The pattern is `Noise_XX_25519_ChaChaPoly_SHA256` with the prologue `chayka/1`. Static Noise keys are created anew for every connection.

| Step | Who | Contents |
|---|---|---|
| 1 | initiator | ML-KEM-768 encapsulation key |
| 2 | responder | ML-KEM ciphertext, identity key, signature |
| 3 | initiator | identity key, signature |

The signature covers the role, the static Noise key of the signer, the identity of the other side (initiator only), SHA-256 of the ML-KEM key and SHA-256 of the ciphertext.

The initiator hangs up if the answer comes from an identity it did not call.

## Message encryption

There are two layers. Both have to be broken to read anything.

1. **Inner.** Direction keys: `HKDF-SHA256(salt = Noise handshake hash, ML-KEM secret)`. Every frame has a new key: `key = HMAC(chain, 1)`, `chain = HMAC(chain, 2)`. The cipher is ChaCha20-Poly1305.
2. **Outer.** Noise transport with X25519 keys.

A frame is a 2-byte length and a ciphertext. Inside: a continuation flag, a length, data, zeros.
The size is padded to 512, 2048, 8192, 33,792 or 65,000 bytes.

## Packets

Encoded as MessagePack, up to 1 MB per packet.

- `Hello` is the first packet in both directions: whether the side knows the other one, its name, the pass, the text of the request.
- `Op` and `Ack` are operations with confirmation. The queue is kept on disk and survives a restart.
- `Typing`, `Ping` have no confirmation. `Ping` is sent after a random 20–42 seconds of silence.
- `FileGet`, `FileChunk`, `FileAck`, `FileStop` carry files. The window is 1 MB, a broken transfer continues where it stopped, the result is checked with SHA-256.

## Contact requests

A stranger with a wrong pass gets no answer.
The name of the owner is revealed only after consent.
Members of a shared group can send a request without a pass.

## Groups

Up to 32 members. Everyone sends every message to everyone directly.
Only the owner changes the list of members, and every version of the list has a higher number.
Members see the addresses of each other. Joining needs consent.

## Storage

- SQLite. One table: a record identifier and a ciphertext.
- The identifier is an HMAC of the record name, the cipher is XChaCha20-Poly1305, sizes are multiples of 256 bytes.
- The master key is random and wrapped with a key derived from the password: Argon2id, 256 MB, 3 passes.
- The identity key is stored only in this database. Tor receives it in memory.
