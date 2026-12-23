# ADR-026 - Signed firmware updates for Nodes

## Status

**Accepted** by the owner - 2026-12-22. The two slots exist (M13-026). No OTA code
exists yet. Design and sources:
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
