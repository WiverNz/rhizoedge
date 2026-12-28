# ADR-026 - Signed firmware updates for Nodes

## Status

**Accepted** by the owner - 2026-12-22. The two slots exist (M13-026). Implemented
for the ESP32-C3 on 2026-12-24 and verified in software only; see
[Implementation](#implementation-2026-12-24). Design and sources:
[Node OTA](../architecture/node-ota.md).

## Context

Every change needs a USB cable today. Boards from two chip families have
different boot mechanisms, and the pump must stay safe throughout. The Hub may be
compromised, so it cannot be the one who vouches for firmware.

## Decision

1. Two application slots with automatic rollback on every platform.
2. One signed manifest format, checked by shared `node-app` code. The keys stay
   offline. The Hub stores and forwards. *Amended 2026-12-23 by
   [ADR-028](028-cryptography-and-post-quantum-readiness.md): two signatures,
   Ed25519 and SLH-DSA-SHA2-128s, both required.*
3. One trait for slot access. ESP32 uses ESP-IDF OTA. RP2350 uses
   `embassy-boot-rp` or the boot ROM, decided by a test on the board.
4. The command travels over MQTT, the image over local read-only HTTP.
5. The pump is disabled from acceptance to confirmation, and after each start as
   today. The image is confirmed only after a self-test and before any sleep.
6. Only newer releases are accepted. A downgrade needs a signed permit for one
   Node or a USB cable.
7. Stored state stays readable by the previous release. An update or a rollback never
   clears the daily limit: a record that is missing afterwards counts as used up.
8. Hub updates are a separate mechanism.
9. Secure Boot and eFuse anti-rollback are a later, separate decision.

## Alternatives considered

Images over MQTT, ESP-IDF signing alone, a recovery image with one slot, and
differential updates. Reasons are in the design document.

## Consequences

- Each ESP32 needs one USB flash with the new partition table **and our own
  bootloader**, because `espflash` alone writes one without rollback. The ESP32-C3 has it.
- A slot leaves about 12 to 14 % free above today's images. Image size becomes a
  release criterion.
- Losing the signing key ends updates over the air. USB remains.
- Until Secure Boot is on, physical access defeats the signature.

## Implementation, 2026-12-24

Choices made while building it. The decisions above stand.

- **Shared code is a crate of its own, `crates/firmware` (`rhizo-firmware`)**, not
  `node-app`: the manifest, both signature checks, the install rules and the update
  state machine (`rhizo_firmware::update::Updater`) are `no_std` and used unchanged
  by the ESP32 image, the simulator and the Hub's registry. A chip family implements
  `FirmwareSlot` and `RecordStore` only (decision 3).
- **Commands on one topic, `commands/manage`; progress in `node.status`** as `update`,
  answers to `diagnostics` on `diagnostics` (MQTT v1 §5.18). `commands/result` stays
  water-shaped and is not used for management.
- **The image travels from the Hub's existing Node-facing listener** (`ingest`, port
  8091 on the bench) with a bearer token per command, not from a third port.
  Decision 4's "read-only" holds: the listener serves no admin route.
- **Images are stored in SQLite** (`firmware_images`), not in a folder: one
  transaction per import, covered by the existing backup. At most six releases per
  board are kept, plus those in use.
- **The update record is a separate NVS key** (`ota_record`), so an older image that
  rewrites its stored state cannot drop it (decision 7).
- **Release number** = build time in minutes since 2026-01-01, set by
  `scripts/firmware/firmware-release.py`; security epoch 1.
- **Rollback by request** returns once to the image this Node confirmed before. Any
  other downgrade needs USB until the signed permit of decision 6 exists.
- **Image size:** `std` is built without backtraces and the release profile uses
  LTO with one codegen unit: 1,685,376 bytes, 14.3 % of a slot free (2026-12-24).
- **Signing** is offline with OpenSSL (`scripts/firmware/firmware-release.py`); development keys
  in `local/secrets/firmware/`, public keys in `crates/firmware/keys/trust.json`.

Not yet done: everything that needs a board (rollback, power cuts, the pump output
during an update, time and memory of the check), key rotation through a signed
manifest, the recovery permit, RP2350 (M13-028), staged rollout (M13-029).
