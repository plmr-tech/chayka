<p align="center"><img src="app/icons/128x128.png" width="96" alt=""></p>
<h1 align="center">CHAYKA</h1>
<p align="center">A messenger without servers. Your contact never sees your IP. Your provider never sees that it is a messenger.</p>

![CHAYKA window](docs/img/chat-light.png)

## 🗡 Why

qTox proved that a messenger needs no servers.
But it gives your IP address to every contact and does not hide that you are talking.
CHAYKA fixes both.

## ✨ Features

- 🧅 Everything goes through Tor. There are no direct connections.
- 🎭 Traffic masking: Snowflake, obfs4, WebTunnel.
- 🔐 Post-quantum protection: X25519 together with ML-KEM-768.
- 💬 Private chats and groups of up to 32 people.
- ✏️ Edit, delete, reply, react, disappearing messages.
- 📎 Files of any size, resumed after a break.
- 📷 Location and camera data are cut out of photos before sending.
- 🗄 All history on disk is encrypted with your password.
- 🦀 Rust with no `unsafe` in our code. Zero npm dependencies.

## 📦 Install

Packages: [Releases](https://github.com/plmr-tech/chayka/releases/latest).

**Windows 10 and 11**

Download `Chayka-0.1.0-windows-x64-setup.exe` and run it.
Without installing: unpack `Chayka-0.1.0-windows-x64-portable.zip`, the profile stays in the `chayka-data` folder.
The installer is not signed, so SmartScreen will warn you.

**Arch Linux**

```bash
sudo pacman -U chayka-0.1.0-1-x86_64.pkg.tar.zst
```

## 🚀 First conversation

1. Create a profile and choose how to reach the network.
2. Wait for the green dot. The first start takes up to a couple of minutes.
3. Press “+”, then “My invite”, and send it to a friend.
4. The friend pastes it into “Add a contact”.
5. Accept the request and compare the safety code.

Both of you have to be online. Otherwise the message waits in the queue.

## 🧪 Two profiles on one computer

```bash
chayka --profile ./ann
chayka --profile ./bob
```

## 🔍 How it works

- [Protocol](docs/PROTOCOL.md)
- [Threat model](docs/THREAT_MODEL.md)
- [Comparison with qTox](docs/COMPARISON.md)

## ⚠️ Honestly

- There has been no independent audit.
- There are no calls, video or screen sharing. qTox has them.
- It is not compatible with the Tox network.

## 🛠 Build

```bash
cargo test -p chayka-core
powershell -File packaging/windows/build.ps1    # Windows
packaging/arch/build.sh                         # Arch Linux
```

Check over the real Tor network:

```bash
cargo run --release -p chayka-core --example tor_pair -- snowflake path/to/lyrebird
cargo run --release -p chayka-core --example tor_restart -- path/to/lyrebird
```

## 📄 License

[MIT](LICENSE).
Third-party parts: `lyrebird` (Tor Project), Manrope and Cormorant fonts (OFL).
