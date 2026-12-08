#!/usr/bin/env bash
# Matriz de aislamiento y scopes (PLAN 8, fase 2) en rabbit-tracer, comparada con
# compat/diff/permisos-glitchtip-6.2.6.json. Uso: compat/permisos/run.sh [salida.json]
{
set -uo pipefail
cd "$(dirname "$0")/../.."
OUT=${1:-$(mktemp -d)/permisos-rabbit.json}
mkdir -p "$(dirname "$OUT")"
taskset -c 0-23 cargo build -q -j 4 --release -p rt-server || exit 1
for p in $(pgrep -x rabbit-tracer); do kill -TERM "$p"; done
while pgrep -x rabbit-tracer >/dev/null; do sleep 0.1; done
compat/mcp/seed_rabbit.sh permisos >/dev/null || exit 1
export RT_DATABASE_URL=postgres://rabbit:rabbit@127.0.0.1:7339/permisos
B=target/release/rabbit-tracer
ALL=project:read,project:write,project:admin,project:releases,team:read,team:write,team:admin,event:read,event:write,event:admin,org:read,org:write,org:admin,member:read,member:write,member:admin
without() { tr ',' '\n' <<<"$ALL" | grep -v -E "$1" | paste -sd, -; }
$B token create bench@example.com eeee "$(without '^org:')" "$(printf 'e%.0s' $(seq 64))" >/dev/null || exit 1
$B token create bench@example.com ffff "$(without '^project:')" "$(printf 'f%.0s' $(seq 64))" >/dev/null || exit 1
$B token create bench@example.com aaaa "$(without '^event:')" "$(printf 'a%.0s' $(seq 64))" >/dev/null || exit 1
$B token create bench@example.com 9999 "$(without '^event:(write|admin)$')" "$(printf '9%.0s' $(seq 64))" >/dev/null || exit 1
LOG=$(dirname "$OUT")/permisos-server.log
(RT_DATA_DIR=$(dirname "$OUT")/data-permisos RT_BATCH_WAIT_MS=50 setsid $B serve >"$LOG" 2>&1 &)
for _ in $(seq 1 50); do (exec 3<>/dev/tcp/127.0.0.1/7286) 2>/dev/null && break; sleep 0.1; done
python3 -I compat/mcp/dataset.py --base http://127.0.0.1:7286 >/dev/null || exit 1
python3 -I compat/permisos/record.py --base http://127.0.0.1:7286 --out "$OUT" || exit 1
python3 -I compat/permisos/compare.py compat/diff/permisos-glitchtip-6.2.6.json "$OUT"
status=$?
echo "grabación: $OUT"
exit $status
}
