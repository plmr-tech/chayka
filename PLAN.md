# CHAYKA 0.1 plan

A messenger without servers. The idea: keep what qTox got right and remove its weak spots.

## What we found in qTox

| qTox problem | Where it shows | CHAYKA answer |
|---|---|---|
| A contact sees your IP | Tox architecture, direct UDP/TCP | Only onion services of Tor |
| No traffic masking, only SOCKS/HTTP proxies | `src/core/toxoptions.cpp` | Snowflake, obfs4, WebTunnel inside the app |
| KCI, no rekeying, no post-quantum protection | c-toxcore #426, #238, #2915 | Noise XX + ML-KEM-768, a new key for every message |
| Memory errors: use-after-free, double free, races | qTox #709, #710, #718 | Rust, `forbid(unsafe_code)` in the core |
| Profile files without restricted permissions | qTox #716 | The whole database is encrypted, the key comes from Argon2id |
| Long messages are split | qTox #724 | Messages of up to 64 KB in one piece |
| No deleting, no cancelling, no delivery time | qTox #598, #234, #407 | Edit, delete, cancel, time sent and delivered |
| No files in groups | qTox #628 | Files in groups |
| EXIF leaves with the photo | qTox #592 | Metadata is cut out before sending |
| A chat cannot be muted | qTox #445, #691 | Any chat can be muted |
| No working portable version | qTox #610, #726 | Portable zip |

## Decisions

- **Language:** Rust. No `unsafe` in the core.
- **Network:** Tor inside the process (Arti). The address of a user is their onion key.
- **Masking:** ready transports of the Tor Project (`lyrebird`). We do not invent our own.
- **Interface:** Tauri 2, plain HTML/CSS/JS, zero npm dependencies.
- **Storage:** SQLite, every record is encrypted.
- **No code is copied from qTox or toxcore.** There is no compatibility with the Tox network.

## Stages

1. [x] Project skeleton, licence, plan.
2. [x] Cryptography: identity, handshake, ratchet, tests.
3. [x] Storage: encrypted database, password, tests.
4. [x] Engine: contacts, messages, queue, groups, files, tests with two and three nodes.
5. [x] Tor and bridges. Checked over the real Tor network.
6. [x] Interface: light and dark theme.
7. [x] Windows package: installer and portable zip. Start checked.
8. [x] Arch Linux package: `.pkg.tar.zst` and PKGBUILD. Built and started in a clean Arch.
9. [x] Documents: README, protocol, threat model, comparison, CI.
10. [x] Self-review of the code and the final report.

## Not in 0.1

- Calls, video and screen sharing. qTox is stronger here for now. Tor has high latency, this needs a stage of its own.
- Delivery when the two are never online together. The message waits in the queue of the sender, as in qTox.
- An independent audit.
