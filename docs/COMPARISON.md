# CHAYKA 0.1 and qTox

Compared with TokTok/qTox and c-toxcore as of 24 December 2026. The numbers refer to their issue trackers.

| | qTox | CHAYKA |
|---|---|---|
| Language | C++, about 58 thousand lines, and C in toxcore | Rust, `unsafe` is forbidden in our code |
| Does a contact see your IP | Yes, with a direct connection | No |
| Traffic masking | No, only SOCKS5 and HTTP proxies | Snowflake, obfs4, WebTunnel |
| Post-quantum key exchange | No (c-toxcore #2915) | ML-KEM-768 together with X25519 |
| Session rekeying | No (c-toxcore #238) | For every frame |
| KCI | Open (c-toxcore #426) | Fresh Noise keys and an identity signature |
| Long messages | Split after 1371 bytes (#724) | Up to 64 KB in one piece |
| Editing | No | Yes |
| Deleting | No (#598) | For everyone or for yourself |
| Time sent and delivered | One of them (#407) | Both, and the time of reading |
| Files in groups | No (#628) | Yes |
| Photo metadata | Kept (#592) | Cut out |
| Mute a chat | No (#445, #691) | Yes |
| Delivery when the two are never online together | No | No |
| **Voice, video, screen** | **Yes** | **No** |
| **macOS, FreeBSD, Flatpak** | **Yes** | **No** |
| **Translations** | **Dozens of languages** | **English only** |
| **File speed** | **Speed of a direct link** | **Speed of Tor** |
| Independent audit | No (c-toxcore #2337) | No |

CHAYKA is not compatible with the Tox network and contains no qTox code.
