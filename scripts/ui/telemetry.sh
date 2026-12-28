#!/usr/bin/env bash
# Manage only the static dashboard. Hub and MQTT belong to the existing stack.
set -euo pipefail
cd "$(dirname "$0")/../.."
compose=(docker compose -f deploy/docker-compose.telemetry.yml)
case "${1:-}" in
    start|rebuild)
        args=()
        if [[ $1 == rebuild ]]; then args+=(--build); fi
        "${compose[@]}" up -d --wait "${args[@]}" dashboard
        echo 'Dashboard at http://127.0.0.1:18081/'
        ;;
    stop) "${compose[@]}" stop dashboard ;;
    restart) "${compose[@]}" restart dashboard ;;
    status) "${compose[@]}" ps -a dashboard ;;
    logs) "${compose[@]}" logs --tail=80 --follow dashboard ;;
    *) echo "Usage: $0 {start|stop|restart|status|logs|rebuild}" >&2; exit 2 ;;
esac
