# Issue M12-007 - Implement inline SVG charts

> **Execution scope, 2026-11-22:** **Status: DEFERRED.** Keep the criteria below open for later hardening/expansion; they do not gate the first supervised plant experiment. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M12 · **PRD:** [PRD 120](../../prd/120-rust-ui.md) · **Depends on:** M12-004

## Context

ADR-009: charts are inline SVG generated in Leptos - no JavaScript charting
library, because that would reintroduce the toolchain this project excludes.

## Goal

Render the time series that make trends legible.

## Scope

- Moisture, EC, and weight over a selectable range
- **The target band shaded** on the moisture chart
- Watering events marked
- Axis labels and a legend
- Graceful handling of gaps and missing series
- Daily averages and a weekly report (F-120-47)

## Non-goals

- Zoom and hover tooltips - deferred; the band and markers carry most of the value.

## Dependencies

- M12-004

## Implementation notes

The target band plus watering markers is what turns a line into an
explanation: the operator sees the plant drying toward the band's lower edge and
a dose arresting it. That combination is most of the chart's value, which is why
interactivity is deferred rather than prioritised.

Show short silences as dashed linear estimates within the
[dashboard limits](../../../ui/rhizo-ui/README.md). Preserve hatching for
longer gaps, watering and sensor failures. Keep estimates out of the data.

### Daily averages and weekly report

Open the report from the telemetry dashboard. Default to the last completed
Monday through Sunday in the displayed time zone. Allow earlier weeks. Show
the dates, the total water applied across all plants and the average in mL/day.
Selecting a plant shows its own totals and seven daily rows alongside its
growing conditions. Use the Hub REST API so the report works without Cloud.

**Water applied.** Count each watering once on the day it occurred, even if
the Node uploaded it later. Use the measured volume when available, otherwise
label the Node's delivered volume as an estimate. Include recorded hand
watering as a separate user-reported contribution. Exclude suspected watering,
calibration runs, requested doses and safety budget credits. Count an
unassigned run once in the overall total and show it separately. The report
cannot infer how much water the plant absorbed.

For a complete week, divide the total by seven, including days with no
watering. If a volume is unknown or watering history has a gap, show the
known subtotal, flag the affected days and withhold the full-week average.

**Growing conditions.** For each day and the week, show the time-weighted
mean, minimum and maximum for air and soil temperature separately, relative
humidity and soil moisture where available. Use valid readings over covered
time, show coverage per series and preserve gaps and calibration boundaries.
Show missing readings as unavailable. Compute weekly statistics from the
underlying history before chart downsampling.

## Acceptance criteria

- [ ] All three series render as inline SVG.
- [ ] **The target band is shaded on the moisture chart.**
- [ ] Watering events are marked.
- [ ] The range selector works.
- [ ] Short estimates are labelled on hover. Longer or blocked gaps stay visible.
- [ ] A missing series (no scale fitted) is handled cleanly.
- [ ] No JavaScript library is used.
- [ ] A week with 100 mL of estimated Node delivery, 40 mL of hand watering
  and five dry days shows 140 mL and 20 mL/day. Replaying a dose leaves both
  figures unchanged.
- [ ] An unknown dose flags a partial total. A sensor outage reduces coverage
  for that series without changing a complete watering total.
- [ ] Daily and weekly conditions reflect unequal sample intervals. A week
  spanning a daylight saving change still has seven local dates.

## Verification

```bash
cd ui/rhizo-ui && cargo test charts::
```

## Tests required

- SVG generation.
- **Gap handling.**
- Band and marker placement.

## Documentation impact

- None.

## Files likely affected

```text
ui/rhizo-ui/src/components/chart.rs
```

## Progress, 2026-12-20

The [telemetry dashboard](../../../ui/rhizo-ui/README.md) draws moisture,
temperature and EC as inline SVG with ranges, zoom, gaps and event markers.
Watering events are marked from the ledger, from manual entries and as separate
suspicions. The target band and weight are not drawn, so this issue stays open.
