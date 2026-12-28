# Scripts by task

Run commands from the repository root. Start with `python scripts/ci/check.py quick`
to check a change. Use `python scripts/ci/check.py standard --dry-run` to see the
full plan for that change without running it.

| Task | Folder | Start here |
| --- | --- | --- |
| Build, flash or back up an ESP32 | [firmware](firmware/) | `esp-status.sh` or `esp-status.ps1` first, then [firmware instructions](../firmware/README.md) for `esp-flash.py` and `esp-flash.sh` |
| Package and deliver Node firmware | [firmware](firmware/) | [OTA guide](../docs/operations/firmware-updates.md) for `firmware-release.py`, `firmware-size.py` and `ota-lan-port.ps1` |
| Check the bench deployment or work with the meter | [bench](bench/) | `bench-deploy.py check`, `bench-dmm.py`, `bench-cutoff.py`, `bench-wait.py` |
| Generate Bench Wiring walkthroughs | [wiring](wiring/) | `gen-gauge-walkthroughs.py` and `gen-scale-walkthroughs.py` accept `--check` |
| Investigate Node readings, sleep or restarts | [diagnostics](diagnostics/) | `sen0601_read.py`, `sleep_cycles.py`, `node-soak.py`, `m9-check-accounting-log.py` |
| Use the RIGOL DHO814 | [rigol](rigol/) | [RIGOL guide](../docs/hardware/rigol-dho814.md) for `dho814.sh`, dependencies and the [udev rule](udev/) |
| Find PicoScope 2205A tools | [picoscope](picoscope/) | [PicoScope guide](../docs/hardware/picoscope-2205a.md) for status, capture, stress tests and Windows support |
| Set up a checkout or run a command in WSL | [dev](dev/) | `gen-dev-env.sh`, `cloud_token.py`, `disk.py`, `wsl.py` and the [WSL Cargo wrapper](wsl-bin/) |
| Manage broker accounts or start a disposable broker | [mqtt](mqtt/) | `gen-mosquitto-passwd.sh`, `broker-accounts.py`, `test-broker.sh`, `verify-mosquitto-acls.sh` |
| Back up or update a local Hub database | [database](database/) | [Bench runbook](../docs/operations/local-bench.md) for `hub-backup.py` and `addobjects.py` |
| Serve the dashboard or check its resources and routes | [ui](ui/) | `telemetry.sh`, `serve_dist.py`, `assets.py`, `dashboard_exposure.py` |
| Check versions or prepare a project release | [release](release/) | `python scripts/release/release.py --check` and the [release guide](../docs/operations/releases.md) |
| Check a change or run Docker scenarios | [ci](ci/) | `check.py`, `change-impact.py`, `exec-bit.py`, `run-scenarios.sh` |
| Test a script | [tests](tests/) | For example, `python scripts/tests/test_firmware_boards.py` |
| Reuse locking or USB mount helpers | [shared](shared/) | Imported or sourced by other tools |

## Adding a tool

Keep the tool with its subject and put offline tests in `scripts/tests/`.
Use `test_*.py`, `test-*.sh` or `test-*.ps1`. CI runs the Python files individually
on both platforms, Bash on Linux and PowerShell on Windows. The standard
check selects tests for the changed scripts on the local platform.
Python tests can use `load_script('firmware/esp-flash.py')` from `script_test`.
Keep scripts executable in Git, including sourced files.
