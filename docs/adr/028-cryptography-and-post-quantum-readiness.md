# ADR-028 - Cryptography and post-quantum readiness

## Status

**Accepted** for the prototype - 2026-12-23, by the owner's instruction to audit and
decide. Amends [ADR-026](026-node-firmware-updates.md) §2 (firmware signatures).
Builds on [ADR-027](027-management-authority-and-security.md) and the
[threat model](../architecture/threat-model.md).

## Context

A quantum computer able to run Shor's algorithm breaks RSA, ECDH, ECDSA and
EdDSA. Two consequences matter here:

- **Harvest now, decrypt later.** Traffic recorded today can be read later if
  its key exchange was classical. Only traffic that leaves the local network is
  at risk in this design.
- **Long-lived trust anchors.** A Node in a pot for ten years verifies firmware
  with keys chosen now.

Checked against the primary documents on 2026-12-23:

- [NIST IR 8547](https://csrc.nist.gov/pubs/ir/8547/final), *Transition to
  Post-Quantum Cryptography Standards*, final, 27 October 2026. Table 2: ECDSA
  and RSA at 112 and at 128 bits of security, and EdDSA, are "deprecated after
  2030" and "disallowed after 2035"; the same for finite-field and elliptic-curve
  DH, MQV and RSA key establishment. Section 3.2 accepts PQC-classical hybrids
  as a hedge, expected to be temporary. A composite key exchange can be
  FIPS 140-validated if one input is approved. Federal systems must support
  TLS 1.3 by 2 January 2030 (OMB M-26-15).
- [FIPS 205](https://csrc.nist.gov/pubs/fips/205/final), *Stateless Hash-Based
  Digital Signature Standard*, 13 August 2024. Table 2: SLH-DSA-SHA2-128s has a
  32-byte public key, 7,856-byte signatures and security category 1. It defines
  a pure and a pre-hash form and a context string of up to 255 bytes.
- [rustls manual, defaults](https://rustls.dev/docs/rustls/manual/_05_defaults/index.html),
  for 0.24: with aws-lc-rs, `X25519MLKEM768` is "the highest-priority key
  exchange algorithm by default". In 0.23, which this project uses, the
  `prefer-post-quantum` feature does that (checked in the 0.23.46 source).
- BSI TR-02102-1 (2026) could not be read in the primary text here. Secondary
  reports say it recommends hybrid ML-KEM or ML-DSA with a classical scheme and
  allows hash-based signatures on their own. Confirm before quoting it as a
  requirement.

### What the audit found (2026-12-23)

| Area | Before | Finding |
| --- | --- | --- |
| Hub to Cloud | reqwest, rustls 0.23.43 on aws-lc-rs, TLS 1.2 and 1.3 | Hybrid `X25519MLKEM768` offered last, so handshakes stayed classical; four rustls advisories, one a downgrade to classical key exchange (RUSTSEC-2026-0349) |
| Cloud API token | Only on photo routes; hand-written constant-time compare | History, nodes and plants readable and writable without it |
| Cloud address | Plain HTTP to any host accepted | A token and history could cross the internet in clear text |
| 401 from the Cloud | Treated as a refusal of the data | A wrong token set history aside for good (a bug found while fixing the above) |
| Bench PostgreSQL | Default password `rhizo`, port on 127.0.0.1 | Only the Cloud API needs it |
| Dependencies (`cargo audit`) | 23 advisories in the workspace, 3 in each firmware lockfile | serde_json stack overflow on untrusted JSON (RUSTSEC-2026-0650), reachable from MQTT and the API; old `rustls-webpki` through rumqttc's unused TLS feature |
| MQTT | Plain TCP on the local network, random passwords hashed by Mosquitto | Known, accepted on a trusted network (ADR-027); passwords visible to anyone on the LAN |
| Hub REST API | No login, loopback only | Unchanged (ADR-027) |
| Node secrets | NVS without flash encryption, Secure Boot off | Physical access reads Wi-Fi and MQTT secrets (M14-014) |
| Photo integrity | SHA-256 | Fine: 128-bit security even against Grover's algorithm |
| Firmware signatures | Ed25519 only, not implemented | Deprecated after 2030 by NIST IR 8547; changing it before code exists is free |

### Device limits measured

Verify-only code size with the RustCrypto crates (`opt-level = "s"`, LTO),
2026-12-23:

| Verifier | RP2350 (Thumb) | ESP32-C3 (RISC-V) |
| --- | --- | --- |
| Ed25519 (`ed25519-compact`, `opt_size`) | ~18 KB | ~25 KB |
| SLH-DSA-SHA2-128s (`slh-dsa` 0.2) | ~16 KB | ~24 KB |
| ML-DSA-65 (`ml-dsa` 0.1) | ~17 KB | ~18 KB |
| Ed25519 + SLH-DSA | ~33 KB | ~50 KB |

The ESP32-C3 slot has about 230 KB free. The running ESP32-C3 has at least
157 KB of free heap but only about 3 KB of unused stack in its main task, so a
verifier runs in its own task with a sized stack. Verification time on the
boards is not measured. In the literature it is milliseconds for Ed25519 and
ML-DSA and tens of milliseconds for SLH-DSA-128s at these clock rates, which
is acceptable once per update. Signature sizes: Ed25519 64 B, SLH-DSA-128s
7,856 B, ML-DSA-65 3,309 B. Public keys: 32 B, 32 B and 1,952 B.

On-device key exchange: ESP-IDF's mbedTLS 3.6 has no ML-KEM, and the RP2350
image has no TLS yet. Hybrid TLS on the Nodes waits for their libraries.

## Decision

1. **No cryptography of our own.** Only maintained, standard libraries:
   rustls with aws-lc-rs on hosts, RustCrypto crates (`sha2`, `subtle`, and
   later `ed25519-compact`, `slh-dsa`) on hosts and Nodes, ESP-IDF's mbedTLS for
   Node TLS, and OpenSSL 3.5 or later for offline signing.
2. **TLS 1.3 only from the Hub to the Cloud, hybrid first, measured.** One TLS
   configuration (`tls_config`) serves every Cloud request: TLS 1.3 only,
   aws-lc-rs, the platform's trust store, and `X25519MLKEM768` offered first.
   - Tests complete real handshakes against a local rustls server and read the
     group the server negotiated: `X25519MLKEM768` even against a server that
     prefers X25519.
   - A handshake with a public server (cloudflare.com, 2026-12-23, ignored
     test) negotiated `X25519MLKEM768` with the post-quantum-only configuration.
   - **Production switch:** `cloud.require_post_quantum = true` offers only the
     hybrid group, so a server without it is refused before anything is sent;
     the test shows the refusal. The default still falls back to X25519 for a
     server that lacks the hybrid group. Production turns the switch on once
     its Cloud endpoint has the hybrid group. Done.
3. **No plain HTTP unless a trusted local bench says so.** HTTPS is the only
   default. `cloud.plain_http_on_local_network = true` allows plain HTTP, and
   then only to loopback, a private address or a Docker service name. It
   contradicts `require_post_quantum`, and the Hub refuses that combination at
   start. Only the local Compose files set it. Done.
4. **One bearer token for every Cloud API route** under `/api/v1`. It is 256
   random bits from the OS generator, compared in constant time with `subtle`,
   kept only in ignored files, and rotated by `scripts/dev/cloud_token.py --rotate`.
   A refused token (401 or 403) keeps data waiting instead of setting it aside.
   Done. Per-Hub credentials or mutual TLS come with several Hubs (M14-015).
5. **Firmware manifests carry a list of signatures.** Each entry has an
   algorithm id and a key id. A Node accepts an image only if **Ed25519 and
   SLH-DSA-SHA2-128s** both verify against keys in its trust store. Reasons:
   - SLH-DSA rests on the hash function alone, is stateless (unlike LMS and XMSS,
     where reusing a state is fatal), has a 32-byte public key and needs little RAM.
   - Ed25519 stays as protection against defects in a young implementation, and
     can be dropped by policy when NIST disallows it.
   - ML-DSA is not used for firmware because of its keys, RAM and stack; it is
     the candidate for online signatures such as management commands (M14-012).
   - Signing is offline with OpenSSL; Nodes verify with RustCrypto.
   - M13-025 needs test vectors across both implementations.
   This replaces "Ed25519" in ADR-026 §2.
6. **Post-quantum OTA signatures do not make Secure Boot post-quantum.** ESP32
   Secure Boot (RSA-3072 or ECDSA) and the RP2350 boot ROM (ECDSA) can only
   check classical signatures.
   - The manifest check of §5 protects the path over the network. It runs in
     the firmware that Secure Boot started.
   - Someone who can forge the classical boot signature, with a quantum
     computer or the key, can start other firmware that skips that check.
   - The chain is therefore only as strong as its classical start: the boot
     signing key is kept offline like the release keys.
   - Physical protection (M14-014) stays classical until the chips offer more.
     Claims say "post-quantum OTA", never "post-quantum boot".
   - SLH-DSA is used in its pure form with the fixed context string
     `rhizo-edge/firmware-manifest/v1`, so a signature cannot be reused for
     another purpose.
   - Downgrade and key-substitution protection and the performance tests are
     acceptance criteria of M13-025.
7. **MQTT over TLS (M14-011) is mandatory before any use outside the trusted
   local bench**: another network, shared Wi-Fi, remote access, or a Node or Hub
   that others can reach.
   - It uses TLS 1.3 with X25519 now, and the hybrid group as soon as the Node's
     TLS library supports it; Mosquitto with OpenSSL 3.5 already offers it.
   - It gets the same refuse-classical switch as the Cloud client.
   - The Hub needs a rumqttc built on `rustls-webpki` 0.103.16 or later; the
     TLS feature of 0.25.1 is switched off for that reason.
   - Until then the broker's passwords and messages are readable on the local
     network.
8. **Crypto agility.**
   - Every signature, token and hash field names its algorithm (`sha256`,
     `alg`, `key_id`).
   - A trust store holds the current and the next key for each algorithm.
   - The required set of algorithms is itself set by a signed manifest.
   - TLS groups follow the library, kept current by dependency updates.
   - Replacing an algorithm is a new entry, never a format change.
9. **Dependencies are audited automatically.** `.github/workflows/audit.yml`
   runs `cargo audit` over every tracked `Cargo.lock`: on each change to a
   manifest or lockfile, and weekly for new advisories. A vulnerability fails
   it. An ignore needs a line in `.cargo/audit.toml` with its risk and the
   condition that ends it. Locally, every lockfile passes on 2026-12-23.

### Remaining advisories (2026-12-23)

| Crate | Where | Kind | Risk here | Ends when |
| --- | --- | --- | --- | --- |
| `xmas-elf` 0.9.1, RUSTSEC-2025-0018 | ESP32 image, build only (`embuild`) | Vulnerability, ignored in `.cargo/audit.toml` | Out-of-bounds read on a malformed ELF; it reads only ELF files our own build produced, on the developer's machine | `embuild` uses `xmas-elf` 0.10 or later |
| `heapless` 0.8.0, RUSTSEC-2026-0574 to -0582 | ESP32 image, through `embassy-sync` 0.7.2 of `esp-idf-hal` 0.46.2 | Unsound | Use-after-free and ordering bugs in `IndexMap`, `Deque`, `Spsc`, `SortedLinkedList` and the Treiber stack. Our code does not use them; `esp-idf-hal` uses `embassy-sync` channels. Risk low, not zero | `esp-idf-hal` moves to `heapless` 0.9.4 or later (the 0.9 line is updated) |
| `rustix` 1.1.4, RUSTSEC-2026-0486 | ESP32 build tools | Unsound | Host build only, not on a Node | Its parents update |
| `chrono` 0.4.x, RUSTSEC-2026-0543 | Workspace, firmware, UI | Unmaintained | No known defect; date formatting at the Hub and UI | A maintained successor is chosen, or maintenance resumes |
| `paste`, `bare-metal`, `proc-macro-error2` | RP2350 image and UI, compile time | Unmaintained | Macros at compile time only | Their parents drop them |

## Not now

- Post-quantum TLS on the Nodes and the broker. It waits for mbedTLS and
  embedded TLS support, and the traffic stays on the local network.
- ML-KEM or ML-DSA in application code. No use needs them yet.
- Encryption at rest of the Hub database. Use disk encryption of the host.
- Stateful hash-based signatures (LMS, XMSS). Their state handling is a risk
  without a hardware security module.

## Consequences

- An image grows by about 50 KB and a manifest by about 8 KB, within the slot.
- The offline release key is two keys: Ed25519 and SLH-DSA. Both must be kept
  and backed up.
- A Cloud reached over the internet needs HTTPS; a server that offers
  `X25519MLKEM768`, as current Go and OpenSSL do, gets post-quantum key
  exchange with no change here.
- Upgrading rumqttc is a precondition of MQTT over TLS.
- The bench and the test topology set `cloud.plain_http_on_local_network`
  explicitly. Any other setup needs HTTPS.
