#!/usr/bin/env bash
# Prueba diferencial de la API REST (PLAN 8, fase 2): siembra rabbit-tracer, manda el conjunto de datos del MCP,
# graba las llamadas de record.py y compara con compat/diff/rest-glitchtip-6.2.6.json.
# Uso: compat/rest/run.sh [salida.json]
{
set -uo pipefail
cd "$(dirname "$0")/../.."
OUT=${1:-$(mktemp -d)/rest-rabbit.json}
mkdir -p "$(dirname "$OUT")"
taskset -c 0-23 cargo build -q -j 4 --release -p rt-server || exit 1
for p in $(pgrep -x rabbit-tracer); do kill -TERM "$p"; done
while pgrep -x rabbit-tracer >/dev/null; do sleep 0.1; done
compat/mcp/seed_rabbit.sh mcp >/dev/null
LOG=$(dirname "$OUT")/rest-server.log
(RT_DATABASE_URL=postgres://rabbit:rabbit@127.0.0.1:7339/mcp RT_DATA_DIR=$(dirname "$OUT")/data-rest RT_BATCH_WAIT_MS=50 \
  setsid target/release/rabbit-tracer serve >"$LOG" 2>&1 &)
for _ in $(seq 1 50); do (exec 3<>/dev/tcp/127.0.0.1/7286) 2>/dev/null && break; sleep 0.1; done
python3 -I compat/mcp/dataset.py --base http://127.0.0.1:7286 >/dev/null || exit 1
python3 -I compat/rest/record.py --base http://127.0.0.1:7286 --out "$OUT" || exit 1
python3 -I compat/rest/compare.py compat/diff/rest-glitchtip-6.2.6.json "$OUT"
status=$?
echo "grabación: $OUT"
exit $status
}
