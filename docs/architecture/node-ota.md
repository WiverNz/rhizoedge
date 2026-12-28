# Secure firmware updates for Nodes

**Status:** accepted ([ADR-026](../adr/026-node-firmware-updates.md)). The two slots are
built and run on the ESP32-C3 since 2026-12-22 (M13-026). The update client, the Hub
registry and the UI exist since 2026-12-24, verified in software and in the simulator,
not on a board ([implementation](../adr/026-node-firmware-updates.md#implementation-2026-12-24),
[operation](../operations/firmware-updates.md)). Sources were read on 2026-12-22.

## What our boards allow

All five boards have 4 MB of flash ([DFRobot][df], [Olimex][olimex],
[Seeed][seeed]; the C3-DevKitM-1 and Pico 2 WH from our inventory).

| Board | Mechanism | Automatic rollback | Secure Boot | USB recovery |
| --- | --- | --- | --- | --- |
| ESP32-C3-DevKitM-1 | ESP-IDF, two app slots | Yes, with bootloader rollback enabled | v2, RSA-3072, chip v0.3 or newer. Ours is v1.1 | Yes |
| FireBeetle 2 ESP32-C6 | the same | Yes | v2, RSA-3072 or ECDSA | Yes |
| XIAO ESP32-C6 | the same | Yes | the same | Yes |
| Olimex ESP32-C6-DevKit-Lipo | the same | Yes | the same | Yes |
| Raspberry Pi Pico 2 W | RP2350 boot ROM A/B partitions, or `embassy-boot-rp` | Yes, two variants below | Signed boot through OTP | Yes, BOOTSEL |

On our hardware only the two slots of the ESP32-C3 have been tried. No rollback has.

### ESP32 (ESP-IDF v5.5.1, `esp-idf-svc` 0.52.1)

- The new image starts once as `PENDING_VERIFY`. If it is not confirmed, the
  next start returns to the old image. A power loss during the first start also
  rolls back ([OTA][idf-ota]).
- Waking from deep sleep is a start as well. **The image must be confirmed
  before the first sleep.**
- `esp-idf-svc` has the calls we need: `initiate_update`, `write`, `activate`,
  `mark_running_slot_valid`, `mark_running_slot_invalid_and_reboot`
  ([source][svc-ota]).
- OTA cannot replace the bootloader ([bootloader][idf-boot]). A bootloader option
  such as rollback therefore has to be right at the USB flash.

Layout for every ESP32 board with 4 MB
([`partitions.csv`](../../firmware/esp32-node/partitions.csv)). NVS keeps the place it had
with one slot, so identity, daily total and calibration survive. With NVS there, no larger
pair of slots fits:

| Partition | Offset | Size |
| --- | --- | --- |
| `otadata` | `0xd000` | `0x2000` |
| `phy_init` | `0xf000` | `0x1000` |
| `ota_0` | `0x10000` | `0x1e0000` (1,966,080 bytes) |
| `ota_1` | `0x1f0000` | `0x1e0000` |
| `nvs` | `0x3d0000` | `0x30000` |

| Image today | Size | Free in a slot |
| --- | --- | --- |
| ESP32-C3 | 1,705,984 bytes | 13.2 % |
| ESP32-C6 | 1,751,056 bytes | 10.9 % |

**This is the main hardware limit.** Measured on 2026-12-22 with throwaway ESP32-C3
builds, none of it is in the firmware:

| Build | Image | Free in a slot |
| --- | --- | --- |
| Today | 1,705,984 bytes | 13.2 % |
| With HTTPS client, OTA calls and Ed25519 (`ed25519-compact`, `opt_size`) | 1,783,552 bytes | 9.3 % |
| The same, `std` built without backtraces | 1,625,200 bytes | 17.3 % |

- The TLS code is already in the image through the MQTT client, so MQTT over TLS
  costs little flash. It costs RAM: about 170 KB of heap is free after the start,
  and the need of a TLS session is still to be measured.
- `ed25519-compact` without `opt_size` adds 834 KB and does not fit.
- The drivers for the ordered sensors are already included.
- The ESP32-C6 has about 45 KB less room. Building `std` without backtraces is the first
  reserve to use, at the cost of less detail after a panic. After that, fewer ESP-IDF
  features or a board with 8 MB.
- CI fails when an image leaves less than 5 % free (`scripts/firmware/firmware-size.py`).

Measured on 2026-12-24 with the update client in the image (HTTP client, ESP-IDF
OTA, Ed25519 and SLH-DSA-SHA2-128s, the update state machine, diagnostics):

| Build | Image | Free in a slot |
| --- | --- | --- |
| Release profile as before | 1,985,696 bytes | -1.0 %, does not fit |
| `std` without backtraces | 1,844,336 bytes | 6.2 % |
| Also LTO and one codegen unit (**adopted**) | 1,685,376 bytes | 14.3 % |

### Raspberry Pi Pico 2 W

**Decided and running since 2026-12-27 (M13-028):** [`embassy-boot-rp`][eboot]
0.10 with embassy-boot 0.7, in the workspace `firmware/rp2350-boot`. The boot
ROM's A/B "try before you buy" ([official example][pico-ota]) was not chosen: the image must buy within
16.7 s, and Wi-Fi, MQTT and a Hub answer took 9 to 19 s on the board; under its
address translation the state store would also see only its own partition.
embassy-boot confirms (`mark_booted`) when the shared `Updater` says so, after
the same self-test as on ESP32, with no ROM deadline.

| Region | Offset | Size |
| --- | --- | --- |
| bootloader (about 8 KiB used) | `0x000000` | 64 KiB |
| `BOOTLOADER_STATE` (magic and swap progress) | `0x010000` | 8 KiB |
| `ACTIVE`, the image links here | `0x012000` | 1536 KiB |
| `DFU` (`ACTIVE` plus one 4 KiB page) | `0x192000` | 1540 KiB |
| free | `0x313000` | 876 KiB |
| update record (`OtaRecord`) | `0x3ee000` | 8 KiB |
| Node state (provisioning, configuration, calibrations) | `0x3f0000` | 64 KiB |

The image is about 1.05 MB, so `ACTIVE` leaves about 470 KiB to grow. The
download goes into `DFU`; the swap magic is set only after the size, SHA-256,
both signatures, board, chip, slot size, release and security epoch are checked
and `DFU` is read back. The bootloader then swaps page by page and records each
step in `BOOTLOADER_STATE`, so a reset resumes it. A start that ends before
`mark_booted` makes the bootloader revert.

embassy-boot's swap leaves the replaced image one page up in `DFU` (page `k`
in `DFU` page `k + 1`). A requested rollback therefore asks the bootloader to
**revert**: the swap magic with every swap step marked done. A plain swap from
`DFU` page 0 would assemble a mixed image (seen on the board before the fix).
The rollback is offered only when `DFU` page 0 equals `ACTIVE` page 0 and the
next page holds a vector table, which is that layout; after a failed or
cancelled download it is refused (`no_previous_image`).

Recovery stays BOOTSEL and picotool, which write the bootloader, an erased
`BOOTLOADER_STATE` and the image (`firmware/README.md`). Not done: signed boot
through OTP, and a power cut in each phase (procedure in
[firmware updates](../operations/firmware-updates.md#pico-2-w-power-cut-check)).

## Common design

```mermaid
flowchart LR
  D[Developer or CI] -->|build| S[Offline signing]
  S -->|image, manifest, signature| R[Artifact registry on the Hub]
  R -->|HTTP, local network| N[Node]
  N -->|state and progress over MQTT| H[Hub program]
  H --> R
```

`node-app` gets one trait, `FirmwareSlot`, with `begin`, `write`, `finish`,
`activate`, `confirm` and `reject`. All decisions are in the shared,
host-tested code. Each firmware family implements only the slot access.

### Signed manifest

```json
{
  "schema": 1,
  "product": "rhizo-node",
  "version": "0.1.3",
  "release": 17,
  "security_epoch": 3,
  "board": "firebeetle2-esp32c6",
  "board_revisions": ["1.0"],
  "chip": "esp32c6",
  "min_chip_revision": "0.0",
  "layout": 2,
  "size": 1727328,
  "sha256": "9f2c...",
  "min_hub_protocol": 1,
  "state_schema": 5,
  "signatures_required": ["ed25519", "slh-dsa-sha2-128s"]
}
```

The manifest travels with a list of signatures over its exact bytes, each
`{"alg": ..., "key_id": ..., "value": ...}`. A Node accepts it only if every
algorithm in its required set verifies ([ADR-028](../adr/028-cryptography-and-post-quantum-readiness.md)):
Ed25519 and SLH-DSA-SHA2-128s today, about 8 KB together. The manifest contains
the image hash, so the signatures cover everything on both chip families. The
firmware holds the current and the next public key of each algorithm. The
private keys are never on the Hub, a Node, or in the Cloud; they are made and
used offline with OpenSSL 3.5 or later.

### Registry on the Hub

- Artifacts in a folder of the Hub's data volume, metadata in SQLite.
- Import by file, no internet needed. The Hub checks the signature on import.
  This is for early errors only. The Node's own check is the one that counts.
- It keeps the installed, the previous and the newest version of each board.
  An artifact in use cannot be deleted.
- Nodes download from a separate read-only HTTP port. The management API stays
  unreachable from the Node network. Images hold no secrets, because Wi-Fi and
  MQTT credentials are in NVS.

### Update of one Node

```mermaid
sequenceDiagram
  participant U as User
  participant H as Hub
  participant N as Node
  U->>H: Update this Node
  H->>H: role, board, version, no other update
  H->>N: update command with signed manifest
  N->>N: signature, board, epoch, size, pump off
  N->>H: accepted
  loop blocks
    N->>H: HTTP GET
    N->>N: write the inactive slot, hash
    N->>H: progress
  end
  N->>N: compare SHA-256, select slot, restart
  N->>N: self-test with the pump disabled
  N->>H: status with the new version
  H->>N: time and acknowledgement
  N->>N: confirm the image
  N->>H: update completed
```

```mermaid
stateDiagram-v2
  [*] --> Idle
  Idle --> Downloading: signed manifest accepted
  Downloading --> Idle: cancelled, failed, power lost
  Downloading --> Verified: size and SHA-256 match
  Verified --> Trial: restart into the new slot
  Trial --> Confirmed: self-test passed
  Trial --> RolledBack: failed, 5 min over, any restart
  Confirmed --> Idle
  RolledBack --> Idle: the Hub sees the old version
```

**Self-test.** Outputs are off, stored state is readable, watchdog runs, Wi-Fi
and MQTT connect and the Hub acknowledges. A broken sensor does not fail the
update, otherwise a loose cable would block every repair. If the Hub vanishes
during the trial, the Node goes back after five minutes. That is harmless.

### Safety during an update

- The Node refuses an update while the pump runs or a dose is open.
- From acceptance to confirmation the pump is disabled and watering commands are
  refused with `updating`. Offline watering also pauses.
- After every start the pump is off and stays disabled until the Hub enables it
  with a newer configuration. This rule exists.
- Lamps go off at the restart. Their lease ends anyway if the Hub is lost.
- The daily total, open doses and command IDs survive the update. An image that
  cannot read the stored state must fail its self-test, never start from zero.
- **The old image must still read the state after a rollback.** A release may add
  fields, but may not remove or reinterpret them until the next release.
- A battery Node stays awake for the update, with its own limit of 10 minutes,
  and only above a minimum voltage if it can measure one.

### Failures

| Failure | Result |
| --- | --- |
| Download interrupted | The running image is untouched. The next try starts from zero, which is acceptable for 2 MB on a local network |
| Power lost while downloading | The same |
| Power lost while selecting the slot | Old or new image. Must be tested on the board |
| New image crashes, hangs or cannot connect | Rollback |
| Wrong board, bad signature or hash | Refused before the slot is selected |
| Both images unusable | USB recovery |
| Hub lost during the trial | Rollback after five minutes |

### Downgrade and recovery

- A Node accepts only a higher `release`, and never a lower `security_epoch`.
  The highest confirmed epoch is stored in NVS.
- Automatic rollback to the previous image is always allowed.
- An intended downgrade needs a **recovery permit**: a signature by the offline
  key for one `node_id`, one image hash and one expiry date.
- USB flashing with physical access always works in this phase. Someone who can
  open the case is outside the protection until Secure Boot is on.
- ESP32 anti-rollback in eFuse is irreversible and limited to a 16-bit counter. It is
  not used in the prototype.

### Staged rollout, later

One Node, then 10 %, then the rest. At most two Nodes at a time and never two
that serve the same plant. The first rollback or missing confirmation stops the
rollout. Continuing needs a separate approval. Stop is always one click.

## Secure Boot, later

Secure Boot v2 stops a changed image that arrives over USB, too. It burns eFuses,
losing the key is final, the bootloader grows and the partition offsets may move
([C6][sb-c6], [C3][sb-c3]). On RP2350 a wrong OTP setting can make the board
unusable ([picotool][picotool]). It is therefore M14-014: first on a spare
board, never as a side effect of an OTA issue.

## Updating the Hub

Separate mechanism, separate artifacts, separate approval (M13-030).

- Today: build the containers, replace them, keep the data volume.
- Next: signed release images, a database backup before the change, start,
  health check, and return to the previous images **and** the backup on failure.
- Schema changes make an old program unable to read a new database, so a
  program rollback without the backup is not a rollback.
- Hub and Node versions may differ by one release. Update the Hub first.
- Nodes keep their local safety while the Hub is down. Running doses end by
  their own timer.

## Alternatives considered

| Option | Decision |
| --- | --- |
| Firmware in MQTT messages | No. It loads the broker, needs its own ordering and would share the path of commands |
| ESP-IDF signed apps instead of our own manifest | Not alone. It does not cover the RP2350 or our board and release checks. Can be added with Secure Boot |
| Small recovery image plus one large slot | Not now. More space, but no return to the previous version |
| Differential updates | Not now. Saves traffic, not slot size |
| Pushing over USB only | Stays as recovery |

## Checks that need hardware

1. NVS content survives the change to two slots. **Done on the ESP32-C3, 2026-12-22.**
2. Rollback after a crash, a hang and a power cut in each phase.
3. Confirmation before the first deep sleep.
4. The pump output stays at stop during download, restart and rollback.
5. RAM and time while downloading on C3, C6 and RP2350.

[df]: https://wiki.dfrobot.com/SKU_DFR1075_FireBeetle_2_Board_ESP32_C6
[olimex]: https://www.olimex.com/Products/IoT/ESP32-C6/ESP32-C6-DevKit-Lipo/open-source-hardware
[seeed]: https://wiki.seeedstudio.com/xiao_esp32c6_getting_started/
[idf-ota]: https://docs.espressif.com/projects/esp-idf/en/v5.5.1/esp32c6/api-reference/system/ota.html
[idf-boot]: https://docs.espressif.com/projects/esp-idf/en/v5.5.1/esp32c6/api-guides/bootloader.html
[svc-ota]: https://docs.rs/crate/esp-idf-svc/latest/source/src/ota.rs
[pico-ota]: https://github.com/raspberrypi/pico-examples/tree/master/pico_w/wifi/ota_update
[eboot]: https://github.com/embassy-rs/embassy/tree/main/embassy-boot-rp
[sb-c6]: https://docs.espressif.com/projects/esp-idf/en/v5.5.1/esp32c6/security/secure-boot-v2.html
[sb-c3]: https://docs.espressif.com/projects/esp-idf/en/v5.5.1/esp32c3/security/secure-boot-v2.html
[picotool]: https://github.com/raspberrypi/picotool
