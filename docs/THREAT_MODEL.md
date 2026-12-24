# Threat model

> There has been no independent audit. Do not trust CHAYKA 0.1 with anything your life or freedom depends on.

## What it protects from

| Who | What they see |
|---|---|
| Provider, direct mode | That you use Tor. Not with whom or about what |
| Provider, masked mode | A stream that looks like a video call, noise or an ordinary website |
| Contact | Your CHAYKA address, your name, when you are online. Not your IP |
| Stranger with your address but no pass | That the address answers right now |
| Someone recording traffic for a future quantum computer | The contents are protected by ML-KEM-768 on top of X25519 |
| Someone who stole a computer that is switched off | The size of the database and the number of records. After that they have to guess the password through Argon2id |
| Contact sending a malicious file | Nothing is written to disk without your consent, the file name is cleaned |

## What it does not protect from

- **An infected computer.** A program with your rights sees everything you see.
- **An observer at both ends of the Tor network.** They can match the timing of the traffic.
- **Signatures.** The handshake is signed by the identity, the messages themselves carry no separate signature.
- **The other person.** Deletion and disappearing messages are a request to their program. They do not stop a screenshot.
- **A compromise during a session.** A new key exchange happens with a new connection, not after every reply.
- **Downloaded files.** They lie on disk as they are, not encrypted.
- **Blocking of Snowflake and public bridges.** They get blocked too. Then you need bridges of your own.
- **Anonymity inside a group.** Members see the addresses of each other.

## Report a vulnerability

hello@plmr.tech
