# Rhizo Edge

![Rhizo Edge - a seedling with soil sensor, drip emitter and wireless link, beside the Rhizo Edge wordmark](preview.png)

Rhizo Edge is a plant care system written entirely in Rust: small **Nodes**
measure soil and drive pumps or lights, a **Hub** near the plants stores the
data and makes the decisions, and a dashboard, the optional Cloud or another
system works with it through MQTT and a REST API. The decisions stay with the
Hub and the Nodes, so it keeps working when the Internet or any outside system
is gone, and a lost connection never turns into a flooded floor.

Real soil readings flow from an ESP32-C3 to the dashboard today, and Nodes take
new firmware over Wi-Fi. **Pump control has not yet been run on hardware**: the
pump stays disconnected until its signal-loss check
([M11-001](docs/hardware/dfr0523-signal-loss-test.md)) has passed.

[Run locally](#run-it-locally) · [Dashboard guide](ui/rhizo-ui/README.md) · [Roadmap](ROADMAP.md) · [Documentation](docs/README.md)

## On the bench

A DFRobot SEN0601 probe sits in a pot and measures soil moisture, temperature
and electrical conductivity (EC) every 10 seconds. An ESP32-C3 reads it over
RS485 and publishes the samples over MQTT; the Hub stores them in SQLite and
serves them to the dashboard.

<!-- An HTML table is the only way to size the two pictures side by side. -->
<!-- markdownlint-disable MD033 -->
<table>
  <tr>
    <td width="27%"><a href="docs/assets/prototype/bench.jpg"><img src="docs/assets/prototype/bench.jpg" alt="SEN0601 probe in a pot beside the DFR0845 RS485 adapter, the ESP32-C3 on a breadboard and an oscilloscope"></a></td>
    <td width="73%"><a href="docs/assets/prototype/wiring.svg"><img src="docs/assets/prototype/wiring.svg" alt="Bench Wiring diagram of the soil probe, RS485 adapter, breadboard, ESP32-C3, display and scope leads"></a></td>
  </tr>
  <tr>
    <td>The bench setup</td>
    <td>Wiring as drawn in Bench Wiring on 22 December 2026; electrical continuity is not verified. <a href="docs/assets/prototype/wiring.svg">Full size</a></td>
  </tr>
</table>
<!-- markdownlint-enable MD033 -->

### Live readings

![Telemetry page of the dashboard: Node node-579814 online with a real sensor, and the latest moisture, temperature and EC from soil-1, each marked fresh and uncalibrated](docs/assets/prototype/readings.png)

Every value says how old it is, where it comes from and whether it is
calibrated. **None of these three is calibrated yet**: the moisture percentage
is a relative index for this pot, not volumetric water content.

### History, with the gaps left visible

![Moisture, temperature and EC from 23 December 14:00 to 24 December 11:00, with markers for Node restarts, connection changes and recoveries, and a hatched span without valid samples](docs/assets/prototype/history.png)

Twenty-one hours of the real probe, during a day of firmware-update testing.
Lines are 2-minute means with a min-max band; markers show restarts,
reconnections and recoveries; hatching marks time without valid samples. A gap
is shown as a gap, never filled in.

### Firmware over Wi-Fi

![Firmware card of node-579814: board ESP32-C3-DevKitM-1 with two update slots, release 514589 running in ota_1, ready for signed updates, and a history of updates, a cancel, a rollback and restarts](docs/assets/prototype/firmware.png)

After one USB flash, the board is updated from the dashboard: signed images,
two slots, a self-test with the pump disabled, and automatic return to the
previous image if the new one fails. On 24 December this was
[run on the real board](docs/operations/firmware-updates.md#results-on-board-1-2026-12-24):
seven updates in a row, rollbacks, a cancelled and an interrupted download,
remote restart and diagnostics.

## What works today

| Status | What |
| --- | --- |
| **On real hardware** | SEN0601 soil readings through ESP32-C3, MQTT, SQLite and the API ([M10](docs/issues/M10/013-m10-verification.md)) · signed firmware updates over Wi-Fi with rollback · remote diagnostics and restart · the dashboard against the live Node |
| **In software and the simulator** | Plants, bindings and thresholds · recommendations · the irrigation state machine and safety gate · offline watering by an isolated Node · sleeping battery Nodes · optional Cloud history · grow lights, rain-aware watering and plant cameras |
| **Next** | The DFR0523 pump: its signal-loss check, then a cup of water, then the first supervised plant ([M11](docs/issues/M11/014-m11-verification.md)) |
| **Blocked or later** | ESP32-S3 Nodes (no Xtensa Rust toolchain for the project's MSRV yet) · RP2350 updates over the air · lamps, rain gauge and cameras on real hardware · TLS, accounts and Secure Boot ([before any public release](ROADMAP.md#before-any-public-release-2026-12-23)) |

"In software" means covered by tests and the end-to-end simulator, not tried on
a board. The [roadmap](ROADMAP.md) has the status of every milestone.

## How it is built

**The Hub decides; the Node can still say no.** While connected, the Hub
decides whether a plant gets water and how much. The Node checks every command
again against limits compiled into its firmware, which no message, setting or
API call can raise, and against its own leak and tank sensors. Missing, stale
or contradictory input means *do not water*, never *water anyway*
([safety invariants](docs/architecture/safety-invariants.md)).

**Offline is several different things.** Without the Cloud nothing changes;
without the Internet the Hub runs on; and a Node cut off from the Hub keeps
measuring and, only if given a validated offline policy, keeps watering within
the same daily budget, then reports everything when it returns
([connectivity modes](docs/architecture/connectivity-modes.md),
[offline autonomy](docs/architecture/offline-autonomy.md)).

```text
  ESP32 Nodes  ─┐                         ┌─ SQLite (source of truth)
  Simulator    ─┼─ MQTT ─ Mosquitto ─ Hub ┼─ Dashboard (Leptos/WASM, desktop via Tauri)
                │                         └─ Cloud API, optional, history only
                └ same protocol, same safety code
```

Sensing and watering are not tied to one box per plant: a Node declares what it
has, and the Hub binds measurements and pumps to plants, so one room sensor can
serve several plants and a plant needs no pump at all
([deployment model](docs/architecture/deployment-model.md)).

The simulator speaks the same MQTT protocol and runs the same validator and
offline evaluator as the firmware, so the whole system, offline watering
included, is testable without hardware. The firmware's safety logic lives in a
crate with no ESP-IDF dependency and runs its tests on any machine.

## Run it locally

No hardware needed: one broker, one Hub, one simulated Node.

```bash
cp .env.example .env                    # then replace every placeholder
./scripts/gen-mosquitto-passwd.sh
docker compose -f deploy/docker-compose.yml up -d --wait mosquitto
```

Then, in two terminals:

```bash
RHIZO_HUB__MQTT__BROKER_URL=mqtt://localhost:1883 RHIZO_HUB__LOG__FORMAT=compact cargo run -p rhizo-hub
cargo run -p node-simulator -- --node-id node-01 --broker mqtt://localhost:1883 --initial-moisture 42 --time-scale 600
```

The Node dries ten simulated minutes per second, and the Hub answers on
`http://localhost:8080` (`curl -s localhost:8080/api/v1/nodes`). For the
dashboard on top, see the [dashboard guide](ui/rhizo-ui/README.md); for the
whole software system verified in one command, `./scripts/run-scenarios.sh`.

| Guide | For |
| --- | --- |
| [Local development](docs/testing/local-development.md) | VS Code presets, faults, MQTT, the database, checks before a change |
| [Local bench](docs/operations/local-bench.md) | The real Node with its Hub, Cloud and dashboard; `scripts/bench-deploy.py` |
| [Firmware updates](docs/operations/firmware-updates.md) | Build, sign and install Node firmware over Wi-Fi |
| [Firmware README](firmware/README.md) | Building and flashing the ESP32 image over USB |
| [Releases](docs/operations/releases.md) | Release numbers and which version runs where |

## Technology

Rust everywhere, at MSRV 1.100.1: Tokio, Axum and SQLite (`sqlx`) in the Hub,
PostgreSQL behind the optional Cloud, Eclipse Mosquitto with MQTT 3.1.1 and
QoS 1, `esp-idf-svc` on the ESP32 (a pinned nightly for that crate only,
[ADR-007](docs/adr/007-esp32-rust-framework-and-toolchain.md)), and Leptos,
WASM and Trunk for the dashboard. No JavaScript toolchain.

## Documentation

Start at the [documentation index](docs/README.md). The most useful entry
points:

- [System overview](docs/architecture/system-overview.md) and [component model](docs/architecture/component-model.md)
- [Safety invariants](docs/architecture/safety-invariants.md) and [failure model](docs/architecture/failure-model.md)
- [MQTT protocol v1](docs/protocol/mqtt-v1.md), the normative wire format
- [Architecture decisions](docs/README.md) (ADRs) and [milestone reports](docs/reports/)
- [Home node hardware guide](docs/hardware/home-node-hardware-guide.md)

## Known limits

Rhizo Edge runs on a trusted local network for now, and says so:

- No accounts on the Hub API or the dashboard: whoever reaches the Hub can
  configure Nodes ([M14-012](docs/issues/M14/012-add-api-accounts-and-protected-actions.md)).
- MQTT and firmware downloads are plain on the local network; signing keys are
  development keys ([M14-011](docs/issues/M14/011-add-broker-tls-and-node-certificates.md)).
- No calibrated measurement yet, and no nutrient values from EC: cheap "NPK"
  probes only reformat conductivity, so Rhizo reports EC as EC.
- No machine learning. Planned adaptive watering
  ([ADR-019](docs/adr/019-per-plant-adaptive-water-model.md)) and verified
  delivery ([ADR-020](docs/adr/020-verified-watering-and-delivery-evidence.md))
  are designed, not built.

## License

Rhizo Edge is **source-visible, not open source**. The repository is public so
that the code and its design documents can be read, reviewed, and evaluated.

Publication grants no licence to use the software. Copyright © 2026 WiverNz;
all rights reserved. Without prior written permission you may not use,
copy, modify, distribute, sublicense, sell, create derivative works from, or
incorporate this code - or any part of it - into another product or project.
Commercial and non-commercial use alike require that permission, and enquiries
are welcome.

Rights granted by GitHub's Terms of Service for viewing and forking through
GitHub are unaffected, and third-party dependencies remain governed by their own
licences.

Pictures, fonts and documents of others are listed with their licences in
[THIRD_PARTY_ASSETS.md](THIRD_PARTY_ASSETS.md).

Full terms: [LICENSE](LICENSE).
