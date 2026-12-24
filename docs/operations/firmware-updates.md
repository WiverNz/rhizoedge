# Firmware updates over Wi-Fi

How to build, sign, publish and install Node firmware without a cable, and how
to diagnose a Node from afar. Design: [ADR-026](../adr/026-node-firmware-updates.md),
[Node OTA](../architecture/node-ota.md). Protocol: [MQTT v1 §5.18](../protocol/mqtt-v1.md#518-node-management-commandsmanage-and-diagnostics).
First physical test: the Bench Wiring walkthrough
[`esp32c3-ota-experimental-node`](http://localhost:8765/diagrams/esp32c3-ota-experimental-node).

## State on 2026-12-24

| Part | State |
|---|---|
| Signed manifest, both signatures, install rules (`crates/firmware`) | Implemented and software-verified, including OpenSSL test vectors |
| Update state machine, rollback, self-test (`rhizo_firmware::update`) | Implemented and software-verified, host tests and simulator |
| Hub registry, update commands, download listener, history, diagnostics | Implemented and software-verified |
| Admin UI: registry, update, progress, rollback, history, diagnostics | Implemented, builds; not yet used in a browser against a real Node |
| ESP32-C3 adapter (`firmware/esp32-node/src/ota.rs`) | Compiled, 14.3 % of a slot free. **Not run on a board** |
| ESP32-C6, ESP32-S3 | Same adapter; not built with it, size not measured |
| RP2350 | Deferred to M13-028; the shared logic is ready for a second `FirmwareSlot` |

## Keys

The two signing keys are made once and kept offline:

```bash
python scripts/firmware-release.py keygen
```

- Ed25519 and SLH-DSA-SHA2-128s, made by OpenSSL 3.5 or later, written to
  `local/secrets/firmware/` (ignored by Git, access for the current user only).
  The script never prints them; never open, copy or upload them.
- The public halves go to `crates/firmware/keys/trust.json`. **Commit that file**:
  every image and the Hub are built with it. An image built without it refuses
  every update and says so (`update_client: no_trust_store`).
- Back the two private key files up somewhere offline (an encrypted USB stick).
  Losing them ends updates over the air for every Node; USB flashing still works.
- The development keys of 2026-12-24 were made on the owner's computer for the
  prototype. Before any public release, make new keys and keep them off the
  development machine (M13-025).
- Replacing a key: add the new public key to `trust.json` next to the old one, build
  and install a release signed by the **old** keys, then sign with the new ones.
  Removing the old key follows the same way. The manifest-signed rotation of
  M13-025 is not implemented yet.

## Build and publish

One command builds, checks the size, signs and imports into the bench Hub:

```bash
python scripts/firmware-release.py release --experimental --notes "what changed"
```

- `--experimental` marks the release for Nodes the owner marked experimental only.
  Leave it out for releases meant for operational Nodes.
- `build` does everything except the import and leaves the package in
  `local/firmware/<board>-r<release>.rhzfw` (ignored by Git). `publish FILE` imports
  one; `show FILE` prints its manifest and checks the image hash.
- The release number is the build time in minutes since 2026-01-01, so every build
  is newer than the last and a Node accepts it. A Node refuses a release that is
  not newer than the one it runs.
- The firmware is built on this computer (`D:\rzt-fw`), not in a Docker image.
  The Hub keeps at most six releases per board, plus any that a Node runs or an
  update uses, in its database.
- The build uses `std` without backtraces and whole-program optimisation, so the
  image fits a slot with room to spare. A panic still prints its message.

To check a package against the keys an image trusts:
`RHIZO_FIRMWARE_PACKAGE=local/firmware/<file> cargo test -p rhizo-firmware --test package -- --nocapture`.

## The Hub

- Nodes download from the Node-facing listener (`ingest`), never from the admin
  API. On the bench it listens on port 8091 of the computer, next to the broker
  on 1883 (`deploy/docker-compose.bench.yml`). The Node connects to the host of its
  own broker on that port.
- Each download needs the bearer token of its update command: bound to the Node,
  the release and the command, valid 15 minutes, made with the Hub's own key.
- Plain HTTP on the trusted bench network only (M14-011). The signatures, which
  every Node checks itself, decide what is installed; the channel does not.
- Schema: the tables `firmware_releases`, `firmware_images`, `firmware_updates`,
  `node_diagnostics` and `node_roles` are in `migrations/hub/0001_initial.sql`.
  Bring an existing bench database in line with `scripts/addobjects.py`
  ([local bench](local-bench.md#update)).

## In the dashboard

**Hardware → Firmware** shows the registry and one card per Node:

1. Import a package with **Import package** if it was built with `build` only.
2. **Mark as experimental** on the Node that may take experimental releases.
   Operational Nodes show *Operational Node*; experimental releases are refused for them.
3. Choose a release. Releases that do not fit are listed with the reason and
   cannot be chosen (other board, not newer, experimental, no update client).
4. **Start update**. Progress: *sent → accepted → downloading % → verified →
   restarting → on trial → confirmed*. *Cancel download* works until the new slot
   is selected.
5. **Roll back** returns to the image the Node confirmed before, once.
6. The history lists every update and rollback with its reason.

The Node page has the same card and **Remote diagnostics**: request an answer
(at most once a minute), and set a log level for 1 to 120 minutes.

## What a Node does

- Refuses an update while its pump runs or a dose is open, while its clock is not
  synchronised, after the command's expiry, or while another update runs.
- From acceptance to confirmation: pump off and disabled, watering refused with
  `updating`, no offline watering, lights off, no sleep.
- Checks the hash of the signed manifest named by the Hub, both signatures against
  its own keys, the board, chip, layout, size, release, security epoch and state
  format, before it writes anything.
- Writes the inactive slot, compares size and SHA-256, lets ESP-IDF check the image,
  stores the update record, selects the slot and restarts.
- On trial the pump stays disabled. It confirms when its stored state was
  readable, the broker is connected and the Hub sent the time. A missing or broken
  sensor does not fail it. Five minutes without that, or any restart before it, and
  the bootloader starts the previous image.
- Identity, Wi-Fi, MQTT credentials, Components, calibration, limits, the daily
  record and command ids are in NVS, which an update does not touch.

## Remote diagnostics

The answer holds firmware version, release, commit and build time, slot, uptime,
reset reason, free and lowest heap, Wi-Fi signal, broker connections, clock
state, log level, Components with errors, the newest update with its reason and
up to 40 recent log lines of at most 160 bytes. A line that may name a credential
is replaced on the Node and again at the Hub. Only the newest answer per Node is
stored. Logs stay in RAM on the Node; nothing is written to flash.

## Recovery

If a Node does not come back by itself, connect it over USB:
[firmware README, recovery](../../firmware/README.md#recovery-over-usb).
