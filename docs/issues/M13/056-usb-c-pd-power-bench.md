# Issue M13-056 - USB-C PD power bench for the Water Node

> **Status, 2026-12-24:** **WAITING FOR DELIVERY.** Software for the PD status is done
> (`provision husb238 on`). Does not gate M11. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **ADR:** [ADR-032](../../adr/032-pump-supply-switch-and-usb-c-pd-power.md) §2 ·
**Depends on:** M11-019, delivery of ORDER-29/30/37/38/42/43

## Goal

One USB-C socket powers the Water Node, with separate pump and logic branches, on a separate bench
with board #2. Board #1 keeps its supply and its SEN0601 telemetry.

## Scope

- Bench Wiring: [`power-usb-pd-15v`](../../wiring/archive/power-usb-pd-15v.json),
  [`power-tps63070-logic`](../../wiring/archive/power-tps63070-logic.json),
  [`node-usb-c-unified`](../../wiring/archive/node-usb-c-unified.json).
- Read-only HUSB238 driver (`firmware/node-app/src/env.rs`), kinds `pd_voltage`, `pd_current`.
- INA260 on the input with an existing provisioning: `provision ina260 0x40 supply`.

## Acceptance

- [x] HUSB238 decode and read-only sampling tested on the host; kinds validated; UI labels.
- [ ] A USB PD source with a 15 V PDO is available (none is in the inventory).
- [ ] 5807, 5991, PD3 and PD4 outputs measured with no load, also with a source without 15 V.
- [ ] Both converters measured with no load.
- [ ] Voltage at the DFR0523 at start and while running, tubes empty.
- [ ] Input power idle, sampling and pumping recorded from the INA260.
- [ ] Loss and return of the supply: the pump never moves, the Node returns disarmed.
- [ ] Weak or wrong source: recorded per source, nothing assumed.
