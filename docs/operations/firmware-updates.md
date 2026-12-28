# Firmware updates over Wi-Fi

How to build, sign, publish and install Node firmware without a cable, and how
to diagnose a Node from afar. Design: [ADR-026](../adr/026-node-firmware-updates.md),
[Node OTA](../architecture/node-ota.md). Protocol: [MQTT v1 §5.18](../protocol/mqtt-v1.md#518-node-management-commandsmanage-and-diagnostics).
First physical test: the Bench Wiring walkthrough
[`esp32c3-ota-experimental-node`](../wiring/archive/esp32c3-ota-experimental-node.json).

## State on 2026-12-24

| Part | State |
| --- | --- |
| Signed manifest, both signatures, install rules (`crates/firmware`) | Implemented and software-verified, including OpenSSL test vectors |
| Update state machine, rollback, self-test (`rhizo_firmware::update`) | Implemented, software-verified, and **verified on ESP32-C3 board #1** |
| Hub registry, update and restart commands, download listener, history, diagnostics | Implemented, software-verified, used with board #1 |
| Admin UI: registry, update, progress, rollback, restart, history, diagnostics | Deployed on the bench and checked in the running dashboard with board #1 in all four languages (2026-12-24); restart, rollback, cancel, diagnostics and the experimental mark sent through the dashboard |
| ESP32-C3 adapter (`firmware/esp32-node/src/ota.rs`) | **Verified on board #1**: [results](#results-on-board-1-2026-12-24). 13.9 % of a slot free |
| ESP32-C6 | Builds with the update client and is signed: 1,763,360 bytes, 10.3 % of a slot free (release 514596). No C6 board yet: not run |
| ESP32-S3 | Two-slot layout (`partitions-8mb.csv`) and the generic adapter are ready; not built, the Xtensa toolchain is open (M13-046) |
| RP2350 / Pico 2 W (`firmware/rp2350-node/src/ota.rs`, bootloader `firmware/rp2350-boot`) | **Verified on `node-86d3d4`** (2026-12-27): [results](#results-on-the-pico-2-w-2026-12-27). Image about 1.05 MB, 31 % of a 1536 KiB slot free. Power cut not tested |

## Every day

```bash
python scripts/firmware/firmware-release.py ota NODE --experimental --notes "what changed"
python scripts/firmware/firmware-release.py status NODE        # version, slot, readings, history
python scripts/firmware/firmware-release.py diag NODE --logs   # diagnostics and the last 40 log lines
python scripts/firmware/firmware-release.py log-level NODE debug 30
python scripts/firmware/firmware-release.py restart NODE
python scripts/firmware/firmware-release.py rollback NODE
python scripts/firmware/firmware-release.py cancel NODE
```

`ota` builds, checks the size, signs, publishes, sends the update and follows it
to its end (about a minute: 10 to 20 s download, restart, self-test). It waits
when the Hub does not answer. `ota NODE --release-id ID` installs a published
release again without building. `--hub` or `RHIZO_HUB_URL` choose another Hub
than `http://127.0.0.1:8089`.

A build from a working tree with changes gets the commit
`<commit>-dirty.<hash of the changes>`, so two different dirty builds can be told
apart in `status` and the diagnostics.

## Keys

The two signing keys are made once and kept offline:

```bash
python scripts/firmware/firmware-release.py keygen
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
python scripts/firmware/firmware-release.py release --experimental --notes "what changed"
```

For a tagged release with a clean version, use the release script instead:
`.\scripts\release\release.ps1 -Push -Firmware` builds and publishes the firmware from the
new tag ([releases](releases.md#firmware-with-the-release)).

- `--experimental` marks the release for Nodes the owner marked experimental only.
  Leave it out for releases meant for operational Nodes.
- `build` does everything except the import and leaves the package in
  `local/firmware/<board>-r<release>.rhzfw` (ignored by Git). `publish FILE` imports
  one; `show FILE` prints its manifest and checks the image hash.
- The release number is the build time in minutes since 2026-01-01, or one more
  than the board's last package in `local/firmware/` when two builds fall in one
  minute, so every build is newer than the last and a Node accepts it. A Node refuses a release that is
  not newer than the one it runs.
- The firmware is built on this computer (`D:\rzt-fw`), not in a Docker image.
  The Hub keeps at most six releases per board, plus any that a Node runs (by release
  number) or an update uses, in its database; older ones go at the next import. The
  packages stay in `local/firmware/` and can be imported again.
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
- Plain HTTP on the trusted bench network only; TLS follows with M14-011. The
  signatures, which every Node checks itself, decide what is installed; the
  channel does not.
- The listener serves firmware only to loopback and private addresses (RFC 1918,
  link-local, 100.64/10, fc00::/7); anything else gets 403 `local_network_only`.
  A token is valid for one Node, one release and one command, and ends with the
  command (15 minutes); a token for another release or Node gets 401.
- On Windows the Node reaches the WSL2 Hub through a port proxy and a firewall rule
  for the local subnet only, like the broker on 1883. Once, in an elevated shell:
  `pwsh -File scripts/firmware/ota-lan-port.ps1 -Address <the computer's LAN address>`
  (`-Remove` undoes it). Without it every download ends in `hub_unreachable`.
- Schema: the tables `firmware_releases`, `firmware_images`, `firmware_updates`,
  `node_diagnostics` and `node_roles` are in `migrations/hub/0001_initial.sql`.
  Bring an existing bench database in line with `scripts/database/addobjects.py`
  ([local bench](local-bench.md#update)).

## In the dashboard

**Hardware → Firmware** shows the registry and one card per Node:

![Firmware card of node-579814: board ESP32-C3-DevKitM-1 with two update slots, release 514589 running in ota_1, ready for signed updates, and a history of updates, a cancel, a rollback and restarts](../assets/prototype/firmware.png)

1. Import a package with **Import package** if it was built with `build` only.
2. **Mark as experimental** on the Node that may take experimental releases.
   Operational Nodes show *Operational Node*; experimental releases are refused for them.
3. Choose a release. Releases that do not fit are listed with the reason and
   cannot be chosen (other board, not newer, experimental, no update client).
4. **Start update**. Progress: *sent → accepted → downloading % → verified →
   restarting → on trial → confirmed*. *Cancel download* works until the new slot
   is selected.
5. **Roll back** returns to the image the Node confirmed before, once. It is
   offered when the newest update that changed a slot was confirmed (a restart
   does not count), and refused by the Node (`no_previous_image`) when a later
   download overwrote that slot.
6. **Restart** restarts the Node with pump and lights off. Refused while a dose
   or an update runs, and within 2 minutes of the last restart.
7. The history lists every update, rollback and restart with its reason.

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
- A reset, crash or power cut during the download leaves the running image; the
  next start reports `failed (interrupted)`.
- Identity, Wi-Fi, MQTT credentials, Components, calibration, limits, the daily
  record and command ids are in NVS, which an update does not touch. The stored
  state is JSON with defaults for missing fields and no refusal of unknown ones,
  so an older image reads what a newer one wrote, and the reverse; checked on
  board #1 across 7 updates and 3 rollbacks. Each manifest names its state format
  (`state_schema`, 1 today): a Node refuses a release with an older format than
  its own (`state_schema_older`). A change that an older image could not read needs
  a new format number and an image that keeps the old format until it is
  confirmed.

## Remote diagnostics

The answer holds firmware version, release, commit and build time, slot, uptime,
reset reason, free and lowest heap, Wi-Fi signal, broker connections, clock
state, log level, Components with errors, the newest update with its reason and
up to 40 recent log lines of at most 160 bytes. A line that may name a credential
is replaced on the Node and again at the Hub. Only the newest answer per Node is
stored. Logs stay in RAM on the Node; nothing is written to flash. When the ring
is full, routine lines go before warnings and errors. A panic message survives
the restart in RTC memory and appears once as `last_panic`; a CPU fault (Guru
Meditation) shows only as reset reason `panic`.

## Results on board #1, 2026-12-24

ESP32-C3 rev 1.1, profile `devkitm1`, soil sensor connected, pump disconnected,
powered from the computer's USB port. Release 514560 was flashed over USB once
(stored settings unchanged); everything after it went over Wi-Fi.

| Test | Result |
| --- | --- |
| Consecutive updates | 7 confirmed (514563 to 514592), alternating `ota_0` and `ota_1`; download 10 to 17 s for 1.69 MB, confirmed 10 to 26 s after the restart |
| Signature check | 177 to 233 ms; 40 KB of the 48 KB thread stack used (9,112 B never used); lowest free heap during an update 38 to 50 KB; at rest 161 KB free, lowest 152 KB |
| Requested rollback | Back to the previous image, which ran its own self-test with the pump disabled, then confirmed |
| Self-test fails (broker stopped during the trial) | Rolled back after 304 s; `rolled_back (trial_timeout)` once the broker returned |
| Reset during the trial | `rolled_back (new_image_did_not_start)` 20 s later |
| Reset during the download | `failed (interrupted)`; the next rollback was refused with `no_previous_image` |
| Cancel at 25 % | `cancelled` within about 1 s; the next update was confirmed |
| Hub stopped or frozen during the download | The download still finished: the Windows port proxy had buffered the whole image. The self-test waited for the Hub's time and confirmed 51 s after the restart |
| Broker stopped 90 s, Hub stopped 90 s, outside an update | Reconnected by itself, no restart, readings resumed |
| Remote restart | Completed in 10 to 14 s; a second one within 2 minutes refused |
| Soil sensor | Reported after every update, rollback and restart |
| Not tested | A Wi-Fi outage (the access point has to go off), a panic note, the pump output during an update (pump disconnected), a power supply other than USB, board #2 |

Found on the board and fixed: the download address was built from the full broker
URL; the 32 KB check stack overflowed; a reset during the download left the
Hub at `accepted`; a status sent during an update lacked `manage`, so the Hub
refused the next command; a confirmed update showed the last progress
percentage; two builds in one minute got the same release number; the update
token was printed on the serial console.

## Results on the Pico 2 W, 2026-12-27

Pico 2 WH (RP2350 A2), Node `node-86d3d4`, nothing connected, powered from the
computer's USB port, always-on mode during the tests. The two-slot layout and
the bootloader were written once over USB with picotool after a full flash
backup ([firmware README](../../firmware/README.md#the-raspberry-pi-pico-2-w-image-rp2350-node));
everything after it went over Wi-Fi.

| Test | Result |
| --- | --- |
| Consecutive updates | 5 confirmed (518677, 519031, 519039, 519048, 519050); 1.05 MB downloaded in 8 to 14 s, manifest checked in 127 to 144 ms, swap and trial about 60 s, confirmed about 20 s after the image started |
| Requested rollback | 519039 back to 519031 through the bootloader's revert, then running and online |
| Reset during the trial (console `bootsel`, then picotool reboot) | The bootloader reverted; `rolled_back (new_image_did_not_start)` |
| Reset during the download | `failed (interrupted)`; the next rollback refused with `no_previous_image` |
| Cancel during the download | `cancelled` at 258 KB; the image kept running |
| Provisioning, identity, configuration | Kept through every update and rollback (boot generation counted on, config v9 kept) |
| Update in battery mode (release 519317, later the same day) | Confirmed: 1.06 MB in 20 s, swap and trial 44 s, confirmed 19.8 s after the start; no sleep attempt from the download to the confirmation |
| Update sent the moment a short battery wake began (release 519330) | Confirmed: the Node stayed awake through an 18 s download, the restart and the trial, then slept again; its wakes are otherwise 6 to 25 s |
| Requested rollback in battery mode | 519330 back to 519317 through the bootloader's revert; then sleeping and waking as before |
| Not tested | A power cut in each phase (below), a Wi-Fi outage, signed boot |

Found on the board and fixed: a requested rollback ran a plain swap and built a
mixed image, which never confirmed, so the bootloader's own revert saved the
board, while the Hub showed `rolled_back`. The rollback now asks for the revert,
and the shared `Updater` reports a rollback that came back on the same image as
`failed (rollback_did_not_start)`. A cancel during the download was not read
until the end; the download now reads the broker every 500 ms. After an update
following a deep sleep the reset reason read `deep_sleep`.

### Pico 2 W power cut check

Needs a person at the board, the USB cable as the supply, and the console
`bootsel` plus picotool for recovery. For each phase start an update in the
dashboard, pull the cable at the moment named, wait 5 s, plug it in, and note
what the Hub shows after 2 minutes:

1. During the download (progress below 50 %): expect `failed (interrupted)`,
   the old image running.
2. Within 30 s after "restarting" (the bootloader is swapping): expect the
   swap to resume, then the trial and `confirmed`.
3. During the trial, before `confirmed`: expect the revert and
   `rolled_back (new_image_did_not_start)`.
4. During a requested rollback, within 30 s after it: expect the revert to
   resume and the previous image running.

If the board does not come back, hold BOOTSEL while plugging in and reload the
three parts as in the firmware README. Not yet run.

## Recovery

If a Node does not come back by itself, connect it over USB:
[firmware README, recovery](../../firmware/README.md#recovery-over-usb).
