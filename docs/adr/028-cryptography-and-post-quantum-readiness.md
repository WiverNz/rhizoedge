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

NIST published ML-KEM (FIPS 203), ML-DSA (FIPS 204) and SLH-DSA (FIPS 205) in
2024. Per secondary reports of NIST IR 8547 (final, October 2026), quantum-vulnerable
public-key algorithms are deprecated after 2030 and disallowed after 2035.
BSI TR-02102-1 (2026) is reported to recommend hybrid use of ML-KEM or ML-DSA
with a classical scheme, and allows hash-based signatures (SLH-DSA, XMSS, LMS) on their
own. The exact dates and wording come from secondary sources; check the
primary documents before quoting them as requirements.

### What the audit found (2026-12-23)

| Area | Before | Finding |
|---|---|---|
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
|---|---|---|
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
2. **TLS 1.3 only from the Hub to the Cloud, hybrid first.** The client offers
   `X25519MLKEM768` first (rustls `prefer-post-quantum`, tested) and refuses
   older TLS. Done.
3. **Nothing private crosses the internet in clear text.** The Hub refuses a
   Cloud address that is not HTTPS, or plain HTTP inside the local network
   (loopback, private address, single-label Docker name), at start and in the
   client. Done.
4. **One bearer token for every Cloud API route** under `/api/v1`. It is 256
   random bits from the OS generator, compared in constant time with `subtle`,
   kept only in ignored files, and rotated by `scripts/cloud_token.py --rotate`.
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
6. **Hardware roots stay classical.** ESP32 Secure Boot (RSA-3072 or ECDSA) and
   the RP2350 boot ROM (ECDSA) cannot run post-quantum algorithms. Against
   remote attackers, the application-level manifest check of §5 provides the
   post-quantum guarantee. Against physical attackers, Secure Boot (M14-014)
   stays classical until hardware offers more.
7. **MQTT over TLS (M14-011)** uses TLS 1.3 with X25519 now, and the hybrid group
   as soon as the Node's TLS library supports it; Mosquitto with OpenSSL 3.5
   already offers it. The Hub needs a rumqttc built on `rustls-webpki` 0.103.16
   or later; the TLS feature of 0.25.1 is switched off for that reason.
8. **Crypto agility.**
   - Every signature, token and hash field names its algorithm (`sha256`,
     `alg`, `key_id`).
   - A trust store holds the current and the next key for each algorithm.
   - The required set of algorithms is itself set by a signed manifest.
   - TLS groups follow the library, kept current by dependency updates.
   - Replacing an algorithm is a new entry, never a format change.
9. **Dependencies are audited.** `cargo audit` runs over every lockfile
   (workspace, `firmware/*`, `ui/rhizo-ui`) before a release and after each
   dependency change; a reachable advisory is fixed before the next deployment.
   Done on 2026-12-23: the workspace is clean; `chrono` is unmaintained without
   a replacement, and the ESP32 image's build-time `xmas-elf` waits for its parent.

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
