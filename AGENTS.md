# Rhizo Edge - Development instructions

Build a usable real-plant prototype first. This permanent strategy, adopted
2026-11-22, supersedes older all-criteria milestone gates and M9-only session
restrictions. [ROADMAP.md](ROADMAP.md) owns priority and scoped acceptance.
M0-M8 are delivered, M9 remains incomplete, and M10-001 is the next coding task.
M10/M11/M12 may proceed on available interfaces without full historical M9 closure.

## Writing style

- Never write an em dash (U+2014) or an en dash (U+2013). Use the short ASCII hyphen (-) instead, also in ranges such as `5-30 V` and `a-e`. This applies to code, comments, UI strings, documentation, examples and generated references in every language. Preserve mathematical symbols, identifiers and imported user data.

## Terminology

Use the words of the [glossary](docs/glossary.md) in code, MQTT, API, database,
configuration, UI and documents: **Rhizo Edge** is the product, **Hub** the central
device and its program, **Node** a connected microcontroller, **Component** a sensor,
pump or other part attached to a Node, **Cloud** the cloud part.

- Never call the Hub "Edge" or "Edge Controller", or a Node "device". "Device" is for
  hardware in general, such as a USB device, "edge" for a signal edge or an edge case.
- Do not repeat a term the context already gives: `RHIZO_NODE_01_PASSWORD`, not
  `RHIZO_NODE_NODE_01_PASSWORD`.
- Do not add aliases for old names.

## Focus and autonomy

- Implement first; investigate only what the current feature needs. Prefer
  small focused changes and the simplest working solution.
- Read ROADMAP's current path, the current issue and relevant code. Consult
  PRDs, ADRs and protocol sections when their behavior is touched. Do not repeat
  repository-wide audits, history reviews or full builds at session start.
- Reuse existing decisions, infrastructure, implementations and evidence.
  Avoid unnecessary web research, speculative failure scenarios, new milestones,
  new validation issues and expansive reports.
- Resolve routine engineering choices autonomously within the requested scope.
  Ask only for information or authority genuinely needed. Finish the requested
  feature; do not expand scope or start unrelated milestones.
- Summarize briefly: what changed, what was tested, what remains. Never claim a
  test or physical observation that did not happen.

## Source of truth

ROADMAP and the current PRD/issue prototype scope supersede old sequencing and
validation requirements. Normative protocol, implemented safety behavior and
accepted architecture decisions still govern implementation. Historical reports,
freeze inventories and prompts are evidence/provenance, not current entry gates.
Keep ADRs and reports intact; document supersession in current planning text.
Read only the component and failure/time/offline contracts relevant to the change.

## Architecture constraints

- Production/runtime implementation is Rust. Do not add Go, Node.js, TypeScript, npm, or `package.json` without an explicit architecture change. The UI uses Tauri/Leptos with Cargo/Trunk.
- The host MSRV is Rust 1.100.1. Respect `rust-toolchain.toml`; never silently raise the MSRV or downgrade host Rust for embedded tooling. Firmware may use its separately documented ESP toolchain.
- `rhizo-domain` is pure and obtains time through `Clock`; no direct wall-clock calls.
- `rhizo-mqtt-contract` and `rhizo-policy` remain `no_std` compatible and are the shared firmware-facing crates.
- While connected, the Hub owns high-level decisions and authoritative state. The Node is always the final hardware safety boundary.
- Offline autonomy uses exactly one pure shared `rhizo_policy::evaluate_offline` implementation. Do not create simulator- or firmware-specific copies.
- The UI talks to Hub REST APIs, never directly to MQTT or hardware.
- Cloud is an optional append-only history sink and must never enter the local control path or originate commands.
- Persist-before-publish and documented transactional deduplication boundaries are safety properties, not implementation details.

## Essential safety and hardware

- Missing, stale, invalid or contradictory required inputs fail closed. Never
  add bypass, raw-pump, force or debug paths around the shared validator.
- Retain Node hard limits, duration guard independent of MQTT, frequency and
  cumulative volume accounting, cooldown, deduplication and conservative restart.
- Before hardware work read the local inventory in full and follow local status
  checks. Verify physical wiring, polarity, supply voltages, logic levels and
  isolation before power. Inventory is not proof of actual connections.
- Use the RIGOL DHO814 ([runbook](docs/hardware/rigol-dho814.md),
  `scripts/dho814.sh`) for new scope measurements; PicoScope 2205A tooling is
  the backup. Instrument checks never close a HIL/safety criterion.
- Keep pump power disabled until startup/reset/watchdog and control-signal safety
  have been checked on the actual driver. Establish reliable stop/power disconnect.
- Calibrate small doses into a cup before supervised plant watering. Missing
  sensor or communication cannot permit uncontrolled watering. Do not fake
  required tank/leak health. No unattended watering until essential fail-safes
  have been demonstrated. Scope claims as prototype tested, not production validated.

## Secrets

Secrets are Wi-Fi and MQTT passwords, tokens, private keys, and every file that may
contain them: `.env`, `local/secrets/`, flash or NVS dumps, databases and backups.

- **Whatever a command prints leaves the machine**: tool output goes to the AI provider
  and stays in the session transcript. So never print a secret, not even in part.
- Do not run `cat`, `head`, `strings`, `xxd` or `grep` on such files, and no wildcard
  over their folder. List names and sizes only. A flash or NVS dump always counts as a secret.
- Use a value without showing it: let a script read the file, and print only key names,
  file names, counts, or "set" and "not set".
- Do not pass a secret as a command argument, and do not turn on `set -x` around one.
- Keep secrets only in `.env` and `local/secrets/`, both ignored by Git. Before a commit,
  check the staged file names. Never copy them to the scratchpad, evidence or an image.
- Serial logs contain the network name. Keep them in `local/evidence/`, which is ignored,
  and do not quote it.
- If one was shown: say so at once, name where it went without repeating it, and
  recommend changing it.

## Proportional testing

Follow [testing policy](docs/testing/strategy.md). Run relevant unit tests and a
basic integration smoke; add tests for important behavior, regressions and
realistic failures. Use real Mosquitto/SQLite for integration claims; enable
`RHIZO_REQUIRE_BROKER=1` for selected broker tests so absence is not a pass.
Use the separate `firmware/node-app` host suite for firmware application logic.
Never test against a broker or database that a real Hub uses. Run broker tests
through `scripts/test-broker.sh`, which starts a throwaway one. There is no
default broker address, and tests create their own databases.

Do not routinely rerun full suites, mutation campaigns, endurance/HIL matrices
or power profiling. Broaden only for a relevant change, failure or concrete
risk. Preserve existing CI and lint constraints; CI coverage is not a command
to repeat every job locally. SQLx changes use the documented prepare/check flow.
Documentation-only changes need `cargo run -p rhizo-docscheck` and a diff review.

Mark only demonstrated acceptance criteria complete. Deferred scope stays open
and linked from the roadmap. Keep documentation concise, files LF, toolchains
pinned and local inventory/instructions untracked. Do not bulk regenerate issues.

## Git rules

After staging new or changed scripts, run the CI check `Every script is executable`.
Git must record mode `100755` for all shell, Python and PowerShell scripts under
`scripts/`. Check the index even if the files run locally in WSL.

```bash
git ls-files -s -- 'scripts/*.sh' 'scripts/*.py' 'scripts/*.ps1' | awk '$1 != "100755" { print $4 }'
```

No output means the check passed. For each listed script, run
`git update-index --chmod=+x <path>` and repeat the check.

Read-only Git inspection and requested working-tree edits are allowed. Preserve unrelated user changes. Unless the user explicitly requests it, do not run `git commit`, `git push`, `git tag`, `git rebase`, `git reset --hard`, `git cherry-pick`, force-push, create a PR/release, or rewrite history.

## Bench Wiring

Hardware discovery: `GET http://localhost:8765/api/catalog` lists every part
Bench Wiring can draw (`devices.<type>` with pins, signals, voltage domains,
supply, limitations, source URLs and the inventory ids it represents; the
`connectors` field explains `deviceId:pinId` endpoints). Use it as the source
for pinouts and electrical limits instead of copying them into Rhizo Edge.
[docs/hardware/inventory.md](docs/hardware/inventory.md) maps each owned or
ordered item to its catalog type and records integration status;
[docs/hardware/bring-up.md](docs/hardware/bring-up.md) gives the wiring and
checks per component, and each firmware board profile documents its pin plan.
To request a wiring diagram for a configuration, draw it as a walkthrough from
those three sources as described below. If Bench Wiring is not running, say
so and continue with the docs; do not invent catalog types.

1. Before proposing any physical connection, disconnection, rewiring or
   measurement, Claude Code and Codex must first retrieve the canonical bench
   state with `GET /api/state/current`. Never infer the starting wiring from a
   previous walkthrough. If Bench Wiring is unavailable, briefly explain why
   and use a saved state only if its source and freshness are known. If the
   state is empty, incomplete, stale or unknown, ask for the missing wiring
   details before giving instructions that depend on them.
2. Use that state as the starting layout. Preserve devices, connections and
   physical placement except where the task explicitly requires changes.
   Create or update the separate walkthrough in `docs/wiring/<slug>.json`,
   publish it and provide a direct browser link. Consult the Bench Wiring
   README, schema and catalog. Use verified pinouts and include applicable
   instrument connections, settings, power state and safety warnings.
3. Distinguish physically verified connections from proposed or unverified
   ones. Neither a diagram nor a successful software test establishes
   physical verification.
4. After the user confirms completion, offer to record the final configuration.
   Completion alone does not authorize an update. Re-read the state, reconcile
   the actual changes with the user and obtain explicit approval to replace it.
   Save the previous JSON in a timestamped local backup outside tracked files
   and report its restore location. Send the complete step-free replacement
   (`kind: "current-state"`, `steps: []`) via `PUT /api/state/current` with
   the reviewed GET's ETag in `If-Match`. On conflict, re-read and confirm
   the revised changes before retrying.

The connection diagram of the UI follows a saved bench state by itself while
`deploy/docker-compose.wiring.yml` runs. It only reads Bench Wiring. A new Node or
Component needs a link in `docs/wiring/links/nodes.json`
([connection diagram](docs/architecture/hardware-manifest.md#connection-diagram)).
