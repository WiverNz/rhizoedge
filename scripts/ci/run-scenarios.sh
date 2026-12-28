#!/usr/bin/env bash
#
# Runs the M8 assembled-system scenario suite, or the scenarios named as
# arguments, and exits with the runner's status.
#
#     ./scripts/ci/run-scenarios.sh
#     ./scripts/ci/run-scenarios.sh --scenario scenario_first_demo
#     ./scripts/ci/run-scenarios.sh --list
#     RHIZO_SCENARIO_SHARDS=3 ./scripts/ci/run-scenarios.sh   three topologies at once
#
# # Why this is not `up --abort-on-container-exit --exit-code-from scenario-runner`
#
# Because that command cannot work here, and the reason is structural rather
# than incidental. `--abort-on-container-exit` tears the project down the moment
# **any** container exits - and stopping containers is what a third of these
# scenarios *do*. SCEN-051 kills the Hub between a publish and the row that
# records it; SCEN-012 restarts the broker; SCEN-060 stops the cloud for a whole
# scenario; and the harness stops the Hub and the simulator between every pair
# of scenarios to give each one a clean database. Under that flag the first such
# stop ends the run, and the runner is SIGKILLed mid-scenario with exit 137 -
# which looks like a scenario failure and is not one.
#
# So the topology is brought up and waited on first, and the runner is a
# one-shot container against it. That is still one command, it still exits
# non-zero on any failure, and it can no longer confuse "a scenario stopped a
# service" with "a service died".
#
# Diagnostics are collected here rather than in CI so that a local failure and a
# CI failure produce the same artefacts (F-080-15).
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$repo_root"

compose=(docker compose
    -f deploy/docker-compose.yml
    -f deploy/docker-compose.test.yml)

artifacts="deploy/artifacts"
mkdir -p "$artifacts"

teardown() {
    "${compose[@]}" down --volumes --remove-orphans >/dev/null 2>&1 || true
}

echo "==> building every image, including the profiled runner"
# `--profile runner` explicitly, because `up --build` builds only the services
# it starts and the runner is deliberately not one of them. Without this the
# runner keeps whatever image it was last built with, and a scenario edited a
# moment ago runs in its previous form - which is indistinguishable from a
# scenario that did not take effect, and cost an afternoon to see once already.
"${compose[@]}" --profile runner build

shards="${RHIZO_SCENARIO_SHARDS:-1}"
if [ "$#" -gt 0 ] || [ "$shards" -le 1 ]; then
    echo "==> starting the accelerated topology"
    # `--wait` blocks on the health gates rather than on a sleep, so the runner's
    # own startup checks are the first thing that can fail.
    "${compose[@]}" up -d --wait

    echo "==> running scenarios"
    set +e
    # `--no-deps`: the topology is already up and healthy, and letting `run`
    # recreate dependencies would restart the very services a scenario is about to
    # stop on purpose.
    "${compose[@]}" run --rm --no-deps scenario-runner "$@"
    status=$?
    set -e

    if [ "$status" -ne 0 ]; then
        echo "==> a scenario failed; collecting diagnostics into $artifacts"
        "${compose[@]}" logs --no-color >"$artifacts/compose.log" 2>&1 || true
    fi

    teardown
    exit "$status"
fi

# Shards: RHIZO_SCENARIO_SHARDS topologies at once, each a project of its own
# (rhizo-e2e, rhizo-e2e-2, ...; deploy/docker-compose.shard.yml), each running
# every Nth scenario of the catalogue in catalogue order. Nothing is shared
# but the images, every scenario still starts from its own clean reset, and the
# run fails if any shard fails. No retries.
shard_compose() {
    local n="$1"
    shift
    if [ "$n" -eq 1 ]; then
        COMPOSE_PROJECT_NAME=rhizo-e2e "${compose[@]}" "$@"
    else
        COMPOSE_PROJECT_NAME="rhizo-e2e-$n" "${compose[@]}" -f deploy/docker-compose.shard.yml "$@"
    fi
}
# shellcheck disable=SC2329  # called by the EXIT trap
teardown_shards() {
    for n in $(seq 1 "$shards"); do
        shard_compose "$n" down --volumes --remove-orphans >/dev/null 2>&1 || true
    done
}
trap teardown_shards EXIT

mapfile -t catalogue < <("${compose[@]}" run --rm --no-deps -T scenario-runner --list | cut -d' ' -f1)
if [ "${#catalogue[@]}" -eq 0 ]; then
    echo "==> the runner listed no scenarios" >&2
    exit 1
fi
echo "==> ${#catalogue[@]} scenarios in $shards shards"

echo "==> starting $shards accelerated topologies"
pids=()
for n in $(seq 1 "$shards"); do
    shard_compose "$n" up -d --wait --no-build >"$artifacts/shard-$n-up.log" 2>&1 &
    pids+=("$!")
done
for i in "${!pids[@]}"; do
    if ! wait "${pids[$i]}"; then
        echo "==> topology $((i + 1)) did not start:" >&2
        cat "$artifacts/shard-$((i + 1))-up.log" >&2
        exit 1
    fi
done

# Longest first, each to the shard with the least so far. Seconds measured on
# 2026-12-23 (WSL, 32 threads); a scenario not listed counts 4 s. The list only
# orders: every scenario of the catalogue runs, listed or not.
declare -A seconds=(
    [scenario_sleep_budget_cooldown]=214 [scenario_offline_budget]=73
    [scenario_long_isolation]=50 [scenario_cloud_outage_recovery]=32
    [scenario_history_gap]=24 [scenario_rolling_cap_across_midnight]=19
    [scenario_isolated_no_wall_clock]=14 [scenario_first_demo]=10
)
mapfile -t ordered < <(for name in "${catalogue[@]}"; do
    echo "${seconds[$name]:-4} $name"
done | sort -s -k1,1nr | cut -d' ' -f2)
declare -a load shard_of
for n in $(seq 1 "$shards"); do load[n]=0; done
for name in "${ordered[@]}"; do
    best=1
    for n in $(seq 2 "$shards"); do
        if [ "${load[n]}" -lt "${load[best]}" ]; then best=$n; fi
    done
    load[best]=$((load[best] + ${seconds[$name]:-4}))
    shard_of+=("$best:$name")
done

echo "==> running scenarios"
pids=()
for n in $(seq 1 "$shards"); do
    args=()
    for entry in "${shard_of[@]}"; do
        name="${entry#*:}"
        # As a selector, scenario_reconciliation names the M8-016 aggregate;
        # the scenario alone is scenario_reconciliation_core.
        if [ "$name" = scenario_reconciliation ]; then
            name=scenario_reconciliation_core
        fi
        if [ "${entry%%:*}" -eq "$n" ]; then
            args+=(--scenario "$name")
        fi
    done
    shard_compose "$n" run --rm --no-deps -T scenario-runner "${args[@]}" \
        >"$artifacts/shard-$n.log" 2>&1 &
    pids+=("$!")
done
status=0
for i in "${!pids[@]}"; do
    n=$((i + 1))
    if wait "${pids[$i]}"; then
        echo "==> shard $n: $(grep -c ' PASSED$' "$artifacts/shard-$n.log") passed"
    else
        status=1
        echo "==> shard $n FAILED; its log and diagnostics are in $artifacts"
        grep -E 'FAILED|startup check failed|error:' "$artifacts/shard-$n.log" || true
        shard_compose "$n" logs --no-color >"$artifacts/compose-shard-$n.log" 2>&1 || true
    fi
done
passed=$(cat "$artifacts"/shard-*.log | grep -c ' PASSED$' || true)
if [ "$status" -eq 0 ] && [ "$passed" -ne "${#catalogue[@]}" ]; then
    echo "==> $passed of ${#catalogue[@]} scenarios passed" >&2
    status=1
fi
if [ "$status" -eq 0 ]; then rm -f "$artifacts"/shard-*.log; fi
echo "==> $passed of ${#catalogue[@]} scenarios passed in $shards shards"
exit "$status"
