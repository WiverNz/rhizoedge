#!/usr/bin/env bash
# Shows what builds and tests of this project occupy, and removes what they can
# make again. Volumes, databases, local/ and other projects are never touched.
#
#   scripts/disk.sh           report, with a warning above the limits
#   scripts/disk.sh --clean   trim the build cache, old images and compile caches
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
cache_limit=${RHIZO_CACHE_GB:-30}
target_limit=${RHIZO_TARGET_GB:-30}
projects='rhizo-edge rhizo-e2e rhizo-telemetry rhizo-wiring'
# WSL builds in its own ext4 disk (scripts/wsl-bin/cargo), Windows in target/.
wsl_target=$HOME/.cache/rhizo-target
targets=(target "$wsl_target" firmware/node-app/target)

report() {
    df -h / . | awk 'NR == 1 || !seen[$1]++'
    docker system df
    local cache size=0 part
    cache=$(docker system df --format '{{.Type}} {{.Size}}' | awk '/^Build Cache/ {
        n = $3; sub(/[A-Za-z]+/, "", n)
        print int($3 ~ /TB/ ? n * 1000 : $3 ~ /GB/ ? n : 0) }')
    if ((cache > cache_limit)); then echo "warning: the build cache has $cache GB, limit $cache_limit"; fi
    for part in target "$wsl_target" firmware/node-app/target; do
        [[ -d $part ]] || continue
        # Slow on a Windows drive, so it gives up instead of blocking a task.
        size=$(timeout 60 du -s --block-size=1G "$part" 2>/dev/null | cut -f1) || size=
        echo "$part: ${size:-over a minute to count, so probably large} GB"
        if ((${size:-999} > target_limit)); then echo "warning: $part is above $target_limit GB"; fi
    done
}

clean() {
    if pgrep -x 'cargo|rustc|trunk' >/dev/null; then
        echo 'A build is running. Try again later.' >&2
        exit 1
    fi
    docker builder prune -a -f --max-used-space "${cache_limit}GB" | tail -n 1
    local project part size
    for project in $projects; do
        docker image prune -f --filter "label=com.docker.compose.project=$project" | tail -n 1
    done
    for part in "${targets[@]}"; do rm -rf "$part/debug/incremental"; done
    # A folder that takes over a minute to count is too large as well.
    if [[ -d $wsl_target/debug ]]; then
        size=$(timeout 60 du -s --block-size=1G "$wsl_target/debug" 2>/dev/null | cut -f1) || size=999
        if ((${size:-999} > target_limit)); then rm -rf "$wsl_target/debug"; fi
    fi
}

case "${1:-}" in
    '') report ;;
    --clean) clean; report ;;
    *) echo "Usage: $0 [--clean]" >&2; exit 2 ;;
esac
