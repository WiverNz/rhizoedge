# Issue M13-037 - Grow light bring-up on the bench

> **Execution scope, 2026-12-23:** **OPEN, awaiting hardware.** Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 170](../../prd/170-grow-lights.md) · **Decision:** [ADR-029](../../adr/029-adaptive-lighting-and-plant-camera.md) · **Depends on:** M13-034 to M13-036, delivery of COP20FS and COM20

## Acceptance criteria

- [ ] Status check first; no reflash needed (the image has light channels); soil readings paused only by the owner's decision.
- [ ] Missing parts in hand: 5.5 x 2.1 mm pigtails, 1 A wire.
- [ ] COM20 polarity measured; walkthrough `grow-light-1-dfr0457` followed and the bench state updated with the owner's approval.
- [ ] Lamp off at plug-in, through a reset, a flash and a power cut (scope on DFR0457 VOUT first, lamp disconnected); off within 3 minutes without the Hub.
- [ ] On/off from the Hub with INA260 about 0.78 A / 18.7 W; Node limits provisioned and a renewed lamp still off at `max-on`.
- [ ] Calibration with the SEN0641; unplugged lamp gives "not confirmed" and a warning.
- [ ] Optional: PWM at 500 Hz measured for flicker and current before `dim`.
- [ ] Second lamp; temperatures of lamp and supply after a long run.
