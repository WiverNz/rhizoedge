# Issue M13-049 - Camera Component on the Node

> **Execution scope, 2026-12-23:** **OPEN, specified 2026-12-23; implemented in one pass with M13-046 to M13-053.** Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 200](../../prd/200-universal-esp32-s3-node-and-node-camera.md) (F-200-09 to F-200-12, F-200-18) · **Decision:** [ADR-031](../../adr/031-modular-universal-node-and-esp32-s3.md) · **Depends on:** M13-048

See the [hardware analysis](../../hardware/esp32-s3-universal-node.md) and the [protocol proposal](../../protocol/node-camera-proposal.md).

## Acceptance criteria

- [ ] `provision camera on|off [flip v|h]`; off by default; shown in `show`
- [ ] Manifest Component `camera` with capabilities, status block as in the protocol proposal
- [ ] Own task below the pump guard and the main loop; the main loop never waits for a capture
- [ ] No capture during a dose, its settling time or with a pump command pending; a dose never waits beyond its timeout for a capture (test)
- [ ] Internal RAM floor and PSRAM size check before a capture (test)
- [ ] Schedule from retained `config`; compiled limits 10 min apart, 48 a day, 1 manual a minute; out-of-range keys refused and reported; nothing scheduled without a synchronised clock
- [ ] `commands/camera` capture and check with expiry, dedup and order; `command.result`
- [ ] Optional SD ring buffer with compiled count and size limits, oldest first; never internal flash
- [ ] Camera off between pictures; battery Nodes take a picture only on a scheduled wake within M14-016 limits
- [ ] Lamp state recorded with each picture; the Node never switches a lamp for a picture
