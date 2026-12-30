# Rhizo Edge - Documentation Index

Terms: [glossary](glossary.md). Pictures, icons and fonts: [licences](licensing/README.md).

## Living plants

| Hub ID | Individual record and experiment log | Reusable care |
| --- | --- | --- |
| `idunn` | [Idunn](plants/idunn.md), first living prototype plant, pot, substrate and observation plan | [Boston fern](plants/idunn.md#species-guidance) |

## Project overview

See the [Node extensibility assessment](NODE_EXTENSIBILITY.md) for adapter boundaries, a worked soil probe example, cross-platform (Linux and Windows) module development and the future plugin path.

Everything needed to implement Rhizo Edge without rediscovering the
architecture. **M0-M8 are complete; M9 remains incomplete; M10 is complete for the prototype; M11 is IN PROGRESS.**

> **Four passes have amended the plan since M0 shipped.** In date order:
>
> - **2026-08-26, architecture.** Node offline autonomy
>   ([ADR-015](adr/015-node-offline-autonomy.md)), the per-plant binding and
>   policy model ([ADR-016](adr/016-plant-binding-and-policy-model.md)), and the
>   extensible measurement model
>   ([ADR-017](adr/017-extensible-measurement-model.md)). MQTT v1 was revised in
>   place before M1 froze it. Documents written before that date may describe
>   the Node as having no irrigation intelligence - ADR-015 corrects that.
> - **2026-08-28, battery and deep sleep.** A Node that sleeps between samples
>   is not an offline Node
>   ([ADR-018](adr/018-battery-and-deep-sleep-node-mode.md)), and SAFETY-021
>   keeps the new state from becoming a place where dead Nodes hide.
> - **2026-09-01, adaptive water model.** Planning only
>   ([ADR-019](adr/019-per-plant-adaptive-water-model.md), M15): a per-plant
>   learned model that may **narrow** a dose and never widen one (SAFETY-022).
> - **2026-09-01, verified watering.** Planning only
>   ([ADR-020](adr/020-verified-watering-and-delivery-evidence.md), M16):
>   physical delivery evidence, an outcome taxonomy in which *unknown* is an
>   answer (SAFETY-023), and unexpected flow as a fault (SAFETY-024).
>
> M15 and M16 are **specified and not built**. Nothing in them changes a wire
> payload, a gate step, or a watering decision that exists today.

**If you are here to write code, read these four, in this order:**

1. [ROADMAP.md](../ROADMAP.md) - milestones, exit criteria, conventions
2. [architecture/dependency-graph.md](architecture/dependency-graph.md) - which issue is safe to execute next
3. The PRD for your milestone - what to build and why
4. Your issue file - the step-by-step scope and acceptance criteria

Then start at **[M10-001](issues/M10/001-define-real-sensor-adapters.md)**.
The permanent prototype path in ROADMAP supersedes historical milestone gates;
M9 evidence remains intact and deferred work is not marked passed.

---

## Start here

| Document | What it answers |
| --- | --- |
| [../README.md](../README.md) | What is this project? |
| [../ROADMAP.md](../ROADMAP.md) | What is built when, and what "done" means |
| [architecture/system-overview.md](architecture/system-overview.md) | How does it fit together? |
| [architecture/safety-invariants.md](architecture/safety-invariants.md) | What must never happen? |
| [architecture/dependency-graph.md](architecture/dependency-graph.md) | What do I implement next? |

## Source material

Historical inputs, kept for provenance. Where they conflict with the decisions
below, **the decisions win** - superseded implementation alternatives have been
normalised out of the project plan.

| Document | Role |
| --- | --- |
| [Rhizo_Edge_PROJECT_PLAN.md](Rhizo_Edge_PROJECT_PLAN.md) | Original product specification and intent |
| [Rhizo_Edge_Claude_Code_Planning_Prompt.md](Rhizo_Edge_Claude_Code_Planning_Prompt.md) | Brief for the planning phase |
| [Rhizo_Edge_Claude_Code_Implementation_Prompt.md](Rhizo_Edge_Claude_Code_Implementation_Prompt.md) | Brief for the implementation phase |

## Architecture

| Document | Contents |
| --- | --- |
| [system-overview.md](architecture/system-overview.md) | Components, trust and authority, why Hub-first |
| [component-model.md](architecture/component-model.md) | Per-component responsibilities, interfaces, and prohibitions |
| [data-flow.md](architecture/data-flow.md) | Ingestion, control, and cloud pipelines with transaction boundaries |
| [deployment-model.md](architecture/deployment-model.md) | Dev, home, and future topologies; sizing and retention |
| [safety-invariants.md](architecture/safety-invariants.md) | **SAFETY-001…024** - rationale, enforcement, tests, milestone |
| [failure-model.md](architecture/failure-model.md) | Every failure: detection, expected state, recovery, safety behaviour |
| [time-model.md](architecture/time-model.md) | Clock authority, staleness, TTL, the rolling 24-hour window |
| [configuration-model.md](architecture/configuration-model.md) | Five configuration layers and who may change what |
| [dependency-graph.md](architecture/dependency-graph.md) | Milestone and issue execution order |
| [connectivity-modes.md](architecture/connectivity-modes.md) | Cloud offline, site offline, Node isolated - and what each degrades |
| [offline-autonomy.md](architecture/offline-autonomy.md) | The offline policy model, evaluation, buffering, reconciliation |
| [hardware-manifest.md](architecture/hardware-manifest.md) | Proposed: catalog, manifest, capabilities, evidence, compatibility |
| [node-ota.md](architecture/node-ota.md) | Proposed: signed firmware updates for each board, rollback, recovery, Hub update |
| [threat-model.md](architecture/threat-model.md) | Trust boundaries, threats, what survives a compromised Hub, recovery |
| [operational-history.md](architecture/operational-history.md) | Which operational facts are durably recorded, and which future metrics are derivable from them |

## Architecture Decision Records

| ADR | Decision |
| --- | --- |
| [ADR-001](adr/001-rust-workspace-and-crate-boundaries.md) | Three workspaces, crate boundaries, Rust 1.101.0 |
| [ADR-002](adr/002-mqtt-topic-versioning-and-qos.md) | Topic hierarchy, QoS 1, retention, clean sessions |
| [ADR-003](adr/003-hub-first-ownership-model.md) | Hub owns truth; cloud is an append-only replica |
| [ADR-004](adr/004-sqlite-hub-persistence-model.md) | SQLite via `sqlx`; the dedup-and-persist transaction |
| [ADR-005](adr/005-cloud-event-model-and-idempotency.md) | Event ledger, `(hub_id, event_id)` idempotency, projections |
| [ADR-006](adr/006-irrigation-state-machine-ownership.md) | Pure state machine; Hub decides, Node vetoes |
| [ADR-007](adr/007-esp32-rust-framework-and-toolchain.md) | ESP32-C3 + `esp-idf-svc`; the embedded toolchain exception |
| [ADR-008](adr/008-shared-code-simulator-and-firmware.md) | One shared crate, one shared validator, shared fixtures |
| [ADR-009](adr/009-ui-architecture-and-rust-web-stack.md) | Tauri 2 + Leptos desktop app; no Node.js |
| [ADR-010](adr/010-observability-strategy.md) | `tracing`, metric catalogue, health endpoints |
| [ADR-011](adr/011-configuration-and-secrets-model.md) | Five config layers; secrets; hard limits unreachable |
| [ADR-012](adr/012-node-identity-and-provisioning.md) | Node ID grammar, per-Node credentials, ACLs |
| [ADR-013](adr/013-clock-and-time-semantics.md) | Hub clock authority; unsynced Node refuses commands |
| [ADR-014](adr/014-failure-and-retry-policy.md) | Transient/Permanent/Fatal; full-jitter backoff |
| [ADR-015](adr/015-node-offline-autonomy.md) | A provisioned Node may water while isolated |
| [ADR-016](adr/016-plant-binding-and-policy-model.md) | Per-plant bindings, roles, thresholds; optional actuator |
| [ADR-017](adr/017-extensible-measurement-model.md) | Typed measurement kinds; batched telemetry; narrow table |
| [ADR-018](adr/018-battery-and-deep-sleep-node-mode.md) | Battery Nodes sleep; announced bounded wake windows; commands held as Hub-side intents |
| [ADR-019](adr/019-per-plant-adaptive-water-model.md) | A per-plant learned water model that may narrow a dose and never widen one |
| [ADR-020](adr/020-verified-watering-and-delivery-evidence.md) | Measured delivery evidence, an explicit outcome taxonomy, and a reservoir scale rather than a flow meter |
| [ADR-021](adr/021-independent-plant-lockouts.md) | Plant lockouts are independent records: latches cleared one by one by an operator, holds by time, derived conditions never stored |
| [ADR-022](adr/022-rp2350-firmware-family.md) | **Proposed, not accepted.** An Embassy-based RP2350 firmware family for the Pico 2 W over the shared `node-app` logic |
| [ADR-023](adr/023-lighting-environment-and-power.md) | Leased grow-light commands, light/air/power kinds and units, Hub-side schedules and derived VPD, DLI and energy; no new control authority |
| [ADR-024](adr/024-hubs-nodes-and-names.md) | Product terms, the Hub as a role, several Hubs, custom names as labels |
| [ADR-025](adr/025-hardware-manifest.md) | **Accepted.** Manifest inside `node.status`, one hardware catalog |
| [ADR-026](adr/026-node-firmware-updates.md) | **Accepted.** Signed two-slot updates with rollback |
| [ADR-027](adr/027-management-authority-and-security.md) | **Accepted.** Cloud requests, Hub authorizes, Node refuses |
| [ADR-028](adr/028-cryptography-and-post-quantum-readiness.md) | **Accepted.** Standard libraries only, hybrid TLS, Ed25519 + SLH-DSA firmware signatures, crypto agility |
| [ADR-029](adr/029-adaptive-lighting-and-plant-camera.md) | **Accepted.** Grow light Components, Node and Hub light limits, verification, Adaptive Eco, plant cameras on the Hub only |
| [ADR-030](adr/030-rain-aware-watering.md) | **Accepted.** Rain from gauge counters only postpones automatic watering, bounded, and a broken gauge postpones nothing |
| [ADR-031](adr/031-modular-universal-node-and-esp32-s3.md) | **Accepted** (main platform proposed). Modular universal Node, resource claims, ESP32-S3 boards, the camera as a Component, photo ingest over HTTP with an MQTT grant |
| [ADR-032](adr/032-pump-supply-switch-and-usb-c-pd-power.md) | **Accepted**. DFR0457 switch in the pump driver supply, single USB-C PD 15 V power for the Water Node, profiles as capability sets |

## Product requirements

One PRD per milestone, and one more for Node management.

| PRD | Milestone | Subject |
| --- | --- | --- |
| [000](prd/000-platform-foundation.md) | M0 | Platform foundation |
| [010](prd/010-domain-and-mqtt-protocol.md) | M1 | Domain model and MQTT protocol |
| [020](prd/020-node-simulator.md) | M2 | Node simulator |
| [030](prd/030-hub-ingestion-and-storage.md) | M3 | Hub ingestion and storage |
| [040](prd/040-node-registry-and-health.md) | M4 | Node registry and health |
| [050](prd/050-plant-model-and-recommendations.md) | M5 | Plant model and recommendations |
| [060](prd/060-irrigation-control-and-safety.md) | M6 | **Irrigation control and safety** |
| [070](prd/070-cloud-sync-and-storage.md) | M7 | Cloud sync and storage |
| [080](prd/080-end-to-end-test-environment.md) | M8 | End-to-end test environment |
| [090](prd/090-esp32-rust-firmware.md) | M9 | ESP32 Rust firmware |
| [100](prd/100-real-soil-sensor.md) | M10 | Real soil sensor |
| [110](prd/110-real-pump-and-safety-hardware.md) | M11 | Real pump and safety hardware |
| [120](prd/120-rust-ui.md) | M12 | Rust UI |
| [130](prd/130-multi-plant-home.md) | M13 | Multi-plant home system |
| [131](prd/131-node-management.md) | M13 | Node management: Hub page, manifest, remote actions, wireframes |
| [132](prd/132-owner-added-plants-and-hardware.md) | M13 | Own plants, photos, hardware, diagram arrangement, Node setup |
| [140](prd/140-field-readiness.md) | M14 | Field readiness architecture |
| [150](prd/150-per-plant-adaptive-water-model.md) | M15 | Per-plant adaptive water model |
| [160](prd/160-verified-watering.md) | M16 | Verified watering |
| [170](prd/170-grow-lights.md) | M13 | Grow lights and adaptive lighting |
| [180](prd/180-plant-camera-and-vision.md) | M13 | Plant camera, photo diary and AI advice |
| [190](prd/190-rain-and-weather-aware-watering.md) | M13 | Rain gauge SEN0575, plant location, rain-aware watering |
| [200](prd/200-universal-esp32-s3-node-and-node-camera.md) | M13 | Universal ESP32-S3 Node and the Node camera |
| [210](prd/210-power-management-and-autonomy.md) | M13 | Power management and autonomous operation |

## Operations

| Document | Contents |
| --- | --- |
| [local-bench.md](operations/local-bench.md) | The bench with the real Node and its Cloud: start, stop, update, back up, restore, secrets |
| [Device Naming Conventions](operations/device-naming.md) | How to name Hubs and Nodes by location, choose aliases and keep technical IDs stable |
| [firmware-updates.md](operations/firmware-updates.md) | Build, sign, publish and install Node firmware over Wi-Fi; remote diagnostics; results on the board |
| [releases.md](operations/releases.md) | Making a release, build versions, and which version runs where |

## Protocol and interfaces

| Document | Contents |
| --- | --- |
| [mqtt-v1.md](protocol/mqtt-v1.md) | **Normative** wire specification - topics, envelope, payloads, dedup, the ordered command validation |
| [http-api-boundaries.md](protocol/http-api-boundaries.md) | Hub and Cloud REST APIs, and what neither may do |
| [node-management-proposals.md](protocol/node-management-proposals.md) | **Proposal, not normative.** Manifest fields, management command, lifecycle, REST routes |
| [versioning-policy.md](protocol/versioning-policy.md) | What may change within v1 and what forces v2 |

## Testing

| Document | Contents |
| --- | --- |
| [strategy.md](testing/strategy.md) | The test pyramid, naming, CI gates, what is deliberately not tested |
| [failure-scenarios.md](testing/failure-scenarios.md) | **SCEN-001…117** - the executable scenario catalogue and its invariant coverage matrix |
| [simulator-strategy.md](testing/simulator-strategy.md) | Physical model, fault catalogue, the permissiveness rule |
| [hardware-in-the-loop.md](testing/hardware-in-the-loop.md) | Essential prototype checks plus deferred HIL-1…HIL-7 campaigns; HIL-8 belongs to deferred M16-015 |
| [deep-sleep-bench.md](testing/deep-sleep-bench.md) | Real-hardware sleep and wake test from 30 s to 60 min, and what deep sleep does and does not save |
| [local-development.md](testing/local-development.md) | Running, debugging, inspecting, common problems, and (§14) reproducing a 2-vCPU CI runner locally |

## Firmware

| Document | Contents |
| --- | --- |
| [firmware/README.md](../firmware/README.md) | Building, flashing, provisioning, and board profiles. The safety suite in `firmware/node-app` runs with no board, no ESP-IDF, and no nightly toolchain |

## Hardware

| Document | Contents |
| --- | --- |
| [inventory.md](hardware/inventory.md) | **Source of truth** for owned, ordered and planned hardware and its integration and verification status |
| [cheap-cameras-and-gpio-expanders.md](hardware/cheap-cameras-and-gpio-expanders.md) | Investigation: cameras under EUR 15, licence-clean OV2640 tables, I2C GPIO expanders for non-safety parts, image size, the Windows test executable |
| [esp32-s3-universal-node.md](hardware/esp32-s3-universal-node.md) | ESP32-S3 boards (XIAO S3, XIAO S3 Sense, DFR0975): pins, resources, power, example configurations. Documentation-derived |
| [bring-up.md](hardware/bring-up.md) | Per-component physical bring-up checklists, address plan and recommended order |
| [status-led.md](hardware/status-led.md) | The boards' own status LEDs: pins, the signal table, settings, power and the visual check |
| [dfr0523-signal-loss-test.md](hardware/dfr0523-signal-loss-test.md) | Test plan: does the pump driver stop without a control signal. Gate for motor power |
| [home-node-hardware-guide.md](hardware/home-node-hardware-guide.md) | Milestone-organized BOM, wiring, measurement, and installation guide - bench bring-up on the official Espressif ESP32-C3-DEVKITM-1-N4X through battery and optional solar deployment |
| [rigol-dho814.md](hardware/rigol-dho814.md) | Primary oscilloscope runbook: RIGOL DHO814 over USBTMC from WSL, setup, capture/export, GPIO5 boot/reset workflow |
| [picoscope-2205a.md](hardware/picoscope-2205a.md) | Backup instrument. Living PicoScope 2205A setup/operation runbook: Windows ps2000 from WSL, wiring, capture, evidence and verified limits |

The home-node hardware guide provides practical procurement and assembly guidance
and is the only document here that quotes prices. **It is not normative**: parts, ratings, and values are starting
points to be measured, while required behaviour stays in the ADRs, PRDs,
[safety invariants](architecture/safety-invariants.md), and
[MQTT v1](protocol/mqtt-v1.md). Where it names a board, the binding rule is
[ADR-007](adr/007-esp32-rust-framework-and-toolchain.md): ESP32-C3 is committed,
the board is a compile-time profile.

## Implementation issues

309 issues across 17 milestones, each with context, scope, dependencies,
acceptance criteria, and verification commands.

| Milestone | Issues | Subject |
| --- | --- | --- |
| [M0](issues/M0/) | 13 | Foundation and engineering baseline |
| [M1](issues/M1/) | 19 | Domain model and MQTT protocol |
| [M2](issues/M2/) | 19 | Node simulator |
| [M3](issues/M3/) | 18 | Hub ingestion and SQLite |
| [M4](issues/M4/) | 13 | Node registry and health |
| [M5](issues/M5/) | 22 | Plant model and recommendations |
| [M6](issues/M6/) | 24 | Irrigation control and safety |
| [M7](issues/M7/) | 15 | Cloud API and PostgreSQL |
| [M8](issues/M8/) | 18 | End-to-end test environment |
| [M9](issues/M9/) | 22 | ESP32 Rust firmware |
| [M10](issues/M10/) | 13 | Real soil sensor |
| [M11](issues/M11/) | 15 | Real pump and safety hardware |
| [M12](issues/M12/) | 19 | Rust UI |
| [M13](issues/M13/) | 31 | Multi-plant home system |
| [M14](issues/M14/) | 16 | Field readiness architecture |
| [M15](issues/M15/) | 14 | Per-plant adaptive water model |
| [M16](issues/M16/) | 16 | Verified watering |

Issue identifiers are stable labels, not execution gates. Follow actual
functional dependencies and the [prototype order](architecture/dependency-graph.md).
M11 prototype exit depends on the minimal M12 interface; numeric milestone order
does not prevent this acyclic dependency.

## Validation

```bash
cargo run -p rhizo-docscheck
```

`rhizo-docscheck` is a dependency-free Rust tool that verifies the planning
artefacts are internally consistent: required files exist, identifiers are
unique, every `M*-*` / `ADR-*` / `PRD *` / `SAFETY-*` / `SCEN-*` reference
resolves, relative links resolve, the issue dependency graph is acyclic, and
dependencies form a valid execution order independent of numbering.

It is planning tooling, not a product crate - never shipped, and never a
dependency of a runtime crate. M0-011 adopted it into the root workspace, which
is why the command above is `-p rhizo-docscheck` rather than a `--manifest-path`.

## Conventions

| Kind | Form | Example |
| --- | --- | --- |
| Milestone | `M<n>` | `M6` |
| Issue | `M<n>-NNN` | `M6-009` |
| ADR | `ADR-NNN` | `ADR-006` |
| PRD | `PRD NNN` | `PRD 060` |
| Safety invariant | `SAFETY-NNN` | `SAFETY-006` |
| Test scenario | `SCEN-NNN` | `SCEN-040` |
| Functional requirement | `F-NNN-NN` | `F-060-20` |

Safety tests are named `safety_NNN_<description>`, so `cargo test safety_` runs
the entire safety suite.

Full conventions, including issue sizing and the definition of milestone
completion: [ROADMAP.md §5](../ROADMAP.md#5-planning-conventions).
