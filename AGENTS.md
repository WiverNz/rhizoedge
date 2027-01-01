# Rhizo Edge - Development instructions

Build a usable real-plant prototype first. This permanent strategy, adopted
2026-11-22, supersedes older all-criteria milestone gates and M9-only session
restrictions. [ROADMAP.md](ROADMAP.md) owns priority and scoped acceptance.
M0-M8 are delivered, M9 remains incomplete, M10 is complete for the prototype
and M11 is in progress. For living plants start with the
[plant register](docs/README.md#living-plants). Append dated changes to the
individual record. Keep plant-free M10 samples separate from Idunn.
M10/M11/M12 may proceed on available interfaces without full historical M9 closure.

## Writing style

- Never write an em dash (U+2014) or an en dash (U+2013). Use the short ASCII hyphen (-) instead, also in ranges such as `5-30 V` and `a-e`. This applies to code, comments, UI strings, documentation, examples and generated references in every language. Preserve mathematical symbols, identifiers and imported user data.
- Never write curly double quotes (U+201C, U+201D) or German low quotes (U+201E). Use the straight ASCII quote (") instead, escaped as `\"` inside JSON and code strings. This applies everywhere the dash rule above applies.
- In Markdown tables put a space on both sides of every pipe, also in the separator row: `| --- | --- |`, never `|---|---|` (markdownlint MD060). When you edit a Markdown file, fix every such row in the whole file, not only in the tables you touch.
- Markdown follows the default markdownlint rules: at most one blank line in a row (MD012), URLs in `<...>` or as links, never bare (MD034), and no full stop or colon at the end of a heading (MD026). Every heading in a file is unique, also under different parents (MD024 with `siblings_only: false`): name a repeated topic after its section, for example `### Config power - normative`. Check every Markdown file you edit with `rumdl check FILE` (`.markdownlint.json`, the same rules as the editor) before you report.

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
- Follow [ADR-024](docs/adr/024-hubs-nodes-and-names.md) for optional names
  in this installation. Keep labels, IDs, species, placement and bindings
  independent. Qualified display paths are future presentation examples.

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
- The host MSRV is Rust 1.101.0. Respect `rust-toolchain.toml`; never silently raise the MSRV or downgrade host Rust for embedded tooling. Firmware may use its separately documented ESP toolchain.
- Before moving a Rust pin, check that every image the change names is published: `docker manifest inspect rust:X.Y.Z-bookworm` must succeed, and an e2e Docker build must pass. A new Rust release reaches Docker Hub days later; until then build on the newest published image and install the exact pin with `rustup`, with a comment saying when to drop it. Never commit a `FROM` tag that does not exist.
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
  `scripts/rigol/dho814.sh`) for new scope measurements; PicoScope 2205A tooling is
  the backup. Instrument checks never close a HIL/safety criterion.
- During bench measurements the owner's hands are on the probes. Never ask the
  owner to type while holding probes or doing a physical action ("hold and write
  'holding'"). Give the action, then read the instrument yourself: the
  PeakTech P 4390 through the Bench Wiring Instruments API
  ([runbook](docs/hardware/peaktech-p4390.md)), detecting the stable reading
  from the frames. Ask for a confirmation of the display only after the action
  is finished. Never ask the owner to note values the API already has.
- Keep pump power disabled until startup/reset/watchdog and control-signal safety
  have been checked on the actual driver. Establish reliable stop/power disconnect.
- Calibrate small doses into a cup before supervised plant watering. Missing
  sensor or communication cannot permit uncontrolled watering. Do not fake
  required tank/leak health. No unattended watering until essential fail-safes
  have been demonstrated. Scope claims as prototype tested, not production validated.

## Cryptography

Decisions: [ADR-028](docs/adr/028-cryptography-and-post-quantum-readiness.md).

- Never implement cryptography, not even a comparison loop. Use rustls with aws-lc-rs,
  RustCrypto (`sha2`, `subtle`, `ed25519-compact`, `slh-dsa`), ESP-IDF mbedTLS, or OpenSSL
  3.5 or later for offline signing.
- TLS 1.3, with the hybrid `X25519MLKEM768` offered first where the library has it, and checked
  as negotiated in a real handshake, not only configured. Production sets
  `cloud.require_post_quantum` to refuse the classical fallback.
- Private data (history, photos, tokens) goes over HTTPS. Plain HTTP only where a trusted local
  bench sets `cloud.plain_http_on_local_network = true`, and then only to loopback, private
  addresses and Docker names.
- MQTT over TLS (M14-011) is mandatory before any use outside the trusted local bench.
- Post-quantum OTA signatures do not make Secure Boot post-quantum; never claim it.
- Secrets are random from the OS generator, at least 256 bits, compared in constant time,
  rotatable without code changes, and kept in `.env` or `local/secrets/` only.
- Every signature, key and hash names its algorithm and key id. New algorithms are new
  entries, never a format change. Firmware manifests need Ed25519 **and** SLH-DSA-SHA2-128s.
- Do not add RSA, ECDSA, EdDSA or ECDH alone as a new long-lived trust anchor: NIST deprecates
  them after 2030. Classical schemes only in hybrid with a post-quantum one, or where hardware
  allows nothing else (Secure Boot ROMs).
- `.github/workflows/audit.yml` audits every `Cargo.lock` on each dependency change and weekly.
  Locally: `cargo audit --file <lock>` for each. Fix a reachable advisory before the next
  deployment; an ignore needs its risk and end condition in `.cargo/audit.toml` and ADR-028.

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

## Pictures, icons, fonts and other graphics

Rhizo Edge may become a commercial product. The rules are in
[docs/licensing](docs/licensing/README.md), the one registry is
[docs/licensing/assets.json](docs/licensing/assets.json).

- Prefer own work, then CC0, confirmed public domain and CC BY. CC BY-SA and other
  share-alike terms need the owner's decision. Never use NonCommercial, NoDerivatives,
  unknown terms, or pictures from shops, makers' sites or an image search.
- A picture on the internet or on Wikimedia Commons is not permission. Open the page of
  the photographer, check the licence, who uploaded it, whether the camera data fits and
  whether somebody disputes it. If a doubt remains, use the neutral placeholder.
- Register every graphic file before you use it: source, author, exact licence, date,
  changes, evidence, sha256. Then run `scripts/ui/assets.py --write`. A passing check says that
  the metadata is complete, not that the licence is valid.
- Show the credit where the licence asks for it, and store pictures locally. No picture,
  icon or font is loaded from the internet or embedded as `data:`.
- A drawing made after a board file or another drawing keeps the terms of its source.

## Plant catalog: botanical and toxicity data

The built-in catalog is `crates/domain/data/presets.v1.json`. Plants of the
owner and their own species are separate and never touched by catalog changes.

- **Sources.** Use extension services, botanical gardens and veterinary
  references: NC State Extension Plant Toolbox, ASPCA Animal Poison Control,
  Pet Poison Helpline, Merck Veterinary Manual. Read the page itself; no shop,
  blog or search summary. List every source an entry uses in its `sources`
  with `used_for` and the date read.
- **Never invent a figure.** A bound no source states is left out. Keep each
  bound in its place: `target_*` is what a source calls best or preferred,
  `warning_*` what it says is tolerated or slows growth, `critical_*` where it
  reports damage. Convert units only, and write the source's own figure in
  `source_ref`. Do not derive temperatures from hardiness zones or from words
  such as "frost-tender". No soil moisture band, dose class or spacing class
  without a source for it.
- **Toxicity.** Record each source's own verdict for cats and for dogs
  (`non_toxic`, `mild`, `toxic`, `unknown`), the entry as it names the plant,
  and its link. The entry's verdict is `Toxicity::combine` of them, and the
  catalog test enforces it: one source saying non-toxic and another harmful is
  `conflicting`. Only `non_toxic` counts as non-toxic; `unknown` and
  `conflicting` never do. A genus entry (`Calathea spp.`, `Ficus spp`) or an old
  name may be used and is written as such. Name the effects, the parts and the
  substance where a source does. Say "non-toxic", never "safe".
- **Completeness.** Every entry has `care.light` and `care.soil`, and as far
  as a source gives them: `watering` (moisture, drying out, overwatering),
  `air_humidity`, temperature bounds, soil texture, drainage and pH,
  `fertilizer`, `seasons`, `grow_lights` and `signs` (too little or too much
  water and light, dry air). A block no source supports is left out, never
  filled with a guess. Each block names its source by the `id` of an entry in
  `sources` whose `used_for` includes `care`.
- **One record per source and setting.** `care` is a list: each record
  names its source and its setting (`indoor`, `greenhouse`, `outdoor`).
  Sources that disagree are both kept and shown; never merge or pick one.
  Read the source page itself: a search engine's summary is a pointer, not
  data. If a site does not answer, try another reliable source rather than
  filling the gap.
- **Light for the lighting system.** A light category (`low`, `medium`,
  `high`, `direct`) is stored with the source's own scale in
  `light_scales` (PPFD or foot-candles, longest daily lighting), never as a
  figure of our own. DLI bands come only from a source's chart, with its
  setting (Purdue HO-238 is greenhouse). Do not convert foot-candles to PPFD
  or compute DLI from a category.
- **Signs are not diagnoses.** A sign may stand under several causes, and
  sources may disagree on its cause (fittonia: withering from dry air, or
  from too humid air). Never present one sign as proof of one cause.
- **Group and genus entries** (`Calathea`, `Dracaena`, "cacti and
  succulents") may be used only where nothing species-specific exists, and
  their source name says so.
- **Codes, not prose.** Care is written as codes from `preset::vocabulary()`.
  A new code is added there and translated in all four locales of the
  interface before it is used; the domain and interface tests refuse an
  unknown or untranslated code. This keeps entries alike and lets a lighting
  or diagnosis model read them.
- **Applying.** A catalog change affects only plants that the owner sets up
  from the catalog afterwards. Never rewrite the settings of existing plants
  (M5-018: an entry is applied once and never re-derived).
- Run `cargo test -p rhizo-domain preset` after any catalog change.

## Proportional testing

Follow [testing policy](docs/testing/strategy.md). Run relevant unit tests and a
basic integration smoke; add tests for important behavior, regressions and
realistic failures. Use real Mosquitto/SQLite for integration claims; enable
`RHIZO_REQUIRE_BROKER=1` for selected broker tests so absence is not a pass.
Use the separate `firmware/node-app` host suite for firmware application logic.
Never test against a broker or database that a real Hub uses. Run broker tests
through `scripts/mqtt/test-broker.sh`, which starts a throwaway one. There is no
default broker address, and tests create their own databases.

Check at the level the change needs, with `python scripts/ci/check.py LEVEL` on
Windows or in WSL ([levels](docs/testing/local-development.md#16-check-levels-and-build-speed)):

- `quick` by default, while working: tests of the changed packages and of the
  packages that use them, 3-8 s.
- `standard` before every commit: also clippy, all features and doc tests, plus
  what the change reaches (node-app, an image, Trunk, Compose, the scripts' tests,
  shellcheck).
- `full` only before a release or a substantial architectural change: everything,
  with the Docker scenarios (three shards, about 4 minutes) and browser tests.
  Never after each small change.
- `hardware` only when the task is about the board or the Hub pages; flashing,
  restore and pump checks stay manual and follow their own safety steps.

Do not rerun a build or a test whose inputs have not changed since it passed:
a passed check stays valid until its code, configuration, toolchain or
dependencies change, and a rebuild with no changed input is a regression to
find (`cargo build -v`; baseline in the levels section). A stylesheet or
translation needs Trunk, not firmware; a firmware edit does not build Tauri. `--changed PATH` shows what a change would run. Reuse build output:
no `cargo clean`, no new target folders, no `--release` where debug answers the
question. Use nextest for three or more packages, as `check.py` does. Run
independent checks in parallel, one build folder at a time; Docker scenarios run
in shards of their own projects (`RHIZO_SCENARIO_SHARDS=3`). Never skip, retry or
loosen a test to make a level faster, least of all safety and pump tests; a test
that fails only in parallel has a race to fix, as a precondition it did not
require. A file a crate reads outside its folder goes into `EMBEDDED` in
`scripts/ci/check.py` (`scripts/tests/test_check.py` checks it). Do not edit a script
while it runs: Bash reads it as it goes.

Do not routinely rerun full suites, mutation campaigns, endurance/HIL matrices
or power profiling. Broaden only for a relevant change, failure or concrete
risk. Preserve existing CI and lint constraints; CI coverage is not a command
to repeat every job locally. SQLx changes use the documented prepare/check flow.
Documentation-only changes need `cargo run -p rhizo-docscheck` and a diff review.

Mark only demonstrated acceptance criteria complete. Deferred scope stays open
and linked from the roadmap. Keep documentation concise, files LF, toolchains
pinned and local inventory/instructions untracked. Do not bulk regenerate issues.

## Disk space

Builds once filled 700 GB of the WSL disk, because a 5 GB toolchain folder was part of
every Docker build. Clean up after yourself as part of the task.

- `scripts/ci/check.py` runs `scripts/dev/disk.py --auto` once a day: in a build folder above 30 GB it
  removes units of abandoned build configurations, then incremental data unused for two days,
  never what the next build reuses; it trims the Docker build cache to 30 GB, nothing else.
  After a series of builds run `python scripts/dev/disk.py` (or `scripts/dev/disk.sh`), and `--clean`
  when it warns. It keeps running containers, images in use, volumes and evidence. Do not clear
  caches after every task: a cold host build costs a minute, an ESP32 one six.
- Remove what a task created once it is done: extra image tags such as `before-x`, test
  projects, copies, scratch folders. Keep at most one image to go back to.
- Before you add a large or generated folder, exclude it in `.dockerignore`. After a change
  there, look at `transferring context` of a build: more than 100 MB is a mistake.
- Docker keeps up to 75% of the disk as build cache by default. `builder.gc` in
  `/etc/docker/daemon.json` must limit it to 30 GB; `docker buildx inspect default` shows the
  rules in force.
- Build in `target/` on Windows and in `~/.cache/rhizo-target` in WSL, where `scripts/wsl-bin/cargo`
  puts it ([Windows and WSL](docs/testing/local-development.md#15-windows-and-wsl)). The ESP32 image
  builds in `firmware/esp32-node/target` in WSL and in `D:\rzt-fw` on Windows, because of the path
  limit. Do not start another target folder for one task.
- Never delete volumes, databases and their backups, `local/`, provisioning or measurements
  to gain space. Ask before you delete anything of another project.
- Space freed inside WSL does not shrink `ext4.vhdx`. The owner compacts it with
  WSL shut down.

## Servers and processes

- Before you start a server, check that its port is free: `netstat -ano` on Windows, `ss -ltn`
  in WSL. Report a port in use; never take it over.
- Stop only processes you started, by the PID you recorded when you started them, never by
  port. On Windows a port of WSL belongs to `wslrelay.exe`; stopping it cuts every forwarded
  port, the Node's path to the broker included.
- A change to the Hub, the Cloud API or the interface is finished only when it runs on the
  bench: `python scripts/bench/bench-deploy.py deploy` rebuilds and restarts exactly the images whose
  source changed (the interface is the `dashboard` image, not part of the Hub), and
  `python scripts/bench/bench-deploy.py check` must then report every image `ok`. Check the result
  in the running dashboard on <http://127.0.0.1:18081>, not only in tests. A schema change still
  follows [local bench](docs/operations/local-bench.md#update).

## Git rules

Every shell, Python and PowerShell script under `scripts/` must reach Git as `100755`
(CI: `Every script is executable`). On Windows `core.filemode` is false, so a plain
`git add` records a new script as `100644`. Three things keep the bit right:

- The pre-commit hook `.githooks/pre-commit` sets `100755` on those scripts in every
  commit. Enable it once per clone with `git config core.hooksPath .githooks`.
- `python scripts/ci/check.py quick` runs `scripts/ci/exec-bit.py` whenever a script changed:
  it fails for a script that Git records as `100644`, and notes when the hook is off.
- A commit command handed to the owner still adds a new script with
  `git add --chmod=+x <script>`, and a tracked one with `git update-index --chmod=+x <script>`.

A new `.sh` that is only sourced still needs a `#!/usr/bin/env bash` line for shellcheck.

A new crate in an existing Cargo workspace writes `version.workspace = true`, and the
release script bumps it by itself. A new Cargo workspace goes into `WORKSPACES` in
`scripts/release/release.py`, as does any other file that must carry the release number
([releases](docs/operations/releases.md#making-a-release)); `scripts/tests/test_release.py` checks both.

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

1. Follow the [library integration guide](docs/bench-library.md). Identify the bench
   from the Node binding or ask the owner if ambiguous. Read
   `GET /api/benches/{id}/current` before proposing a connection, disconnection
   or measurement. Preserve unrelated wiring. If the record is unavailable,
   incomplete or stale, resolve the uncertainty before giving instructions.
2. Use a separate v2 procedure with English and Russian text. Read the catalog,
   pinouts, limits and schema. Include the power state, instrument connections,
   settings, safety warnings and stop conditions. Use the reviewed bench and
   baseline revision with `POST /api/proposals`. Report the browser URL and
   open questions. Use Idempotency-Key for commands and the reviewed resource
   ETag in If-Match for updates. Preserve translations and item IDs.
3. Distinguish proposed and physically verified wiring. A diagram or test
   cannot establish physical verification.
4. Only after explicit owner approval and confirmation of physical wiring,
   back up the prior record outside tracked files and report its location.
   Compare the exact published whole state and assign its revision through
   `PUT /api/benches/{id}/current` with confirmed and approved set to true.
   On conflict re-read, compare and ask the owner to confirm the revised change.
   A bench whose `follows` names its state document (D01-BENCH01, `d01-bench01`, since
   2027-01-01 by owner decision) takes every published save of that document
   as its record automatically. There the owner's approval is given once: edit
   the document only to record wiring already on the bench and put planned
   changes in procedures.

### Preparation for every walkthrough

- Include a short English and Russian preparation list in the procedure
  description. Separate what stays on the bench from what to bring. Give
  quantities, part numbers, connector ends, tools and leads. Flag missing or
  uncertain items. Use the existing Preparation panel without adding a step.
- Populate structured devices, wiring, step layouts and action targets. Check
  Preparation against the reviewed bench revision for the whole procedure
  and each step. An installed part that stays in use cannot count as a spare.
  Distinguish built-in cable ends and mated plugs from extra jumper wires.
  Explain any counting limits in the list.
- Review edits and run diagnostics before sharing. For a manually authored
  procedure without an assembly map, set `reviewRequired` to false after
  review. Otherwise every row can show "Check on bench". For generated guides
  check the assembly map against the baseline. Verify the saved revision's
  quantities and resolve or explain unknown rows. Never mark equipment as
  prepared or wiring as verified on the strength of this review.

### Running a walkthrough with the owner

1. Start a run for a procedure revision and bench, or resume an existing run.
   Archive unused documents in the library. Keep previous results intact.
2. Before touching hardware, re-read the bench record and `GET /api/runs/{id}`.
   Read the pinned revision and compare the baseline. Stop on changes.
   Confirm power, wiring, meter mode and lead destinations with the owner.
3. Give one physical action at a time. Check the bridge with
   `python scripts/bench/bench-dmm.py status`. Start a P 4390 recording on a
   stable reading using `POST /api/instruments/p4390/series`. Include
   `source {revision, run, step}`, confirmed contacts from and to, bench power
   and probed voltage state. Use stable IDs.
4. Run `python scripts/bench/bench-wait.py RUN --after CURSOR --step STEP [--action ACTION]`
   with the cursor read before the action. It waits for the owner's mark.
   Exit 0 means marked, 3 means timeout. Check the latest run after reconnect.
5. Stop the series. Save via `POST /api/instruments/p4390/series/{id}/measurement`.
   Compare frames with the criterion and the owner's observation. Report
   transient readings, overload, mixed functions and HOLD/REL. Never invent
   a value or treat a recording as a pass.
6. POST marks to `/api/runs/{id}/marks` only after a report or instrument
   observation. Leave person-only actions to the owner. Never impersonate the
   browser. The owner performs physical connections, flashing and pump runs.
7. For an incorrect record, explain the problem and record a new observation
   after repeating the step. Never overwrite the original.

The connection diagram of the UI follows a saved bench state by itself while
`deploy/docker-compose.wiring.yml` runs. It only reads Bench Wiring. A new Node or
Component needs a link in `docs/wiring/links/nodes.json`
([connection diagram](docs/architecture/hardware-manifest.md#connection-diagram)).

### Tracked copies in docs/wiring

The library is the source. `docs/wiring/<slug>.json` holds a tracked v2 copy of
each bench state and procedure in use, named by the document's short name, so the
architecture can be handed over at any time. `docs/wiring/links/documents.json`
records which copy is which document (ID, bench, last matched revision); names
identify nothing. Keep both in step with
`scripts/wiring/sync-document.py` ([details](docs/bench-library.md#tracked-copies)):
`check` after every library change, `pull` after an edit in Bench Wiring, `push`
after an edit of the file, or keep `sync docs/wiring` running, which does both
as changes happen (`--adopt d01-bench01` also tracks new documents of that bench).
While a procedure is run with the owner, keep sync running in the background and
follow its lines that start with `run` for marks instead of polling. Never edit the
library database or bypass a reported conflict; compare and ask. The tool never
assigns a bench record itself; a save of a followed state document does (see above). Short links are `http://localhost:8765/<bench>/<slug>`, the
recorded state `http://localhost:8765/<bench>` (D01-BENCH01 is `d01-bench01`).
