#!/usr/bin/env bash
# Prueba diferencial de OAuth 2.1 del MCP (PLAN 8, fase 2): siembra rabbit-tracer, crea una sesión del usuario bench,
# graba el flujo con record.py y compara con compat/diff/oauth-glitchtip-6.2.6.json.
# Uso: compat/oauth/run.sh [salida.json]
{
set -uo pipefail
cd "$(dirname "$0")/../.."
OUT=${1:-$(mktemp -d)/oauth-rabbit.json}
mkdir -p "$(dirname "$OUT")"
taskset -c 0-23 cargo build -q -j 4 --release -p rt-server || exit 1
for p in $(pgrep -x rabbit-tracer); do kill -TERM "$p"; done
while pgrep -x rabbit-tracer >/dev/null; do sleep 0.1; done
compat/mcp/seed_rabbit.sh oauth >/dev/null || exit 1
KEY=$(python3 -c 'import secrets; print(secrets.token_hex(32))')
docker exec rt-dev-postgres-1 psql -U rabbit -d oauth -qAt -v ON_ERROR_STOP=1 -c "
  INSERT INTO sessions (key_hash, user_id, expires)
  SELECT encode(sha256('$KEY'::bytea), 'hex'), id, now() + interval '1 hour' FROM users WHERE email = 'bench@example.com'" \
  >/dev/null || exit 1
LOG=$(dirname "$OUT")/oauth-server.log
(RT_DATABASE_URL=postgres://rabbit:rabbit@127.0.0.1:7339/oauth RT_DATA_DIR=$(dirname "$OUT")/data-oauth RT_BATCH_WAIT_MS=50 \
  setsid target/release/rabbit-tracer serve >"$LOG" 2>&1 &)
for _ in $(seq 1 50); do (exec 3<>/dev/tcp/127.0.0.1/7286) 2>/dev/null && break; sleep 0.1; done
python3 -I compat/oauth/record.py --base http://127.0.0.1:7286 --out "$OUT" --session "sessionid=$KEY" || exit 1
python3 -I compat/oauth/compare.py compat/diff/oauth-glitchtip-6.2.6.json "$OUT"
status=$?
echo "grabación: $OUT"
exit $status
}
