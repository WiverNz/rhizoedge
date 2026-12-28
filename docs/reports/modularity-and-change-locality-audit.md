# Rhizo Edge - Modularity and change locality audit

- **Audit date** 2026-12-27
- **Baseline** `e189904ae361e2e9f9a53ea4827971b4883a8968`
- **Scope** 307 reachable commits, 2026-08-25 through 2026-12-27, plus a separate snapshot of Power Management work in progress
- **Status** Research complete. The implementation plan is a proposal. No remediation has been implemented or verified by this audit.

The audit used read-only Git history, manifests, code, tests and documentation. No builds, runtime tests, migrations, generators, hardware operations or external Bench Wiring calls were performed. References to line numbers and counts refer to the baseline unless explicitly marked as work in progress. Paths in code spans are repository-relative unless a directory is specified.

## 1. Decision summary

**Keep the current architecture and improve its extension points.** Rhizo Edge has useful boundaries between the Hub, Node, Cloud and UI. The recurring cost comes from encoding the same facts independently across those boundaries. A new measurement, hardware model or configuration field can require coordinated edits to registries, conversions, validation, simulation, UI and documentation.

There are two distinct costs. Introducing OTA or a new MCU family requires work across the system. Supporting the next commercial model with an existing driver should usually take one description and a compatibility check. Today the second case still touches shared files that unrelated developers also edit.

The strongest evidence is the combination of three observations.

- Among 95 feature commits, 36 changed more than 30 files. Only 14 changed more than 30 implementation files.
- Among 20 recent features spanning at least five subsystems, 18 changed more than 30 files. The median was 57.5 files.
- Two recent feature commits drawn from the 55 containing implementation changes shared at least one implementation path in 58.8% of possible pairs. This measures review and integration overlap. Git conflict rates cannot be inferred from it.

**Start with the two P0 investigations.** The shared measurement filter accepts three scale kinds as primary control candidates. The NAU7802 excitation check compares a raw model ID where other checks resolve a driver ID. Both deserve narrowly scoped regression tests before moving code. Neither finding establishes physical actuation or an observed hardware failure.

### How to use this report

- [History and methodology](#2-history-and-methodology) and [hotspots](#4-change-hotspots-and-parallel-work) establish the baseline.
- [Dependency graph](#5-workspaces-and-dependency-direction) through [Power Management](#15-power-management-in-progress) explain the implementation and its trade-offs.
- [Change scenarios](#16-change-scenarios-and-file-budgets) trace eleven common changes and distinguish required work from repeat registration.
- [ADR review](#17-architecture-decisions-versus-implementation) and [ownership matrix](#18-target-ownership-and-registration) identify decisions to retain or revisit.
- [Implementation backlog](#19-implementation-backlog) gives proposed work IDs, dependencies, file ownership and acceptance tests. The IDs are local to this report.
- [Delivery and measurement](#20-delivery-verification-and-measurement) describes parallel work, rollout, rollback and success metrics.

The [roadmap](../../ROADMAP.md), accepted architecture decisions and normative protocols retain their authority. Check the current branch before implementing a task, especially where Power Management overlaps this snapshot.

### Engineering assessment

Scores are engineering judgments, rounded to half a point on a ten-point scale. They are separate from the measured Git statistics.

| Area | Score | Assessment |
| --- | ---: | --- |
| Overall system architecture | 8 | Clear operational responsibilities |
| Cargo boundaries | 8 | Acyclic internal dependencies and useful toolchain separation |
| Domain and Policy | 8.5 | Strong separation of decisions from I/O |
| MQTT contracts | 7 | Extensible data model with manual classification |
| Hardware abstraction layer | 8 | Useful peripheral and platform ports |
| Cross-platform portability | 7.5 | Shared behavior with documented platform differences |
| OTA | 8 | Shared update engine with platform adapters |
| Board Resources | 8 | M13-057 consolidated resource allocation |
| Hardware registry | 5 | Multiple owners of the same model facts |
| Driver extension | 5 | Too much manual integration |
| Node configuration | 4.5 | Repeated conversions and partial reconstruction |
| Hub API | 5 | Central routing and mixed responsibilities |
| Storage | 5.5 | Write ownership and transactions spread into the Hub |
| Simulator | 5 | Repeated hardware integration logic |
| Events and notifications | 6 | Good isolation with repeated rule and provider lists |
| UI | 4.5 | Most prominent recurring integration points |
| Independent development | 5 | Frequent intersection of unrelated changes |
| Overall change locality | 5 | Targeted refactoring warranted |

## 2. History and methodology

### Sampling and classification

Read the history with `git --no-optional-locks log --numstat -M --date=short --format="@@@%h|%ad|%s" e189904`. The date is the author date. The reachable history contained no merge commits. For this snapshot, August contributed 60 commits, September 31, October 22, November 20 and December 174. December accounts for more than half of the sample. Avoid extrapolating its rate to an ordinary month.

Classify subjects by the lowercased prefix before a colon, opening parenthesis or space. For example, `fix(ui)` counts as `fix`. A label does not guarantee a small scope. The recent window covers December 20-27 inclusive. It contains 156 commits, including 77 feature or fix commits with at least one implementation file. The latter set has 55 features and 22 fixes.

Count paths once per commit, using the destination of a detected rename. Count additions and deletions separately. Binary changes contribute files and zero text lines. Mode changes can also contribute files without text churn. A task group uses the union of paths across its listed commits. The groups are a manual sample of related work, with no claim of complete issue attribution.

Assign each path to the first applicable category.

| Code | Contents |
| --- | --- |
| L | Files under a `locales/` directory |
| G | `Cargo.lock` and `.sqlx/` metadata |
| W | `docs/wiring/`, including generated walkthroughs and manually maintained diagrams |
| D | Other `docs/` files and Markdown anywhere, including the runtime hardware catalog under `docs/` |
| T | Dedicated tests, test helpers, fixtures, scenarios, fakes, proptest regressions and `notify/isolation.rs` |
| I | Rust, CSS, HTML, C and header files under package trees, plus migrations |
| O | Other files, including manifests, scripts, proxy configuration, CI, deployment and assets |

An inline test stays in its implementation file. The implementation count consequently includes some test work. A script counted as O can contain substantial logic. `docs/hardware/catalog.json` counts as D but is compiled into the Hub. W is separate because a generated walkthrough and a physically maintained state file have different review requirements. Excluding a category from a metric never removes the need to review it.

Package counts use the touched package trees under `crates/`, `tools/`, `firmware/` and `ui/`, counting `ui/rhizo-ui/src-tauri` separately. Tests and manifests count toward packages. Subsystems use implementation paths only. Platform firmware and Node App form one group, both UI packages another, both Cloud packages another, tools another, and telemetry/build information another. Migrations belong to Storage. The shared OTA library `crates/firmware` remains separate from the platform firmware group. Other packages are their own groups. A task may touch more subsystems than package directories when it changes SQL without changing the Storage package.

P90 uses the nearest rank, sorted ascending. The threshold is strictly greater than 30.

### Distribution across the repository

| Population | Commits | Median files | P90 files | Over 30 files | Median I | Over 30 I |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Full history | 307 | 10 | 52 | 56 | 1 | 16 |
| All features | 95 | 25 | 76 | 36 | 10 | 14 |
| All fixes | 85 | 7 | 26 | 6 | 2 | 0 |
| December 20-27 | 156 | 12 | 59 | 35 | 2 | 12 |
| Recent features | 60 | 25.5 | 76 | 25 | 12 | 10 |
| Recent fixes | 37 | 7 | 26 | 3 | 2 | 0 |
| Recent features with implementation | 55 | 27 | 76 | 25 | 13 | 10 |
| Recent fixes with implementation | 22 | 14 | 33 | 3 | 5 | 0 |

Across the full history, 37.9% of features and 7.1% of fixes exceeded 30 files. Before December 20, the 24 features with implementation had a median of 27.5 files and 11.5 implementation files. The recent comparable medians are 27 and 13. The short and uneven history supports a diagnosis of recurring coupling. It does not establish a steady month-by-month increase in scope.

### Feature breadth

| Subsystems in recent implementation features | Commits | Median files | Median I | Over 30 files |
| --- | ---: | ---: | ---: | ---: |
| 1 | 11 | 10 | 3 | 2 |
| 2-4 | 24 | 23.5 | 11 | 5 |
| 5 or more | 20 | 57.5 | 31.5 | 18 |

The median text churn for the last group was 5,116 lines, compared with 342 lines for one-subsystem features. This makes feature breadth a better starting point for review planning than the raw count of paths alone.

## 3. Representative changes

### Individual commits

All counts below follow section 2. P counts packages and S counts subsystems. O is the remainder, so the category counts can be reconciled with the total. The diff counts all textual additions and deletions.

| Commit | Scope | Files | P | S | I | D | T | L | G | W | O | Diff |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `436ee44` | SEN0601 Modbus RTU | 13 | 2 | 1 | 11 | 2 | 0 | 0 | 0 | 0 | 0 | +653 / -18 |
| `0459992` | Periodic deep sleep | 37 | 6 | 5 | 23 | 7 | 6 | 0 | 0 | 0 | 1 | +1607 / -112 |
| `2919857` | Runtime power mode | 22 | 3 | 3 | 12 | 4 | 1 | 4 | 0 | 0 | 1 | +606 / -39 |
| `39cdfc0` | Lighting, environment, power and ESP32-C6 | 76 | 8 | 7 | 52 | 12 | 6 | 4 | 0 | 0 | 2 | +5071 / -177 |
| `cd27c88` | Pico 2 WH and SH1106 | 35 | 3 | 1 | 17 | 6 | 1 | 0 | 3 | 0 | 8 | +5313 / -146 |
| `cfd6b72` | SEN0575 and rain-aware watering | 71 | 9 | 7 | 49 | 13 | 3 | 4 | 0 | 1 | 1 | +4940 / -44 |
| `52b78a3` | Configurable rain threshold | 31 | 7 | 7 | 16 | 7 | 3 | 4 | 0 | 0 | 1 | +590 / -65 |
| `e94d70c` | Modular Node resources and camera work | 113 | 9 | 7 | 70 | 16 | 11 | 4 | 4 | 0 | 8 | +10597 / -375 |
| `e62e430` | Signed Wi-Fi OTA | 87 | 9 | 7 | 39 | 12 | 16 | 4 | 3 | 2 | 11 | +11586 / -140 |
| `dd292f0` | Signed OTA follow-up | 33 | 6 | 6 | 17 | 6 | 2 | 4 | 0 | 1 | 3 | +941 / -102 |
| `3db2639` | DFR0457 pump supply switch | 46 | 7 | 5 | 24 | 12 | 1 | 4 | 0 | 5 | 0 | +3468 / -112 |
| `6630b13` | Hardware Setup M13-057 | 74 | 10 | 8 | 48 | 7 | 5 | 4 | 4 | 0 | 6 | +6759 / -1016 |
| `76eac1b` | Hardware Setup follow-up | 40 | 8 | 6 | 24 | 10 | 2 | 4 | 0 | 0 | 0 | +2311 / -388 |
| `d93fab8` | Notifications | 26 | 2 | 3 | 15 | 5 | 1 | 4 | 0 | 0 | 1 | +2484 / -9 |
| `9e4794c` | Observer changes | 25 | 5 | 5 | 15 | 1 | 1 | 4 | 0 | 0 | 4 | +1837 / -39 |
| `f5202a5` | SMTP, webhook and Home Assistant | 34 | 5 | 5 | 14 | 7 | 1 | 4 | 1 | 0 | 7 | +3214 / -204 |
| `0ddf283` | Scale calibration | 59 | 9 | 8 | 33 | 11 | 8 | 4 | 0 | 1 | 2 | +5922 / -89 |
| `56ca0d5` | NAU7802 and KIT0176 support | 50 | 6 | 7 | 24 | 11 | 5 | 4 | 0 | 5 | 1 | +5230 / -683 |
| `5724411` | Excitation load check for two load cells | 22 | 3 | 3 | 9 | 2 | 2 | 4 | 0 | 4 | 1 | +684 / -293 |
| `9bdd529` | First Pico 2 W bring-up | 25 | 3 | 2 | 8 | 10 | 0 | 0 | 1 | 3 | 3 | +1359 / -125 |
| `83787ca` | Pico 2 W follow-up | 37 | 7 | 4 | 15 | 2 | 3 | 4 | 2 | 0 | 11 | +3757 / -129 |
| `e189904` | RP2350 bootloader rollback | 16 | 2 | 2 | 5 | 9 | 1 | 0 | 0 | 1 | 0 | +384 / -84 |

The rain threshold commit also introduced `rain_gauge_uptime`, a unit, restart detection and simulation of lost power. Eight of its 16 implementation paths changed by eight lines or fewer. Review both the small integration edits and the larger behavioral change. A short commit subject can hide a second feature.

### Functional slices across commits

| Scope | Commit IDs | Unique paths | Unique I | Packages |
| --- | --- | ---: | ---: | ---: |
| OTA | `e62e430`, `dd292f0`, `ec9c0f4` | 98 | 46 | 9 |
| Hardware Setup | `6630b13`, `76eac1b`, `e47854f` | 86 | 57 | 10 |
| Scales and catalog | `0ddf283`, `56ca0d5`, `a731486`, `5724411` | 71 | 39 | 9 |
| Pico 2 W bring-up and rollback | `9bdd529`, `83787ca`, `e189904` | 57 | 20 | 8 |
| Deep sleep and runtime mode | `0459992`, `11b08e0`, `2919857` | 56 | 33 | 7 |
| Events, alerts and notifications | `d93fab8`, `9e4794c`, `4558d1f`, `f5202a5` | 53 | 27 | 5 |

For example, the three Hardware Setup commits contain 118 path touches but only 86 distinct paths. Moving the board tables into a shared crate accounts for a one-time cost. Adding one more model should not repeat that move.

### Small changes and fixes

| Commit | Change | Files | I | Diff |
| --- | --- | ---: | ---: | ---: |
| `08cd30c` | Infallible release conversion | 1 | 1 | +1 / -1 |
| `3df5aaf` | Prevent the MQTT client from blocking the pipeline | 1 | 1 | +96 / -45 |
| `351737e` | Save the UI range | 3 | 1 | +77 / -6 |
| `e47854f` | Hardware Setup wording | 4 | 0 | +4 / -4 |
| `74318be` | Manual rain event | 4 | 3 | +98 / -1 |
| `11b08e0` | Deep sleep drift and duplicate readings | 6 | 3 | +117 / -10 |
| `45cffbe` | Cut driver power on loss of permission | 6 | 2 | +648 / -75 |
| `4558d1f` | Notification queue poison row | 18 | 7 | +244 / -322 |

`45cffbe` changed only `firmware/esp32-node/src/hal/pump.rs` and `firmware/node-app/src/pump_run.rs` in the implementation. Bench Wiring accounted for 606 of 723 changed lines. The platform adapter and shared control logic form a sensible boundary for that correction. The manual rain fix changed `api/annotations.rs`, `event_types.rs` and `watering_detector.rs` within the Hub. The pipeline fix stayed in `crates/hub/src/pipeline/mod.rs`.

### Composition of large diffs

For the 28 recent implementation features and fixes over 30 files, each file is counted once per commit.

| Category | Path touches | Changed text lines |
| --- | ---: | ---: |
| Implementation | 808 | 84,152 |
| Documentation | 478 | 15,924 |
| Other files | 163 | 3,602 |
| Tests | 123 | 9,866 |
| Localization | 88 | 8,358 |
| Lockfiles and SQLx metadata | 28 | 4,234 |
| Bench Wiring | 18 | 8,691 |
| Total | 1,706 | 134,827 |

Implementation accounts for about 47% of path touches and 62% of text churn. `f2a6909` changed 208 paths including 186 documentation files. A single new lockfile in `83787ca` contributed 1,198 lines. Wiring accounted for 1,992 lines in `56ca0d5` and 2,195 in `3db2639`. The broad terminology refactor `cf6fa0f` and punctuation change `1e7c87f` are excluded from the recent feature/fix hotspot sample.

Keep tests, reference material and generated artifacts visible in reviews. Group them separately to reveal the behavior and compatibility changes that deserve close inspection.

## 4. Change hotspots and parallel work

For hotspot counts and overlap, normalize historical `crates/edge-controller/` to `crates/hub/`, `crates/device-simulator/` to `crates/node-simulator/`, `migrations/edge/` to `migrations/hub/` and the renamed simulator `src/device.rs` to `src/node.rs`. Count each normalized path at most once per commit. Other moves can still split counts.

### Frequently edited paths

The denominator is the 77 recent implementation features and fixes.

| Path | Commits | Share |
| --- | ---: | ---: |
| `ui/rhizo-ui/src/locales/{de,en,es,ru}.json` | 40 each | 52% each |
| `ROADMAP.md` | 36 | 47% |
| `ui/rhizo-ui/src/dashboard.rs` | 30 | 39% |
| `ui/rhizo-ui/style.css` | 27 | 35% |
| `crates/hub/src/api/server.rs` | 24 | 31% |
| `migrations/hub/0001_initial.sql` | 23 | 30% |
| `ui/rhizo-ui/Caddyfile` | 22 | 29% |
| `crates/storage/src/migrate.rs` | 20 | 26% |
| `crates/node-simulator/src/node.rs` | 19 | 25% |
| `ui/rhizo-ui/src/main.rs` | 19 | 25% |
| `firmware/esp32-node/src/run.rs` | 19 | 25% |
| `crates/hub/src/main.rs` | 17 | 22% |
| `ui/rhizo-ui/src/manage.rs` | 16 | 21% |
| `ui/rhizo-ui/src/model.rs` | 16 | 21% |
| `firmware/node-app/src/env.rs` | 15 | 19% |
| `crates/hub/src/api/mod.rs` | 15 | 19% |
| `ui/rhizo-ui/src/hardware.rs` | 14 | 18% |

Across the longer sample of 131 implementation features and fixes, the normalized simulator `node.rs` changed 33 times, Hub API `server.rs` and UI `dashboard.rs` 30 times each, the Hub baseline 28 times, and Storage `migrate.rs`, Hub `main.rs` and ESP32 `run.rs` 26 times each. These are recurring integration points.

### Files that change together

| Pair or group | Joint edits | Interpretation |
| --- | ---: | --- |
| Four locale JSON files | 40 | All four edited together every time |
| UI `dashboard.rs` and `style.css` | 22 | Layout and global styling |
| Storage `migrate.rs` and Hub `0001_initial.sql` | 19 | Schema and exact baseline assertions |
| Hub `api/server.rs` and `Caddyfile` | 16 | Two lists of HTTP routes |
| UI `dashboard.rs` and `main.rs` | 16 | UI module registration and navigation |
| Hub `api/server.rs` and `api/mod.rs` | 15 | Central registration of handlers |
| UI `hardware.rs` and `manage.rs` | 13 | Parsing and rendering routes |
| Simulator `capabilities.rs` and `node.rs` | 11 | Hardware declarations and integration |
| Node App `env.rs` and `provision.rs` | 10 | Peripheral settings and console commands |
| MQTT `payload/status.rs` and simulator `node.rs` | 10 | Contract changes propagate to runtime |
| Hub `notify.rs` and `notify/delivery.rs` | 6 of 6 | Rules and message presentation |
| Hub `api/setup.rs` and UI `setup_view.rs` | 5 of 5 | Setup API and UI evolve together |

The last two samples are small. Co-editing can be appropriate, especially when adding a capability and its UI together. The stronger signal is a repeated edit that conveys the very same fact in each location.

### Pairwise overlap

For every unordered pair of commits, compare the sets of normalized paths. Repeat with implementation paths only. For the sensitivity check, remove the most frequently touched implementation paths from both sets before comparing.

| Measure | Result |
| --- | ---: |
| Any path shared, all recent implementation features and fixes | 1,891 / 2,926 (64.6%) |
| Implementation path shared | 1,302 / 2,926 (44.5%) |
| Implementation path shared, features only | 873 / 1,485 (58.8%) |
| Implementation overlap excluding the top 5 paths | 1,012 / 2,926 (34.6%) |
| Excluding the top 10 paths | 843 / 2,926 (28.8%) |
| Excluding the top 15 paths | 725 / 2,926 (24.8%) |

Related follow-ups remain in this sample. Two edits can also touch separate functions in the same file. Removing paths mathematically is a sensitivity check, not a forecast of the conflict rate after refactoring. To measure real conflicts, record actual conflict resolutions and review delays during parallel development.

## 5. Workspaces and dependency direction

There are 24 Cargo packages and seven workspaces at the baseline. The [root workspace](../../Cargo.toml) has 18 members. Node App, ESP32, RP2350, RP2350 Boot, the UI and its Tauri shell have separate workspace roots. The separation serves different targets, toolchains and build environments.

### Direct internal package dependencies

Fan-in counts packages that depend on the named package. Fan-out counts direct dependencies on other project packages. Counts use ordinary manifest dependencies, including target-specific declarations. Build and development dependencies are excluded. This is a static graph, without Cargo feature resolution or a build.

| Package | Fan-in | Fan-out |
| --- | ---: | ---: |
| `rhizo-mqtt-contract` | 10 | 0 |
| `rhizo-policy` | 6 | 1 |
| `rhizo-telemetry` | 5 | 0 |
| `rhizo-firmware` | 4 | 1 |
| `rhizo-board-resources` | 3 | 0 |
| `rhizo-domain` | 2 | 2 |
| `rhizo-node-app` | 2 | 3 |
| `rhizo-storage` | 1 | 2 |
| `rhizo-cloud-client` | 1 | 1 |
| `rhizo-wiring` | 1 | 0 |
| `node-simulator` | 1 | 5 |
| `rhizo-hub` | 0 | 9 |
| `esp32-node` | 0 | 4 |
| `rp2350-node` | 0 | 4 |
| `cloud-api` | 0 | 1 |
| `rhizo-ui` | 0 | 0 |
| `rhizo-scenarios` | 0 | 2 |
| `rhizo-testkit` | 0 | 1 |
| `rhizo-build-info`, `rp2350-boot`, `rhizo-desktop`, `bench-dmm`, `rhizo-docscheck`, `rhizo-devctl` | 0 each | 0 each |

No cycle was found in the direct internal dependency graph. The highest fan-in belongs to shared contracts and policy. This is appropriate for libraries that must behave identically across products. Keep their public surfaces stable.

The following arrows point from a consumer to its dependencies. The graph omits support libraries for clarity.

```text
Hub -> Domain -> Policy -> MQTT Contract
Hub -> Storage -> MQTT Contract
Hub -> Board Resources, Firmware, Cloud Client, Wiring
Simulator -> Board Resources, Firmware, Policy, MQTT Contract
ESP32 and RP2350 -> Node App, Firmware, Policy, MQTT Contract
Node App -> Board Resources, Policy, MQTT Contract
```

At runtime, the UI calls Hub REST, Nodes exchange MQTT messages with the Hub, and the Hub sends history to the optional Cloud API through its Cloud client. Runtime protocols introduce coupling that Cargo cannot see. For example, the UI has zero internal package dependencies but knows REST JSON shapes, model IDs, measurement names, units, event labels, notification channels and some calibration limits.

### Large files and cohesion

Line counts include comments and inline tests. The table uses paths relative to `crates/` for host packages, `firmware/` for platform code and `ui/rhizo-ui/src/` for UI files.

| File | Lines | Review focus |
| --- | ---: | --- |
| `scenarios/src/scenarios/mod.rs` | 4,716 | All scenario families in one catalog |
| `node-simulator/src/node.rs` | 4,017 | Node lifecycle, configuration, modeling and publications |
| `hub/src/control/command.rs` | 2,242 | Command lifecycle and extensive tests |
| UI `owner.rs` | 2,197 | Several independent owner workflows |
| `hub/src/api/components.rs` | 2,100 | Plan, validation, conversion, persistence, execution |
| `hub/src/api/watering.rs` | 2,061 | API and extensive tests |
| `node-app/src/env.rs` | 1,943 | Drivers, integration and tests |
| `storage/src/repo/command.rs` | 1,856 | Command persistence |
| `esp32-node/src/run.rs` | 1,797 | Platform orchestration |
| `hub/src/api/grow_lights.rs` | 1,682 | Lighting management |
| UI `dashboard.rs` | 1,675 | State, navigation and layout |
| `node-simulator/src/command.rs` | 1,636 | Command handling |
| UI `manage.rs` | 1,553 | Routing and management pages |
| `hub/src/api/series.rs` | 1,520 | Time-series preparation |
| `hub/src/api/custom.rs` | 1,519 | Several owner-defined entities |
| `hub/src/api/hardware.rs` | 1,516 | Hardware state aggregation |
| `hub/src/api/setup.rs` | 1,435 | Setup, wiring, calibration and diagnostics |
| `mqtt-contract/src/payload/status.rs` | 1,424 | Multiple contract areas |
| `hub/src/notify.rs` | 1,277 | Rules, state transitions and observation |
| `migrations/hub/0001_initial.sql` | 1,088 | Entire prototype schema |

The test section starts around line 703 in `api/watering.rs`. Tests account for much of `domain/src/irrigation/gate.rs` as well. In contrast, the simulator's `node.rs` has about 2,765 lines before its main test module, and UI `owner.rs` is mostly implementation. Split by responsibility and evidence of repeated edits. A pure file move that leaves every model requiring the same edits offers little benefit.

The first candidates for decomposition are Hub `api/components.rs`, simulator `node.rs`, Node App `env.rs`, UI `owner.rs`, `dashboard.rs` and `manage.rs`, MQTT `payload/status.rs`, Hub `notify.rs` and `api/server.rs`, and the scenario catalog. Preserve the command and safety boundaries while doing so.

## 6. Domain, Hub and Cloud

### Domain and Policy

The Domain has a useful separation of time and I/O. The static scan found no direct `Utc::now()` or `SystemTime::now()` calls in Domain. It depends on Policy and MQTT Contract. The [irrigation directory](../../crates/domain/src/irrigation) separates budget, gate, machine, no-delivery behavior and types. Keep `Clock` injection and exactly one pure `rhizo_policy::evaluate_offline` implementation for platforms that support it.

[Hub scale logic](../../crates/hub/src/scale.rs) mixes load cell characteristics, excitation calculations, raw readings, calibration, steady-state checks, mass conversion, dose verification, SQLite access and JSON output. Move deterministic calculations with typed inputs to `crates/domain/src/scale/`. Keep settings, units, calibration queries and writes in a repository. Have the Hub compose those results into responses. A change to the calibration algorithm should be testable with no HTTP server or database.

### Hardware responsibilities inside the Hub

[The Component API](../../crates/hub/src/api/components/mod.rs) couples several independently changing responsibilities.

| Existing function | Current responsibility | Proposed home under `crates/hub/src/` |
| --- | --- | --- |
| `model`, `model_key` | Resolve built-in and owner-defined model IDs | `hardware/identity.rs` |
| `resource_check`, `check` | Plan validation and board requirements | `hardware/validation.rs` |
| `observed_plan`, `observed_model` | Reconstruct the observed configuration | `hardware/observed.rs` |
| `excitation` | Scale-specific plan checks | Scale validation called on resolved Components |
| `provision` | USB instructions | `hardware/provisioning.rs` |
| `changes`, `reachable` | Compute changes and what a Node can confirm | `hardware/diff.rs` |
| `peripherals` | Map a plan to MQTT settings | `hardware/configuration.rs` |
| `reconcile` | Resolve desired, sent, applied and observed state | `hardware/reconciliation.rs` |
| `save`, `stored` | Plan persistence and revisions | Storage hardware repository |
| `send` | Coordinate publication | Configuration service |
| `apply`, `rollback`, `discard` | REST entry points | `api/components.rs` |

Use a typed resolved plan between these modules. Resolve a user-facing model ID once, retain that ID for display and history, and pass the canonical driver ID into every driver-specific decision. This removes repeated database lookups and inconsistent string matching. Preserve the distinction between an expected Node, a provisioned Node and one that has actually reported its capabilities.

[Hardware Setup](../../crates/hub/src/api/setup.rs) also handles board descriptions, suggestions, history, wiring, calibration runs, replacement and diagnostics. Extract the application services as they acquire additional clients. Keep the REST layer responsible for decoding, access checks, error mapping and response formatting.

### Cloud and history

Cloud remains an optional, append-only history sink outside local control. The observer exports a stable `observer.event` envelope through [outbox](../../crates/storage/src/repo/outbox.rs) and [Cloud API](../../crates/cloud-api/src/lib.rs). New observer subtypes normally travel within this envelope.

The top-level sync kind lists in outbox, Cloud API and ADR-005 require coordination. Existing tests compare the catalog with ADR-005. Retain independent interoperability tests if a small shared sync contract later replaces the duplicate lists. This is low priority. A new sensor model should require no Cloud schema or endpoint change unless it introduces new sync semantics.

## 7. Storage and schema evolution

### Write ownership

Storage already has repositories for annotation, binding, command, ingest, intent, lockout, outbox, plant, profile, query, retention and rollup. New functionality often writes directly from the Hub. A static text search for `sqlx::query` in source paths excluding names containing `test` produced the following counts. Inline tests and test-only modules with other names remain in the scan.

| Scope | Files with matches | Occurrences |
| --- | ---: | ---: |
| Hub total | 63 | 684 |
| Hub API subset | 28 | 311 |
| Notifications subset | 8 | 137 |
| Storage | 15 | 260 |

The counts measure where SQL is written in the source tree. They do not measure executed queries or database load. Direct queries make a schema change reach HTTP handlers, background jobs and domain operations. The most important boundary is the transaction for a state change. Feature-specific read models can stay close to their consumers when the query and response are tightly related.

[ADR-004](../adr/004-sqlite-hub-persistence-model.md) says only the pipeline task owns writes. The current API, notification observer, event type synchronization, hardware setup, calibration and firmware registration perform writes independently. Decide explicitly whether to retain multiple coordinated writers or change ownership. Keep the ingest deduplication transaction, command persistence before publication, and outbox consistency under either design.

### Calibration transaction example

At [`api/scales.rs` lines 417-426](../../crates/hub/src/api/scales.rs#L417-L426), accepting a calibration writes the new factor, then separately clears the tare, then records `scale.calibrated`. The tare update result is discarded. The reading path filters tare by physical unit. A new factor on the same unit can therefore leave an old tare in force if the second write fails. The audit established the separate writes and ignored error by inspection. The failure path was not exercised.

Introduce a Storage operation that accepts the factor and clears the previous tare atomically while checking the current physical unit. Define whether recording the event must be durable with acceptance. If delivery is asynchronous, commit a durable local fact or an outbox entry in the same transaction when required. Never hold a transaction open during external delivery.

### The baseline migration hotspot

[The Hub baseline](../../migrations/hub/0001_initial.sql) and [Storage migration tests](../../crates/storage/src/migrate.rs) changed together 19 times in the recent sample. The test `canonical_baseline_contains_the_final_schema` asserts one version, `[1]`, and checks exact schema contents. Six commits changed the baseline after `v0.1.11` through the audit revision. The repository already has tags `v0.1.1` through `v0.1.11`.

The [local bench runbook](../operations/local-bench.md) documents a prototype exception. [`scripts/database/addobjects.py`](../../scripts/database/addobjects.py) aligns the existing local database with the edited baseline and updates its checksum. [The versioning policy](../protocol/versioning-policy.md) calls for immutable applied migrations after the first release or deployment. Clarify which existing installations must upgrade and where the prototype exception ends. Tags alone do not identify installed states.

Proposed direction after the decision:

```text
migrations/hub/
    0001_initial.sql
    0002_node_power.sql
    0003_notification_channels.sql
    0004_scale_history.sql
```

Names are illustrative. Select a unique version convention suitable for parallel work. Inventory known checksums first. A database with a different version-1 checksum needs an explicit supported transition. Do not silently rewrite applied checksums or assume every existing installation has the current baseline. Retain backup, clean creation, supported upgrades, row preservation, transaction, constraints and failure tests. Organize schema assertions by feature while retaining a check that a fresh and upgraded database are equivalent.

## 8. Hardware registry, boards and identity

### What M13-057 improved

[ADR-033](../adr/033-hardware-setup-through-the-hub.md) and [M13-057](../issues/M13/057-hardware-setup-through-the-hub.md) moved board tables and allocation into [Board Resources](../../crates/board-resources/src). The Hub, simulator and firmware ultimately use the same allocator. Platform resource files largely re-export the shared tables. `boards::ALL`, `models::MODELS`, `Need` and `ModelSpec` provide a good starting point.

This was a valuable one-time refactoring even though it increased the initial diff. Preserve the compiled pin plans, reserved resources, conflict reporting and final Node checks. A plan accepted by the Hub can still be refused by a Node with a different version, configuration or local limit.

### Facts with more than one owner

| Fact | Current representations |
| --- | --- |
| Model ID and bus | Hardware catalog, Board Resources, driver, simulator capabilities |
| I2C address | Catalog, model spec, driver constants, simulator |
| Instance limits | Model spec, firmware checks and some Hub checks |
| Measurement kinds | Catalog, firmware capabilities and simulator |
| Remote support | Catalog setup, `ModelSpec.remote`, Hub `REMOTE` and `REMOTE_HARDWARE` |
| Required configuration feature | Catalog, MQTT feature checks and Hub plan logic |
| USB provisioning | Catalog hints, Hub command formatting and Node console parser |
| Converter settings | MQTT contract, Hub, firmware and UI |
| Diagnostics | Catalog, Node sampling and Hub views |
| Names and labels | Catalog, UI and translations |
| Wiring | Product catalog, Bench Wiring catalog, instance links and walkthroughs |

For SHT45 and VEML7700, relevant facts occur in `docs/hardware/catalog.json`, `crates/board-resources/src/models.rs`, Hub `api/components.rs`, MQTT `payload/status.rs`, Node App `env.rs`, `provision.rs`, `remote.rs` and `resources.rs`, and simulator `cli.rs`, `capabilities.rs` and `node.rs`. The simulator alone lists these groups for application, resource checks, preview and address mapping.

There are existing safeguards. Hub `api/setup_tests.rs` compares remote support and I2C parameters for model specs with setup metadata. Node App `tests/board_resources.rs` compares selected addresses with drivers. Extend those checks in both directions. A new catalog entry missing from the model table should fail where the support status requires a driver. A passive accessory or planned board is a valid exception.

### Normalize identity before checking the plan

[Owner-defined models](../../crates/hub/src/api/custom.rs) can reference an existing built-in driver through `driver_model`. [Component resolution](../../crates/hub/src/api/components/mod.rs) already implements it. Compatible owner-defined models may require **zero repository changes**. Recording a model alone cannot install a driver or establish actual compatibility.

There is a concrete discrepancy. Resource and configuration paths use resolved keys, including the NAU7802 channel-B exception. [`excitation()`](../../crates/hub/src/hardware/checks.rs) filters enabled entries by `w.model == "nau7802"`. That comparison can exclude an owner-defined model linked to the same driver. The code mismatch is confirmed. Whether an accepted plan reaches the inconsistent path must be tested through the API. Review `pair`, `changes`, `touched` and UI `owner.rs` for the same distinction.

| Entity | Responsibility |
| --- | --- |
| Commercial hardware model | Stable product ID and human-facing metadata |
| Driver | Reviewed executable behavior and supported protocol |
| Capability | What the Component provides and can report |
| Resource requirement | Units, group constraints, address choices and limits |
| Component instance | A configured role and ID on a particular Node |
| Accessory | A passive or supporting part such as a load cell |
| Physical unit | Identity that changes when the installed part changes |
| Calibration | Coefficients and evidence bound to that physical unit |
| Board profile | Compiled board resources, platform constraints and verification status |

Several commercial models can share a driver. Two physical units of one model must still have distinct calibration histories. Two channels on one supported converter can share a chip and bus address while remaining distinct Components.

### Proposed catalog layout

Start from [the existing catalog](../hardware/catalog.json) and its current consumers. The eventual source layout could be one file per model or accessory. TOML is illustrative. Existing JSON is a valid choice and avoids a format migration.

```text
hardware/
    boards/
        esp32c3-devkitm1.toml
        pico2w.toml
    models/
        sht45.toml
        veml7700.toml
        nau7802.toml
        kit0176.toml
    accessories/
        adafruit-4540.toml
        adafruit-4541.toml
        sparkfun-tal220b.toml
    drivers/
        sht4x.toml
        veml7700.toml
        nau7802.toml
```

Illustrative metadata for a supported model, using a proposed driver family name:

```toml
id = "sht45"
driver = "sht4x"
category = "environment"
bus = "i2c"

[resources]
addresses = [68]
max_instances = 1

[capabilities]
measurements = ["ambient_temperature", "ambient_humidity"]

[configuration]
method = "node_config"
feature = "config.peripherals"
```

Derive Hub descriptions, static Rust resource metadata, capability declarations, UI parameter metadata, simulator declarations, registration checks and reference tables where each fact can be shared. Keep executable drivers, signal algorithms, independent physical models, platform HAL, hardware verification, trusted Node limits and safety authority in reviewed code.

Prefer deterministic build-time aggregation into `OUT_DIR` for Rust consumers. Preserve a documented, stable catalog interface for non-Cargo consumers such as the wiring bridge, packaging and documentation. Do not remove the tracked JSON path until those consumers can read an equivalent artifact. A single giant hand-edited registry would preserve contention. Prefer local declarations with a small composition point and uniqueness checks.

## 9. Firmware and HAL

[Node App ports](../../firmware/node-app/src/ports.rs) include `Pump`, `SoilSensor`, `TankSensor`, `LeakSensor`, `Scale`, `Clock`, `Monotonic`, `NvsStore`, `PowerRail`, `BatterySensor`, `I2cBus`, `LightOutput`, `Watchdog` and `Rng`. A new driver on an existing I2C bus should usually use the existing port on both platforms. Platform-specific initialization, transport quirks, resource assignments and timing constraints still belong to the relevant platform.

[`env.rs`](../../firmware/node-app/src/env.rs) contains SHT45, VEML7700, INA260, HUSB238 and SEN0641 driver code alongside peripheral configuration, validation, capability declarations, sampling, rain and scale integration, diagnostics and tests. The shared loop has too many reasons to change.

A proposed split inside `firmware/node-app/src/` is shown below.

```text
drivers/
    sht4x.rs
    veml7700.rs
    ina260.rs
    husb238.rs
    sen0641.rs
    sen0575.rs
    nau7802.rs
    kit0176.rs
peripherals/
    registry.rs
    configuration.rs
    sampling.rs
    diagnostics.rs
provision/
    parser.rs
    commands.rs
    presentation.rs
```

Keep each driver's initialization, decoding, specific errors, settings and tests local. Shared code schedules reads, manages transport access, collects errors and constructs batches. Existing `scale.rs` and `rain.rs` need no immediate move just to match this tree.

Commit `4373ab2` already demonstrates this approach in [`sensors.rs`](../../firmware/node-app/src/sensors.rs). The `ADAPTERS` table selects a soil adapter, validates configuration, identifies the transport and constructs the sensor. Reuse that technique where it fits. Keep allocation bounded, `no_std` support intact and unknown configurations fail-closed. No arbitrary runtime driver loading is needed.

## 10. MQTT measurements and control eligibility

### The extensible measurement path

[ADR-017](../adr/017-extensible-measurement-model.md) provides a generic `MeasurementSample`, typed `MeasurementKind`, canonical units, scalar and Boolean values, and an advisory path for unknown kinds. [Storage ingest](../../crates/storage/src/repo/ingest.rs), [rollup](../../crates/storage/src/repo/rollup.rs) and [Hub series](../../crates/hub/src/api/series.rs) already support point-and-kind data. A normal new measurement can use the existing MQTT topic, SQL tables and Cloud envelope.

[`telemetry.rs`](../../crates/mqtt-contract/src/payload/telemetry.rs) currently requires coordinated changes to the enum, `as_str`, `spec`, deserialization, control classification, power classification where relevant, and tests. A new unit adds another change. Use one reviewed declaration with explicit wire name, unit, value class, range and control role. Derive parsing, names and contract tests where safe. Display precision, group and translation keys can be projected into a UI descriptor without making UI preferences authoritative for control.

### Confirmed UI catalog drift

The audit compared contracted wire names with [UI known kinds](../../ui/rhizo-ui/src/measurements.rs#L7-L23).

| Source | Count |
| --- | ---: |
| MQTT known `MeasurementKind` wire names | 27 |
| UI `measurements.rs::KNOWN_KINDS` | 13 |
| UI `model.rs::QUANTITIES` | 22 |

The chart list can intentionally cover a subset. The generic measurement panel explicitly uses its list to identify unknown kinds. It lacks `ppfd`, `load_voltage`, `load_current`, `load_power`, `tank_high`, `light_output`, `rainfall_total`, `rain_tips`, `rain_gauge_uptime`, `pd_voltage`, `pd_current`, `scale_raw`, `scale_spread` and `scale_event`. [Dashboard rendering](../../ui/rhizo-ui/src/dashboard.rs#L1560) reads this flag. A supported kind can therefore receive an unknown label. Preserve bounded fallback rendering for genuinely unknown or future codes.

### P0 finding on scale telemetry

[Lines 152-154](../../crates/mqtt-contract/src/payload/telemetry.rs#L152-L154) classify `ScaleRaw`, `ScaleSpread` and `ScaleEvent` as scalars. [`control_eligible()`](../../crates/mqtt-contract/src/payload/telemetry.rs#L169-L198) excludes power, light and rain, then accepts other recognized scalar kinds. All three scale kinds pass this filter.

[Domain binding validation](../../crates/domain/src/binding.rs#L207-L216) and [offline policy validation](../../crates/mqtt-contract/src/payload/policy.rs#L143-L148) use that predicate. Hub `api/bindings.rs` calls `validate_sensor_binding`. Domain `offline_policy.rs` copies the control binding kind into the policy. A complete actuation path has further checks. This audit established the predicate result by inspection and did not demonstrate a pump start.

The [ADR-020 amendments](../adr/020-verified-watering-and-delivery-evidence.md), [M16 report](M16-scales.md) and [scale driver](../../firmware/node-app/src/scale.rs) assign the new counts and button events a diagnostic role. Keep `pot_weight` distinct. Require explicit eligibility for every measurement and deny unclassified inputs by default. A possible internal classification is `AdvisoryOnly`, `ControlMeasurement` and `SafetyInput`. Review existing multi-role semantics before choosing a single enum or separate flags. Preserve independent vetoes and separate the ability to report a measurement from authority to drive a policy.

## 11. Node configuration

### Where a field travels

```text
UI form -> REST DTO -> desired settings or hardware plan
        -> PeripheralConfig -> NodeConfig -> retained MQTT
        -> Node validation -> remote configuration -> provisioning
        -> persisted state -> driver initialization -> reported capabilities
        -> Hub reconciliation -> UI
```

Each process needs its own validation at the trust boundary. The recurring cost comes from manually restating field semantics at several steps.

[`payload/status.rs`](../../crates/mqtt-contract/src/payload/status.rs#L681) contains 22 fields in `PeripheralConfig` at the baseline.

```text
sht45, veml7700, par, oled, soil, soil_cal, tank, leak, tank_high,
pump_switch, lights, ina260, husb238, rain, scale, scale_low_power,
scale_channel_b, scale_gain, scale_rate, scale_ldo_mv, kit0176, pump_rate
```

Adding a parameter requires reviewing serialization, `is_valid()`, `merged()`, `needs_hardware_feature()`, Hub plan conversion, Node application, simulator behavior, persistence, reporting and backward compatibility. `merged()` explicitly lists all fields. The original monitoring fields use `config.peripherals`. More extensive setup uses `config.hardware`. A missing peripheral patch leaves an existing setting alone. An absent power block has different semantics. Keep these distinctions explicit.

### Versioning, partial updates and recovery

[Hub configuration](../../crates/hub/src/control/config.rs) repeats the preparation, validation and publication process in `set_power`, `set_interval` and `set_peripherals`. The draft energy implementation adds `set_profile`.

- `next_version()` reads the maximum desired or applied version in a separate SELECT.
- `publish()` sends the retained configuration before updating desired version and telemetry interval in SQLite.
- `stored()` reads interval, power mode and wake interval. `pump_off_config()` reconstructs a conservative subset, including an explicitly disabled pump, and omits peripherals, warmup and awake budget.
- `republish_all()` uses that reconstruction when retained state needs restoration.
- [Node App `config.rs`](../../firmware/node-app/src/config.rs) ignores non-newer versions, validates the configuration and enforces local version and update limits.

The code order is confirmed. Test simultaneous changes, broker loss, crash windows and a sleeping Node that misses intermediate patches before concluding which user-visible failures are reachable. Water commands have a distinct persist-before-publish lifecycle in `control/command.rs`. Preserve that boundary.

### Proposed configuration service

```text
hub/src/configuration/
    desired.rs
    patch.rs
    validation.rs
    version.rs
    publication.rs
    reconciliation.rs
    repository.rs
```

Load the current desired state, apply a typed change, validate the resulting configuration, reserve the version and store the intended publication atomically. Publish after commit and reconcile reported outcomes. Coordinate publishers per Node so delayed older messages cannot replace a newer retained configuration. Define retry, supersession, rejection and crash recovery explicitly. Keep local provisioning, hard limits, reported facts and owner intent distinct.

Never reconstruct pump permission from incomplete state. Preserve the existing conservative pump-off semantics of partial updates and the independent stop path. A full reviewed request is still required where permission is needed. The service must not widen a Node's local limits or defer emergency handling behind unrelated updates.

Within MQTT v1, factor the Rust implementation into `status.rs`, `capabilities.rs`, `hardware.rs` and `configuration/{mod,power,peripherals,scale,validation}.rs` as appropriate. Re-export existing types where required. Keep JSON names, optionality, null handling, default rules, topics and feature negotiation stable. Make any incompatible wire change a separate versioned decision.

## 12. Simulator

The simulator has focused physical models in `crates/node-simulator/src/model/` for battery, EC, light, rain, scale, soil, tank and weight. Their integration is scattered. Commit `56ca0d5` changed `capabilities.rs`, `cli.rs`, `control/mod.rs`, `environment.rs`, `model/scale.rs`, `node.rs` and `telemetry.rs` in this package alone.

[`node.rs`](../../crates/node-simulator/src/node.rs) repeats peripheral handling in `apply_peripherals`, `on_config`, `peripherals_refused`, `clone_for_check` and address mapping. For example, air and light groups appear in the application logic near lines 578-579, resource construction around 1849-1853, preview around 1893-1894 and address mapping around 2698-2699.

A component module can own its simulation behavior and integration hooks.

```text
node-simulator/src/
    components/
        scale/
            model.rs
            configuration.rs
            telemetry.rs
            faults.rs
        rain/
            model.rs
            telemetry.rs
            faults.rs
    runtime/
        lifecycle.rs
        configuration.rs
        publications.rs
        connectivity.rs
```

Share stable model IDs, supported parameters, capability metadata, allocation constraints, wire formats and appropriate pure configuration rules. Preserve independent physical models, deterministic time, fault injection and expected test outcomes. If simulator and firmware share both a computation and the only expected result, the same bug can pass both sides. Retain captured fixtures, independent boundary cases and [fixture drift tests](../../crates/node-simulator/tests/fixture_drift.rs).

## 13. Events, alerts and notifications

### Current boundaries

The observer, persisted queue, episode state, retries, deduplication, escalation and separate delivery workers are a strong starting point. [ADR-034](../adr/034-events.md) describes the observer as separate from actuation. Preserve the rule that acknowledging an episode changes only the episode. Retain tests that a hanging provider cannot delay control.

| Concern | Current source |
| --- | --- |
| Buffered Node events | `crates/mqtt-contract/src/payload/events.rs` |
| User and timeline types | `crates/hub/src/event_types.rs` |
| Observer facts and rule enumeration | `crates/hub/src/notify.rs` |
| Evidence and queued changes | `crates/hub/src/notify/evidence.rs` |
| Scale observations | `crates/hub/src/notify/scales.rs` |
| Journal catalog, settings and tests of channels | `crates/hub/src/notify/api.rs` |
| Delivery messages, providers and workers | `crates/hub/src/notify/delivery.rs` |
| Cloud envelope types | `crates/storage/src/repo/outbox.rs` |
| UI presentation | `ui/rhizo-ui/src/events.rs`, `notices.rs` and locale files |

A user annotation, an offline Node event, an observer fact and an alert episode have different lifetimes and guarantees. Share repeated metadata while retaining the separate lifecycle models.

[`event_types.rs`](../../crates/hub/src/event_types.rs) is a useful precedent. `TYPES` drives field validation, classification, the API, synchronization of the SQL `event_types` table and generic UI forms. The same approach can reduce repeated lists elsewhere.

### Rules and evidence

[`notify.rs`](../../crates/hub/src/notify.rs) declares `enum Rule` and separately `RULES: [Rule; 36]`. Labels also appear in `notify/delivery.rs` in four languages and in the four UI locale files. All 36 baseline rule IDs had entries in the delivery source and all four UI catalogs in the static comparison. This is a maintenance risk with no missing rule label found in that sample.

Proposed organization under `notify/`:

```text
observer.rs
episodes.rs
evidence.rs
rules/
    node.rs
    irrigation.rs
    safety.rs
    scale.rs
    energy.rs
    firmware.rs
delivery/
    queue.rs
    worker.rs
    routing.rs
    presentation.rs
providers/
    telegram.rs
    email.rs
    webhook.rs
    registry.rs
```

Each rule should own its stable ID, category, evidence requirements, opening and recovery conditions, severity, parameters and message key. The engine owns episode persistence, ordering, delays, deduplication, escalation and delivery. Keep SQL triggers for transitions that can start and end between observer passes. State that can safely be polled need not acquire a trigger.

### Providers and routing

[The existing Provider trait](../../crates/hub/src/notify/delivery.rs#L61) supplies channel, enabled state, recipients and sending. Yet settings in `notify.rs`, worker creation in `delivery.rs`, destination matching in `routes.rs`, credential validation and test dispatch in `api.rs`, and UI options in `notices.rs` independently enumerate channels. `routes.rs` repeats recipient logic already represented by the trait.

Use a static provider registry to assemble each channel's typed settings, validation, recipient selection, test operation, worker and UI description. Keep credentials outside SQLite, logs and Cloud synchronization. Preserve provider-specific transport protections, worker supervision, per-channel retry isolation and secret redaction. Home Assistant uses a separate read-only MQTT Discovery integration with a different lifecycle. Preserve that separation.

## 14. UI, API routing, OTA and Bench Wiring

### UI feature organization

The UI has focused views such as `firmware_view.rs`, `setup_view.rs`, `grow_view.rs`, `rain_view.rs`, `catalog_view.rs`, `activity_view.rs` and `notices.rs`. Integrating a page still frequently touches `main.rs`, `hardware.rs`, `manage.rs`, `dashboard.rs`, `model.rs`, `style.css`, four locales and sometimes `Caddyfile`, `browser.rs` or `owner.rs`.

[`hardware.rs`](../../ui/rhizo-ui/src/hardware.rs) defines `Route`, parsing, link generation and menu selection alongside hardware DTOs. [`manage.rs`](../../ui/rhizo-ui/src/manage.rs) dispatches views. [`dashboard.rs`](../../ui/rhizo-ui/src/dashboard.rs) handles navigation and titles. A local page declaration should provide the route, link builder, menu placement, title key and renderer. Keep a single composition point in the shell.

```text
ui/rhizo-ui/src/
    app/
        shell.rs
        navigation.rs
        routes.rs
    features/
        hardware/
        setup/
        scales/
            mod.rs
            route.rs
            api.rs
            model.rs
            calibration.rs
            settings.rs
            view.rs
            style.css
            messages.toml
        firmware/
        notifications/
        energy/
        plants/
        lighting/
        rain/
    shared/
        api/
        forms/
        charts/
        components/
        i18n/
```

Move only the files a feature actually needs. Keep REST DTOs explicit or verify response shapes against shared fixtures. The UI continues to call Hub REST exclusively. It must not infer hardware permissions from display metadata.

### Localization and CSS

Each locale JSON at the baseline contains 2,697 keys. All four were edited together in 40 of 77 recent implementation commits. Two viable strategies are language-first per-feature files, such as `locales/en/scales.json`, or one multilingual source per feature. The second is preferable for the current contributor workflow because a single review can compare all translations in one path.

```toml
[scale.calibrate]
en = "Calibrate"
de = "Kalibrieren"
es = "Calibrar"
ru = "Калибровать"
```

Derive the existing embedded catalogs deterministically. Keep stable keys, parameter counts, duplicate detection, language completeness, fallback behavior, bounded unknown-code handling and [current language tests](../../ui/rhizo-ui/src/i18n.rs). Shared notification messages can supply both server and UI text when the wording and privacy requirements are identical. Avoid a dependency from the Hub on the UI package.

The global `style.css` changed 27 times. Keep common tokens, layout, typography, forms and reusable components in shared styles. Put page-specific styles beside scales, energy and firmware. Bundle deterministically with a defined cascade order and check narrow layouts.

### Axum routes and Caddy

[`api/server.rs`](../../crates/hub/src/api/server.rs) has 139 calls to `.route()`. The observer already merges a separate router with 13 routes. Apply that pattern to other functional areas.

```rust
Router::new()
    .merge(hardware::routes())
    .merge(scales::routes())
    .merge(firmware::routes())
    .merge(notifications::routes())
```

Preserve authorization, request size, audit redaction, idempotency, CORS and public/internal distinctions, including the Node-facing listener. [Caddyfile](../../ui/rhizo-ui/Caddyfile) independently allows dashboard endpoints. Commit `2e31a44` repaired dashboard routes for lighting and cameras. Use an explicit dashboard exposure declaration and parity tests, or generate allowlist fragments from a reviewed declaration. Never expose all Hub routes simply because they exist.

### OTA and platform portability

The first signed update slice was large because it introduced package verification, transport, storage, lifecycle, diagnostics, simulation and presentation. [`rhizo-firmware`](../../crates/firmware/src/update.rs) is a strong example of shared behavior. `Updater`, `FirmwareSlot` and `RecordStore` isolate decisions from platform storage. The library owns the signed manifest and install rules. The Hub registry uses the shared package checks.

| Responsibility | Files |
| --- | --- |
| Contract and state machine | `crates/firmware/src/{lib,update,diag}.rs` |
| Hub registration, requests and status | `crates/hub/src/{firmware,api/firmware,ingest,pipeline/mod}.rs` |
| ESP32 slot integration | `firmware/esp32-node/src/ota.rs` |
| RP2350 slots, download and management | `firmware/rp2350-node/src/{ota,download,manage}.rs`, `firmware/rp2350-boot/src/main.rs` |
| Simulation | `crates/node-simulator/src/ota.rs` |
| Dashboard | `ui/rhizo-ui/src/firmware_view.rs` and existing management views |

Retain the shared updater, trust boundary, rollback rules, diagnostics and independent platform adapters. Split Hub registry persistence from orchestration when another feature needs that boundary. Consolidate common release and board metadata. Local routing should reduce the ancillary UI edits.

Pico 2 W introduced a processor architecture, runtime, radio stack, flash model, deep sleep implementation, bootloader and OTA integration. Its cost cannot serve as the estimate for a second board on a supported chip. Once the platform existed, `e189904` changed five implementation files for rollback. RP2350 still explicitly declines offline policy execution in `firmware/rp2350-node/src/node.rs` near line 943. [ADR-022](../adr/022-rp2350-firmware-family.md) records that limitation and remains proposed at the baseline.

### Bench Wiring and the test boundary

[The hardware manifest](../architecture/hardware-manifest.md) separates product support, reported evidence and wiring. The product catalog, board constraints, external part catalog, `docs/wiring/links/nodes.json`, physical state and individual walkthroughs have different owners. `crates/wiring/` and `crates/hub/src/api/wiring.rs` bridge the systems. Adding software support alone should not change the recorded bench.

[The scale walkthrough generator](../../scripts/wiring/gen-scale-walkthroughs.py) already shares procedural steps between models. It also repeats model names and characteristics. Source common product facts from the hardware catalog where authoritative, preserve procedure-specific steps, and check links, catalog IDs and generated outputs. Keep external connector facts, actual installation, measurements and physical verification independent. Neither a diagram nor a successful software test establishes a verified connection. No private inventory or physical state is needed to implement the software refactoring.

## 15. Power Management in progress

This section preserves the working-tree snapshot observed during the original read-only audit. The concurrently edited files continued to evolve. The figures below are historical observations, excluded from all committed statistics and unsuitable as a final review of that implementation.

| Measure | Observed value |
| --- | ---: |
| Changed tracked paths | 27 |
| New untracked Rust files | 5 |
| Total paths | 32 |
| Implementation files | 27 |
| Localization files | 4 |
| Proxy files | 1 |
| Tracked diff | +1,324 / -9 |
| Lines across the five new files | 3,669 |

The new files were `crates/domain/src/energy.rs`, `crates/hub/src/api/energy.rs`, `crates/hub/src/energy.rs`, `crates/node-simulator/src/model/power_bank.rs` and `ui/rhizo-ui/src/energy_view.rs`. Other edits registered modules and routes, started background work, integrated configuration, added observer rules and messages, stored settings and connected simulator and UI behavior. The four locale files contributed 876 changed lines.

The draft maps profiles to existing `NodeConfig` and `PowerConfig` fields. This keeps the Node sleep mechanism and MQTT v1 stable. The simulator models a virtual power bank independently. The Hub owns estimates and the UI presents them. Retain the separation between estimated and measured values and keep energy outside irrigation authority.

### Preset duplication in the draft

- Domain `energy.rs` declares `Profile`, `PROFILES`, `id()` and `preset()`.
- Hub `api/energy.rs` already serves `/energy/profiles` based on `PROFILES`.
- UI `energy_view.rs` lists five `PRESETS` separately for the calculator while another view reads profiles from the API.
- The draft SQL `node_power.profile` CHECK lists allowed IDs. Four locale files contain corresponding strings.
- `control/config.rs` adds `set_profile` alongside the existing partial update methods.

Use the API list consistently. Separate named settings from algorithms such as adaptive behavior. A data-only preset should not require a new SQL enum constraint or a new firmware mode. Preserve typed behavior, saved IDs, compatibility checks, custom settings and database integrity. If changing the constraint, choose an enforceable replacement and support upgrades. Recheck the latest Power Management ADR and implementation before starting this task.

### Intersection with prior work

| Functional group | Shared paths among the 27 tracked edits | Shared implementation paths |
| --- | ---: | ---: |
| Hardware Setup | 15 | 11 |
| Events, alerts and notifications | 18 | 13 |
| Scales | 17 | 12 |
| OTA | 19 | 14 |

These are intersections with the historical groups in section 3. Shared registration, persistence and UI files explain much of the overlap, including the 19 paths common to energy and OTA.

## 16. Change scenarios and file budgets

Estimates cover a complete feature with appropriate tests and ordinary integration. They vary with new dependencies, protocols, translations, procedures and documentation. These are engineering estimates for comparable scope, separate from the observed counts in sections 2-4. The target column assumes the proposed extension points exist. It excludes the one-time cost of building them.

| Change | Current paths | Target paths | Opportunity |
| --- | ---: | ---: | --- |
| Compatible owner-defined model using a supported driver | 0-5 | 0-1 | Already partly supported |
| New built-in model using a supported driver | 5-15 | 1-3 | High |
| New I2C driver with an existing measurement kind | 14-24 | 5-9 | High |
| Analog load cell on an existing NAU7802 | 7-12 | 1-4 | Very high |
| Board on an existing ESP32 family | 9-16 | 4-7 | High |
| New MCU family | 30-70+ | 20-45+ | Limited |
| New telemetry kind | 7-15 | 3-6 | High |
| Recordable event type | 2-7 | 1-3 | Moderate |
| Observer fact | 3-8 | 2-4 | Moderate |
| Alert rule | 7-12 | 3-5 | High |
| Notification provider | 10-18 | 4-8 | High |
| Node configuration parameter | 10-20 | 4-8 | High |
| Energy preset | 7-9 | 1-3 | High |
| Single driver fix | 1-4 | 1-3 | Limited |
| UI page using an existing API | 8-13 | 3-6 | High |
| Independent API endpoint | 4-9 | 2-5 | Moderate |

The paths below are a change map. A conditional path should be edited only if that behavior changes. For brevity, Hub, Domain, Storage, MQTT and Simulator below refer to the `src/` directory of the corresponding package under `crates/`. Node App refers to `firmware/node-app/src/` and UI to `ui/rhizo-ui/src/`.

### Scenario 1 - An I2C illuminance sensor

Assume a new driver using the existing `I2cBus` and `illuminance` kind, with USB and remote setup and simulator coverage.

| Current path | Why it changes | Desired treatment |
| --- | --- | --- |
| `docs/hardware/catalog.json` | Model, compatibility and setup metadata | One model description |
| `crates/board-resources/src/models.rs` | Address and resource constraints | Derive repeated facts from the same description |
| Node App `env.rs` | Driver, settings, capability and sampling | New driver plus local registration |
| Node App `resources.rs` | Convert provisioning into resource claims | Generic claims from the spec |
| Node App `provision.rs` | Parse, print and apply USB options | Reusable option handling |
| Node App `remote.rs` | Apply the remote change | Shared typed patch mapping |
| MQTT `payload/status.rs` | New optional setting, merge and feature checks | Maintain wire compatibility with one field declaration |
| Hub `api/components.rs` | Remote lists, USB hints and MQTT conversion | Drive from the resolved model and configuration metadata |
| Simulator `cli.rs` | Select the virtual Component | Common model selector |
| Simulator `capabilities.rs` | Declare kinds and hardware | Derive stable facts |
| Simulator `node.rs` | Preview, apply and validate board use | Shared path for supported model groups |
| Simulator `telemetry.rs` | Simulate the measurement | Reuse an existing model or add specific behavior |
| `firmware/node-app/tests/board_resources.rs` | Check driver and board metadata | Data-driven cases with independent expectations |
| Hub `api/setup_tests.rs` | Verify the setup flow | Parameterized cases and negative tests |
| `docs/protocol/mqtt-v1.md` | Document any new wire field | Required when the wire contract changes |

Add fake transport behavior, diagnostics or custom UI only when necessary. A possible target is one model file, one driver module, one static registration, a driver test and a simulator module, plus any genuinely new contract or integration cases. Target 5-9 paths. A compatible commercial variant can reuse the same driver with only metadata and a compatibility test.

### Scenario 2 - An analog load cell on an existing converter

A load cell behind a supported NAU7802 changes the accessory and its calibration identity. The converter, bus protocol and raw telemetry remain the same.

| Current path | Responsibility |
| --- | --- |
| `docs/hardware/catalog.json` | Passive part and compatibility metadata |
| Hub `scale.rs` | `LOAD_CELLS`, rating, supported modules and documented constraints |
| UI `owner.rs` | Hardcoded model selector near line 2008 |
| UI `locales/{en,de,es,ru}.json` | Four display labels when localized labels are required |
| Hub `api/scales_tests.rs` | Model compatibility and calibration regression tests |
| `scripts/wiring/gen-scale-walkthroughs.py` | Procedure data only if a walkthrough is requested |
| `docs/wiring/scale-*.json` | Corresponding procedure only where needed |

Hub `api/scales.rs` already filters `LOAD_CELLS` by module and returns `load_cells`. UI `setup_view.rs` consumes the returned list. UI `owner.rs` separately enumerates `adafruit-4540`, `adafruit-4541` and `sparkfun-tal220b`. Make the same compatible list available before installation, including on an expected Node without a live scale endpoint. Preserve the supported custom/other flow, physical replacement invalidation and refusal when required characteristics are unknown.

Target 1-4 paths for an accessory description, relevant test and optional procedure. Firmware, platform HAL, MQTT, SQL telemetry storage, the alert engine, Cloud and the common calibration algorithm should stay unchanged.

### Scenario 3 - A board on an existing MCU family

| Current path | Responsibility |
| --- | --- |
| `docs/hardware/catalog.json` | Model and support status |
| `crates/board-resources/src/boards/new_board.rs` | Board-specific group and unit declarations |
| `crates/board-resources/src/boards/mod.rs` | Module registration and `ALL` |
| `firmware/esp32-node/src/board/new_board.rs` | Platform initialization |
| `firmware/esp32-node/src/board/mod.rs` | Profile selection and compatible features |
| `firmware/esp32-node/src/board/resources/new_board.rs` | Re-export the shared table where still needed |
| `firmware/esp32-node/Cargo.toml` | Board feature |
| `firmware/node-app/tests/board_resources.rs` | Test matrix and independent expectations |
| `scripts/firmware/firmware-release.py` | Target, chip and release options |
| `.github/workflows/ci.yml` | Supported build combinations |
| Board documentation | Verified constraints, limitations and evidence status |

At the baseline the firmware test function `boards()` maintains an array of eight entries while `boards::ALL` already exists. The product catalog includes nine board entries, one of which is the simulator. Keep planned, simulated, buildable, releasable and physically verified states distinct. Derive only suitable lists. Retain the platform-specific initialization and explicit Cargo features where Cargo needs them before compilation. Target 4-7 paths. A new MCU also needs its toolchain, runtime, radio, storage, sleep, boot and update adapters.

### Scenario 4 - A telemetry kind

Add the wire contract and explicit role in MQTT `payload/telemetry.rs`. Add its producer and declaration in the relevant Node driver or `env.rs`. For simulation update `capabilities.rs` and `telemetry.rs` or the feature model. Update the product catalog, protocol reference and fixtures. UI `measurements.rs` and `model.rs` currently repeat recognition or presentation. Use descriptors for shared facts. Deliberate chart semantics such as light-run overlays can still require Hub `api/annotations.rs` and UI `timeline.rs`.

Ordinary numeric history already works through Storage `repo/ingest.rs`, `repo/rollup.rs` and Hub `api/series.rs`. Add dedicated policy, Cloud, migration or management code only for new semantics. Target 3-6 paths.

### Scenario 5 - An event

- **Recordable annotation.** Hub `event_types.rs` owns type, category and fields. UI `events.rs` uses generic forms. UI `i18n.rs`, translations and a catalog test may need additions. A new icon or custom editor warrants separate UI work. Target 1-3 paths.
- **Observer fact.** Emit a bounded, typed fact in the owning feature using `Fact::Component` when applicable. Extend Hub `notify.rs` only for a new fact shape, `notify/api.rs` for additional journal parameters and the relevant message catalog for labels. Reuse `observer.event`. Target 2-4 paths.
- **Buffered Node event.** Change MQTT `payload/events.rs`, the Node producer and buffer, simulator equivalent, Hub ingestion and fixtures as needed. Verify unknown-event behavior, replay, deduplication and acknowledgements. This is a more expensive distributed protocol change.

### Scenario 6 - An alert rule

For a new scale rule, update Hub `notify.rs` for the enum and rule list, `notify/scales.rs` for evidence, `notify/delivery.rs` for messages, four UI locales and `api/scales_tests.rs` or another appropriate test. Short-lived transitions can also need `notify/evidence.rs` and a migration for a trigger. The journal and UI may require new parameter metadata.

Target 3-5 paths for a local rule, tests, shared messages and any new evidence source. A parameterized addition should leave delivery retries, escalation and routing untouched. Test opening, repeated evidence, acknowledgement, recovery, restart and stale evidence.

### Scenario 7 - A notification provider

Add Hub `notify/new_provider.rs` for transport. Current integration requires `notify.rs` for settings, `notify/delivery.rs` for construction and workers, `notify/routes.rs` for matching, `notify/api.rs` for credentials and test dispatch, UI `notices.rs` for setup, and locale strings. Dependencies and deployment settings vary by provider.

Target 4-8 paths, typically the provider, registry entry, tests, optional UI editor and messages. Ensure adding a channel never changes rule evaluation. Cover invalid settings, secret redaction, timeout, retry, recipient removal and isolation from control.

### Scenario 8 - A Node configuration parameter

For a power field, review MQTT `payload/status.rs` for wire validation, Hub `api/node_config.rs` for the DTO, `control/config.rs` for conversion and restoration, Node App `config.rs` for defaults, and `power.rs` for behavior. USB support can involve `provision.rs`. A persisted representation change can involve `persist.rs`. Simulator `node.rs` and `power.rs` model application and behavior. UI `manage.rs`, contract fixtures and documentation cover the user-visible path.

Target 4-8 paths using a typed block and one application path. Test omission, explicit disable, supported ranges, old payloads, conflicting updates and reboot. A field that changes a real timing algorithm still requires a consumer-specific implementation.

### Scenario 9 - An energy preset

At the draft snapshot, review Domain `energy.rs`, UI `energy_view.rs`, `migrations/hub/0001_initial.sql`, four locale files and relevant tests. Hub `api/energy.rs` already projects the profile list. Once named presets are data, target 1-3 paths for settings, text and optional tests. A new adaptive strategy or sleep mechanism requires an algorithm review and its own tests.

### Scenario 10 - A driver-only fix

For a decoding or transport response bug, change the relevant driver and a focused regression test. The baseline uses `firmware/node-app/src/sensors.rs` for SEN0601, `env.rs` for several I2C drivers and dedicated `rain.rs` and `scale.rs` modules. The eventual shape could be `drivers/sensor.rs` and `tests/sensor.rs`. Preserve the external measurement contract, fault semantics and unit conversion. Target 1-3 paths.

### Scenario 11 - A UI page

For a page using an existing API, current integration commonly touches UI `main.rs`, `hardware.rs`, `manage.rs`, `dashboard.rs`, a view, global CSS, four locale files and a UI test. A new DTO can additionally touch `model.rs`. A new backend endpoint requires its handler, router registration, access and audit policy, proxy exposure if applicable, and tests.

Target 3-6 paths for a feature module, view, scoped style, messages and test. Target 2-5 for a simple independent endpoint using an existing service. Test deep links, route round trips, back navigation, errors, offline presentation and translation fallback.

## 17. Architecture decisions versus implementation

| Decision | Assessment at the audit baseline |
| --- | --- |
| [ADR-001](../adr/001-rust-workspace-and-crate-boundaries.md) | Dependency direction largely holds. The original workspace inventory predates the seven current workspaces. |
| [ADR-002](../adr/002-mqtt-topic-versioning-and-qos.md) | Shared topic and wire contracts remain useful. Check additive changes and old clients. |
| [ADR-003](../adr/003-hub-first-ownership-model.md) | Hub owns high-level decisions. The Node retains final hardware authority. |
| [ADR-004](../adr/004-sqlite-hub-persistence-model.md) | The single pipeline writer description diverges from API and background writers. Resolve transaction ownership explicitly. |
| [ADR-005](../adr/005-cloud-event-model-and-idempotency.md) | Append-only, idempotent Cloud history largely holds. Top-level event kinds still require coordination. |
| [ADR-006](../adr/006-irrigation-state-machine-ownership.md) | Dedicated irrigation logic and independent Node limits remain important boundaries. |
| [ADR-008](../adr/008-shared-code-simulator-and-firmware.md) | Sharing has expanded beyond the initial two crates. Preserve independent parity evidence. |
| [ADR-009](../adr/009-ui-architecture-and-rust-web-stack.md) | REST-only access is retained. Browser and Compose deployment have evolved beyond the original host-only design. |
| [ADR-015](../adr/015-node-offline-autonomy.md) | One shared evaluator. RP2350 currently does not execute offline policies. |
| [ADR-017](../adr/017-extensible-measurement-model.md) | Good generic storage and fallback support. UI recognition and control eligibility require repair. |
| [ADR-018](../adr/018-battery-and-deep-sleep-node-mode.md) | The power profile draft reuses the established mechanism. Keep sleep and energy distinct from permission to water. |
| [ADR-020](../adr/020-verified-watering-and-delivery-evidence.md) | Prototype amendments describe diagnostic scale behavior. The shared eligibility filter needs explicit coverage. |
| [ADR-022](../adr/022-rp2350-firmware-family.md) | Implementation exists while the decision still has proposed status. |
| [ADR-025](../adr/025-hardware-manifest.md) | One product catalog exists. Some executable facts remain duplicated. A manifest grants no authority. |
| [ADR-026](../adr/026-node-firmware-updates.md) | The amended design matches the shared updater and platform-specific adapters well. |
| [ADR-031](../adr/031-modular-universal-node-and-esp32-s3.md) | Resource sharing improved further under ADR-033. Driver registration remains scattered. Distinguish accepted and proposed sections. |
| [ADR-033](../adr/033-hardware-setup-through-the-hub.md) | Shared resource checks are a strong foundation. Manual plan transformations remain. Physical verification is a separate matter. |
| [ADR-034](../adr/034-events.md) | Observer and delivery separation fits the proposed decision. Keep its proposed status clear. |

The baseline [MQTT v1 reference](../protocol/mqtt-v1.md) lacks direct descriptions of several implemented M16 identifiers, including `scale_raw`, `scale_spread`, `scale_event`, `scale_gain` and `scale_channel_b`. They appear in code and specialized M16 material. Check the normative reference against actual payloads when making the next contract change. Historical reports and accepted decisions should retain their provenance. Record new decisions or explicit amendments through the project's normal process.

## 18. Target ownership and registration

Keep a modular Rust monolith for the Hub with independently organized product areas and shared contracts. Start with Rust modules. Introduce a new crate only for a genuine cross-workspace dependency, a `no_std` requirement, an independently built deliverable or an enforceable dependency boundary.

| Registration | Proposed owner and mechanism | Priority |
| --- | --- | --- |
| Hardware models | Local declarative product descriptions keyed by stable model ID | P1 |
| Driver selection | Static reviewed adapter table owned by Node App | P1 |
| Board resources | Common allocator and compiled board profiles | P1 |
| Sensor capabilities | Driver and model facts projected into declarations | P1 |
| I2C addresses | One typed source with independent driver checks | P1 |
| Remote support | Model requirement plus actual Node feature negotiation | P1 |
| Provisioning | Reusable console options and driver-specific handlers | P1 |
| Measurement kinds | Explicit control semantics and one wire declaration | P0/P1 |
| MQTT configuration | Typed functional blocks with compatible serialization | P1 |
| Simulator hardware | Shared metadata and independent physical behavior | P1 |
| REST routes | Feature-owned Axum routers under common middleware | P1 |
| Dashboard allowlist | Explicit exposure metadata and proxy parity tests | P1 |
| UI navigation | Page-owned declarations and one composition point | P1 |
| UI types | Verified REST response fixtures or narrow shared DTOs | P2 |
| Localization | Per-feature sources with complete language coverage | P1 |
| Event catalog | Extend the existing declarative pattern | P2 |
| Alert rules | Feature-owned rules with common episode handling | P1 |
| Providers | Static composition using the existing trait | P2 |
| Calibration | Domain math and physical-unit-bound persistence | P1 |
| Schema | Independent forward migrations after a baseline decision | P1 |
| Bench Wiring | Shared descriptive facts with separate current state | P2 |
| Reference documents | Derived tables and human-reviewed normative behavior | P2 |
| CI board matrix | Derive supported combinations from profile metadata | P2 |

### Proposed package layout

```text
hardware/{boards,models,accessories}/
crates/
    mqtt-contract/
    policy/
    domain/src/{irrigation,lighting,scale,energy,rain}/
    board-resources/
    firmware/
    storage/src/repo/{hardware,calibration,scales,energy,notifications,firmware}/
    hub/src/{hardware,configuration,scales,energy,firmware,notify,control,api}/
    node-simulator/src/{runtime,components}/
firmware/
    node-app/src/{drivers,peripherals,configuration,safety}/
    esp32-node/
    rp2350-node/
    rp2350-boot/
ui/rhizo-ui/src/{app,shared,features}/
```

This is a destination for incremental changes. Keep working modules in place until the move serves a specific extension or ownership boundary. Do not start with a repository-wide rename.

### Boundaries that must remain independent

- Keep Node hard limits, pump execution guards, final admission, cooldown, deduplication, cumulative accounting and conservative restart in reviewed code. Missing or contradictory required safety inputs fail closed.
- Never infer permission, physical presence, correct wiring or verified support from a catalog, plan, manifest or simulator result.
- Distinguish desired, published, applied and observed state. Keep physical unit identity separate from commercial identity.
- Preserve signed OTA trust, package checks and rollback protections. A profile registration cannot authorize firmware installation.
- Preserve independent expected values in contract and safety tests. Avoid deriving both the behavior and every expected result from the same table.
- Keep the UI on Hub REST, Cloud outside local control, and providers outside the actuator path.

### Extension mechanisms

The [Node extensibility assessment](../NODE_EXTENSIBILITY.md) already recommends reviewed Rust adapters and independent MQTT Nodes. Use modules for ownership, traits for substitutable behavior, static registries for composition, declarative catalogs for metadata and compile-time derivation for repeated projections. Use Cargo features primarily for platforms and substantial optional capabilities. Keep MQTT v1 as the extension boundary for independently built Nodes.

Defer native DLL/SO and WebAssembly plugin runtimes. Avoid runtime-loaded firmware drivers and per-feature microservices. Neither a new programming language nor a frontend rewrite is needed. A future plugin proposal must preserve pump control isolation.

## 19. Implementation backlog

P0 denotes a potential safety boundary discrepancy to investigate first. P1 covers correctness, compatibility and recurring change costs. P2 covers follow-on simplification. These proposed work IDs do not assign roadmap milestones. Use one reviewable slice at a time. If current code already addresses a finding, verify it and record the evidence instead of repeating the change.

### Phase 0 - Protect behavior before moving code

#### MOD-01 - Explicit measurement eligibility (P0)

**Depends on** no other refactoring. **Owns** MQTT `payload/telemetry.rs`, `payload/policy.rs`, Domain `binding.rs`, and focused validation tests.

- [ ] Characterize current eligibility for every known measurement, an unknown kind and existing Boolean veto inputs. Check the existing policy and binding semantics before changing any other kind.
- [ ] Add regression cases for raw scale counts, spread and button events. Explicitly refuse their use as primary control measurements at both validation boundaries. Preserve their diagnostic ingestion and charting.
- [ ] Check persisted bindings and already active policies. Specify conservative handling, rejection reporting and recovery for previously admitted invalid configurations. Retain the distinct `pot_weight` behavior.
- [ ] Require an explicit decision for a future kind. Retain the existing wire format. Verify existing valid control bindings, power, light, rain, leak and tank behavior.

**Acceptance evidence** includes tests of the classifier, Hub binding request, offline policy admission and existing supported Node paths. A rejected input cannot acquire control authority through another entry point. Do not exercise a live pump to prove a validation rule.

#### MOD-02 - Canonical model identity for scale validation (P0)

**Depends on** no other refactoring. **Owns** Hub `api/components.rs`, `api/custom.rs`, `api/setup_tests.rs` and `api/scales_tests.rs`.

- [ ] Exercise an owner-defined compatible model through the real plan API. Compare it with the built-in model across resource allocation, channel pairing, excitation validation, diff and configuration conversion.
- [ ] Pass a resolved driver key into specialized checks. Preserve the owner-facing ID for display, history and replacement.
- [ ] Test built-in, linked, mixed and unresolved identities, both channels, missing required data and invalid plans. Check that refusal happens before publication.

**Acceptance evidence** is identical validation and resource outcomes for equivalent supported identities. Unknown or unsupported links cannot bypass a required check. If another gate currently prevents a case, retain that gate and test the pure validator separately.

#### MOD-03 - Atomic scale calibration and tare invalidation (P1)

**Depends on** coordination with MOD-02 for the shared scale test file. **Owns** Hub `api/scales.rs`, `scale.rs`, and a focused Storage repository operation.

- [ ] Accept the factor and clear the obsolete tare in one transaction. Recheck the unit and draft revision inside the operation and report stale edits.
- [ ] Decide and test the persistence guarantee for the calibration fact. Keep notification transport outside the transaction.
- [ ] Simulate a failure between writes in a disposable SQLite database, concurrent replacement, repeated acceptance and a normal recalibration.

**Acceptance evidence** shows all-or-nothing factor and tare changes, no stale calibration after replacement, no success response on a failed required write and no duplicate durable fact on a retry.

#### MOD-04 - Characterize configuration loss and concurrency (P1)

**Depends on** a stable integration point with the current Power Management work. **Owns** isolated tests around Hub `control/config.rs`, `api/node_config.rs`, Node App `config.rs` and simulator config handling.

- [ ] Cover two simultaneous updates to one Node, changes to different Nodes, a sleeping Node receiving only the final retained message, publish failure, database failure and process restart.
- [ ] Exercise loss of broker retained state, rejected configuration, old Node features and an applied version ahead of the Hub database.
- [ ] Record expected handling of omitted power, omitted peripherals, warmup, awake budget, telemetry interval, previous local provisioning and pump-off behavior.

**Acceptance evidence** is a reproducible test matrix distinguishing confirmed defects from safe current behavior. Use it as the compatibility baseline for MOD-11. Keep urgent fixes independent of the service extraction.

### Phase 1 - Remove duplicated lists and shared editing points

#### MOD-05 - Measurement metadata and generic UI (P1)

**Depends on** MOD-01. **Owns** MQTT `payload/telemetry.rs`, Hub `api/series.rs` or a narrow metadata endpoint, UI `measurements.rs` and `model.rs`.

- [ ] Establish one reviewed kind descriptor. Expose recognition, canonical unit and display metadata through a stable projection. Choose a response field or build artifact that keeps the UI independent of hardware.
- [ ] Replace the 13-entry recognition list and distinguish known kinds from chartable quantities. Preserve chart-specific grouping and formatting.
- [ ] Check all 27 baseline wire names, a future unknown kind, old Hub fallback, unknown units and existing fixtures. Reconcile M16 fields with the protocol reference.

**Acceptance evidence** shows no false unknown label for a known kind, bounded unknown rendering, unchanged v1 payloads and no new SQL table for a plain measurement.

#### MOD-06 - Data-driven accessories and energy presets (P1)

**Depends on** MOD-02 for scale work and the completed power implementation for energy work. These are separate reviews. **Owns** Hub `scale.rs`, `api/scales.rs`, UI `owner.rs`, `setup_view.rs`, and subsequently Domain and UI energy modules.

- [ ] Serve the same compatible load cells to setup and calibration, including the pre-installation flow. Eliminate the UI array and avoid duplicate labels for unchanged commercial names.
- [ ] Make the energy calculator use the supported profiles supplied by the Hub. Keep custom settings and adaptive strategy distinct.
- [ ] Add a test-only accessory and preset. Demonstrate which source files change. If a data-only preset still requires a schema edit, resolve the constraint under MOD-14 before claiming the target.

**Acceptance evidence** is consistent selector content, unsupported-model refusal, unchanged physical-unit semantics and a documented extension example with no firmware edits.

#### MOD-07 - Board and model registry parity (P1)

**Depends on** MOD-02 for normalized identity semantics. **Owns** Board Resources `models.rs`, `boards/mod.rs`, Node App `tests/board_resources.rs`, Hub `api/setup_tests.rs` and catalog validation.

- [ ] Derive common test enumeration from board profiles while retaining independent expected resource and camera facts.
- [ ] Replace `REMOTE` and `REMOTE_HARDWARE` lists with a reviewed capability classification that distinguishes monitoring, hardware, local-only and explicit removal cases. A Boolean `remote` alone is insufficient.
- [ ] Compare the catalog, model descriptions, driver addresses, limits, remote support and board status in both directions. Keep physical evidence separate.

**Acceptance evidence** covers all existing boards and intentional exceptions. Missing required entries, duplicate keys and incompatible settings fail checks. Legacy monitoring-only Nodes cannot receive extended hardware fields.

#### MOD-08 - Local routes and proxy coverage (P1)

**Depends on** coordinating edits to `api/server.rs` and `Caddyfile` with active features. **Owns** those files, feature API modules and route tests.

- [ ] Extract one route family using the existing notification router as precedent. Keep middleware layer ordering and body-size overrides visible.
- [ ] Define how the dashboard exposure list is checked against methods and paths. Keep the default denial for internal and unlisted endpoints.
- [ ] Test route accessibility, forbidden methods, invalid IDs, request size, authorization, idempotency, audit redaction, preflight and Node-only routes.

**Acceptance evidence** is a before/after route matrix with no accidental exposure or lost route. Subsequent handlers in the extracted family can be added within their feature module.

#### MOD-09 - Feature messages and scoped CSS (P1)

**Depends on** coordination with ongoing translation edits. **Owns** UI `i18n.rs`, locale inputs, style aggregation and one pilot feature.

- [ ] Pilot one feature, compare resulting key sets and rendered text with all four baseline catalogs, and preserve fallbacks and placeholder validation.
- [ ] Scope its CSS and define deterministic bundle ordering. Keep common primitives shared.
- [ ] Demonstrate two independent feature edits with disjoint translation and page-style paths. Check the actual generated catalogs and UI layout during implementation.

**Acceptance evidence** includes completeness, duplicate and template checks, language switching, existing browser tests and narrow-screen rendering. Avoid a one-time migration of all 2,697 keys before the pilot works.

### Phase 2 - Hardware descriptions and drivers

#### MOD-10 - Pilot one reusable peripheral family (P1)

**Depends on** MOD-05 and MOD-07. **Owns** hardware metadata, Node App `env.rs`, `sensors.rs`, `resources.rs`, `provision.rs`, `remote.rs` and one extracted driver.

- [ ] Select an existing fixed-address monitoring sensor as a pilot. Capture its current bytes, readings, error behavior, capabilities, provisioning output and resource refusals.
- [ ] Extract the driver and its tests. Reuse `I2cBus` and the existing logging and fault conventions. Introduce a single typed model description and static adapter registration.
- [ ] Make repeated metadata projections deterministic. Verify build input tracking, catalog availability to non-Cargo consumers and unchanged embedded target compatibility.
- [ ] Add a compatible model in a test fixture and confirm that it needs no new protocol kind, HAL branch, Cloud endpoint or central UI list. Expand one family at a time.

**Acceptance evidence** includes host fake-bus tests, independent expected results, shared allocator checks, preserved compatibility with stored provisioning and the affected firmware target checks. Retain platform-specific hardware verification requirements when behavior actually changes.

### Phase 3 - Configuration service

#### MOD-11 - Unify configuration composition and recovery (P1)

**Depends on** MOD-04 and coordination with MOD-10 over peripheral fields. Any new persistent schema follows the decision in MOD-14. **Owns** Hub configuration service, Storage configuration repository, MQTT configuration blocks and compatibility tests.

- [ ] First consolidate preparation and validation without changing behavior. Preserve all old wire fixtures and distinguish absence, explicit disable and reset.
- [ ] Define a per-Node version reservation and durable desired-state transaction. Specify publication ordering, retry of the same version, superseded work, rejected versions and crash recovery.
- [ ] Migrate one partial setter at a time, then recovery. Verify complete intended state on reconnect and do not restore obsolete pump permissions.
- [ ] Run the MOD-04 matrix against older supported Nodes, the simulator and Node App. Verify that stop and independent protective behavior remain available.

**Acceptance evidence** shows no lost independent update, duplicate version reservation or stale retained overwrite in tested interleavings. A transport outage leaves visible recoverable state. Actual applied state remains distinguishable from desired state.

### Phase 4 - Simulator ownership

#### MOD-12 - Separate simulation behavior from registration (P1)

**Depends on** MOD-07 and the pilot in MOD-10. Coordinate config behavior with MOD-11. **Owns** simulator `node.rs`, `capabilities.rs`, `cli.rs`, `telemetry.rs`, `control/mod.rs` and one component module.

- [ ] Extract a single family. Preview and actual application must use the same validated plan. Reuse stable IDs and capability metadata while keeping independent simulated physics.
- [ ] Move fault hooks and readings to the component module. Keep lifecycle, transport, timing and persistence in the runtime.
- [ ] Exercise restarts, disabled components, bus conflicts, deterministic seeds, capture fixtures and comparable refusal cases against firmware.

**Acceptance evidence** includes unchanged fixture semantics, expected fault behavior and a second model added without scattered branches in the main Node loop.

### Phase 5 - Hub, repository and migration boundaries

#### MOD-13 - Extract typed hardware services and domain math (P1)

**Depends on** MOD-02 and MOD-03. Align publication calls with MOD-11. **Owns** Hub `api/components.rs`, `api/setup.rs`, `scale.rs`, Domain scale math and affected repositories.

- [ ] Extract resolved plan, validation, diff and reconciliation behind typed inputs. Preserve unknown, expected, observed, sent and applied distinctions.
- [ ] Move deterministic calibration and dose calculations with boundary tests. Keep HTTP JSON encoding and SQL row access outside Domain.
- [ ] Move multi-write state changes into explicit repository operations. Preserve revision checks, replacement identity, refusal details and transactional outbox rules.

**Acceptance evidence** includes pure calculation tests, unchanged API fixtures, rollback and conflict cases, and no new service dependency from Domain.

#### MOD-14 - Decide schema evolution and database write ownership (P1)

**Depends on** an inventory of supported deployment states. The decision can start immediately. **Owns** the proposed ADR or amendment, migration tests and eventual upgrade path.

- [ ] Document supported databases, baseline checksums, versioning policy, prototype exception, backups and recovery. Decide transaction ownership for each write path.
- [ ] Validate an upgrade strategy on disposable copies representing supported versions, including failure midway. Never test an upgrade on the owner's working database.
- [ ] Replace the one-version assertion when the strategy changes. Keep equivalent fresh/upgrade schema checks, foreign keys, row counts, constraints and backup tests.
- [ ] Adopt unique migration versions for independent work and define ordering checks. Retire the prototype alignment path only after a supported transition exists.

**Acceptance evidence** is a written decision and successful rehearsal for every supported starting state. Unknown starting states must fail clearly without modifying data. No checksum rewrite is an implicit side effect of a regular upgrade.

### Phase 6 - UI, notifications and secondary improvements

#### MOD-15 - Feature-owned UI pages (P1)

**Depends on** MOD-08 and MOD-09 for shared integration conventions. **Owns** UI `main.rs`, `hardware.rs`, `manage.rs`, `owner.rs` and `dashboard.rs` during the pilot.

- [ ] Move one self-contained view, its state, client DTOs, styles and messages into a feature directory. Keep shared API, charts and shell components reusable.
- [ ] Make the local page declaration drive route parsing, link generation, menu placement, title and rendering. Preserve existing URLs and unknown-route handling.
- [ ] Test deep links, navigation, loading, empty, offline, failure and success states in the supported frontend.

**Acceptance evidence** is a second page using the established extension point without editing multiple independent route matches. Review REST parity from captured fixtures.

#### MOD-16 - Local alert rules and shared messages (P1)

**Depends on** MOD-09 for message conventions. **Owns** `notify.rs`, `notify/evidence.rs`, `notify/scales.rs`, `notify/delivery.rs` and the journal catalog.

- [ ] Start with the existing scale rules. Derive rule enumeration, IDs and public catalog metadata from a declaration. Preserve durable identifiers and existing episode keys.
- [ ] Reuse shared labels where appropriate. Keep separate sanitization and external message content constraints.
- [ ] Test all existing rule IDs and four languages, transient transitions, deduplication, delayed and stale evidence, recovery, acknowledgment, escalation and restart.

**Acceptance evidence** shows one new rule can be added without editing provider implementations. A channel or observer error cannot affect control.

#### MOD-17 - Provider registry (P2)

**Depends on** a stable rule and queue interface from MOD-16. **Owns** `notify/delivery.rs`, `notify/routes.rs`, `notify/api.rs`, provider modules and UI `notices.rs`.

- [ ] Register each provider once and derive routing validation, destinations, worker startup, test dispatch and supported UI options. Preserve per-channel credentials and supervision.
- [ ] Migrate one provider at a time. Verify pending jobs on settings changes, secret rotation, redaction, retries, timeouts, disabled channels and hung-provider isolation.
- [ ] Keep read-only Home Assistant discovery independent. Do not introduce any remote command surface.

**Acceptance evidence** includes a fake provider exercising the full dispatch path and existing provider tests. No real external message is needed for routine contract tests.

#### MOD-18 - Board tooling, scenarios, documentation and metrics (P2)

**Depends on** stable descriptors from MOD-07 and MOD-10 for board tooling. Metrics can begin independently. **Owns** release tooling, CI selection, scenario catalog and reference checks in separate reviews.

- [ ] Compare approved release targets, build targets and CI coverage against the board declarations. Require explicit verification status and trust policy.
- [ ] Split the large scenario catalog by behavior while retaining stable scenario identifiers, deterministic sharding and coverage.
- [ ] Check protocol reference completeness, generated walkthrough consistency and catalog links. Keep procedural and physical evidence under its existing ownership.
- [ ] Produce a read-only change-impact summary for review. Keep it advisory while collecting a comparable follow-up sample.

**Acceptance evidence** includes reproducible target lists, unchanged scenario coverage, explicit documentation drift diagnostics and a report that separates implementation work from mechanical edits.

## 20. Delivery, verification and measurement

### Parallel work and review sequence

Start MOD-01 and MOD-02 independently. Coordinate the shared scale test file before MOD-03. MOD-04 can be designed while Power Management is in progress, then run against the integrated revision. MOD-14 starts with a decision and compatibility inventory. Do not make a whole-project migration a prerequisite for the isolated P0 fixes.

| Work area | Primary paths | Coordination point |
| --- | --- | --- |
| Contract and safety | `mqtt-contract`, Domain bindings and policies | Agree wire names and control roles before UI projections |
| Hardware and drivers | `board-resources`, Node App, Hub hardware plan | One owner for resolved IDs and model metadata during the pilot |
| Configuration and power | Hub `control/config.rs`, Node App config, energy | Integrate active power work before changing setters |
| UI shell and API exposure | UI route files, `api/server.rs`, Caddy | Land the composition mechanism before parallel page moves |
| Notifications | `notify/` and provider UI | Separate rule extraction from worker migration |
| Persistence | Storage and migrations | Agree the baseline policy before introducing new migration versions |

Keep a mechanical move, a behavior fix and an external contract change reviewable separately. First capture behavior, then introduce the extension point, move one consumer and remove redundant registrations only after parity is demonstrated. Avoid broad formatting, global renaming and unrelated regeneration.

For rollback, preserve old wire and persisted representations during each compatible extraction. Keep a single authoritative writer. If the projection changes observable behavior, stop migration of further consumers and restore the previous reader or adapter through a reviewed change. For persistent data, use the approved forward repair or tested recovery procedure. Never restore an obsolete operational permission or discard newer user data simply to reverse a source refactor.

### Verification expectations for future implementation

Follow the [testing strategy](../testing/strategy.md) and [local development guide](../testing/local-development.md). These are future verification steps. This report does not claim that they passed.

| Area | Minimum useful evidence |
| --- | --- |
| Contract and Domain | Boundary and negative tests, existing fixtures, old payload decoding, unknown kinds, valid and invalid control bindings |
| Node App | Separate host suite, fake buses, fault-null semantics, persisted state compatibility, board allocation and local safety checks |
| Simulator | Fixture drift, deterministic seeds, restart, refusal parity, fault injection and independent expected results |
| Hub and Storage | Disposable SQLite integration, concurrency, transaction failure injection, revision conflicts, backup and supported upgrade paths |
| MQTT | Isolated Mosquitto via the repository broker harness, required broker availability, retained recovery, duplicate and replay behavior |
| Cloud | Existing append-only ingestion, idempotency, unknown event handling and isolated PostgreSQL tests when sync behavior changes |
| UI and proxy | Route coverage, negative exposure tests, locale and template parity, browser navigation, offline behavior and responsive layout |
| OTA and boards | Shared package and update tests, affected target builds, rollback behavior, platform-specific evidence where applicable |
| Notifications | Fake destinations, secret redaction, delivery isolation, restart, cooldown, escalation and failed-row recovery |

Use `python scripts/ci/check.py quick` for focused development and the repository's standard or full levels at the appropriate integration or release boundary. Use `scripts/mqtt/test-broker.sh` and require a broker for tests making broker claims. Do not use a real Hub's broker or database. Keep physical acceptance separate and follow the existing hardware and pump safety workflow for any later authorized hardware task.

### Suggested change-impact summary

A future CI summary may use the following format. The numbers are illustrative.

```text
Files changed                 24
Implementation files           8
Test files                     5
Documentation                  4
Localization                   1
Generated files                3
Other                          3

Cargo packages                 3
Functional subsystems          2
Shared registries touched      1
Central hotspots touched       2
Protocol changed              no
Database schema changed       no
Firmware targets affected      0
```

Count generated walkthroughs separately from authoritative bench state. Track the number of hand-maintained duplicates and genuinely changed contracts. Report production data files such as the product catalog explicitly alongside path-based statistics to avoid hiding work in the documentation category.

### Implementation-only review targets

These smaller numbers count implementation files only. Section 16 estimates total changed paths, including ordinary support work.

| Change | Suggested implementation files |
| --- | ---: |
| Fix a single driver | 1-2 |
| Compatible model | 0-2 |
| Accessory | 1-2 |
| Energy preset | 1-2 |
| Alert rule | 1-3 |
| Notification provider | 3-5 |
| New driver on an existing bus | 3-6 |
| New UI page | 2-5 |
| MQTT measurement kind | 2-5 |

Use these numbers to ask why a change spreads. Do not enforce a file-count cap, combine unrelated code into a giant file, omit translations or skip tests to reach a target.

### Automated architectural checks worth adding

- Every measurement explicitly declares its control eligibility. Future and unknown kinds default to no authority.
- Every supported driver, model, board and remote setting has compatible metadata. Unsupported, passive and planned entries are classified explicitly.
- Every alert has required languages and every enabled provider is reachable through common routing with a valid configuration.
- Every dashboard route is intentionally exposed with the right methods and policy. Internal routes remain unavailable.
- The UI cannot grant hardware permissions. The Cloud and notification providers cannot originate local control.
- Fresh and upgraded databases preserve the same intended invariants. Test expectations are independently reviewed.
- A compatible accessory can be added without edits to firmware, wire contracts, core control, Cloud or shared UI selectors.

### Expected effect and follow-up measurement

| Measure | Audit baseline | Proposed target |
| --- | ---: | ---: |
| Median total paths per recent implementation feature | 27 | 12-18 |
| Median implementation paths per recent implementation feature | 13 | 6-9 |
| Compatible built-in model | 5-15 estimated | 1-3 |
| New I2C driver | 14-24 estimated | 5-9 |
| New UI page | 8-13 estimated | 3-6 |
| New notification provider | 10-18 estimated | 4-8 |
| New analog load cell | 7-12 estimated | 1-4 |
| Localization paths for a single-feature text edit | 4 | 1 |
| Routine edits to an applied SQL baseline | Frequent | 0 after freezing it |

The targets are hypotheses. Repeat the analysis with the same classification and comparable task groups after a representative set of new changes. Separate first implementations from additional models and routine fixes. Compare medians, P90, shared paths, review time, actual conflict resolutions and regression findings. Record any new central registry that replaces several old ones and check whether it has become another hotspot.

## 21. Final recommendation

Develop modularity and extensibility as an incremental engineering effort governed by a short architecture decision and individual tasks. Keep the prototype moving. The five highest-leverage investments are a canonical hardware model and capability mapping, explicit measurement semantics, modular Node configuration, feature-owned UI and localization, and clear Storage transaction and migration ownership.

Use the shared board allocator, `rhizo_firmware::update::Updater`, `rhizo_policy::evaluate_offline`, soil adapter table, generic measurement storage and `event_types::TYPES` as working examples. The next compatible model should primarily require a description and a compatibility check. Reserve broad cross-system changes for capabilities that genuinely introduce new behavior, authority, transport or hardware requirements.
