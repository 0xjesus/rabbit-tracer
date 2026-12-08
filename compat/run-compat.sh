#!/usr/bin/env bash
# Prueba de compatibilidad con SDK reales contra rabbit-tracer (PLAN 6.3). Uso:
#   compat/run-compat.sh [fuente ...]      (sin argumentos: todas)
# Fuentes: node-11 node-8 node-7 browser-11 browser-7 vue-11 vue-7 python-3.0.2 python-2.77.0 python-1.45.1 [custom-store]
# (custom-store: un cliente propio que usa /store/; solo si existe compat/sdk/custom-store.)
# Por fuente: base nueva en el Postgres de desarrollo, rabbit-tracer con registro de accesos, escenarios del SDK,
# apagado ordenado; luego el modo 429 con el proyecto limitado. Verifica con compat/tools/verify_compat.py y añade
# el resultado a compat/results/compat-<fecha>.jsonl.
{
set -uo pipefail
cd "$(dirname "$0")/.."
ROOT=$PWD
PORT=7286
ADMIN=postgres://rabbit:rabbit@127.0.0.1:7339
KEY=0123456789abcdef0123456789abcdef
BIN=$ROOT/target/release/rabbit-tracer
OUT=${OUT:-$ROOT/compat/results/compat-$(date +%F).jsonl}
WORK=${WORK:-$(mktemp -d)}
PY=$ROOT/compat/sdk/python/.venv-3.0.2/bin/python
mkdir -p "$(dirname "$OUT")"
cargo build -q --release -p rt-server

psql_admin() { docker exec rt-dev-postgres-1 psql -U rabbit -qAt -c "$1"; }

start_server() { # $1 base, $2 log
  RT_DATABASE_URL=$ADMIN/$1 RT_LISTEN=127.0.0.1:$PORT RT_ACCESS_LOG=1 RT_DATA_DIR=$WORK/data-$1 \
    RT_BATCH_WAIT_MS=50 "$BIN" serve >"$2" 2>&1 &
  SERVER=$!
  for _ in $(seq 1 50); do (exec 3<>/dev/tcp/127.0.0.1/$PORT) 2>/dev/null && return; sleep 0.1; done
  echo "rabbit-tracer no arrancó"; cat "$2"; exit 1
}
stop_server() { kill -TERM "$SERVER"; wait "$SERVER" 2>/dev/null || true; }

commands() { # comandos del SDK para una fuente; $2 = main | ratelimit
  local src=$1 mode=$2
  case "$src" in
    node-*) local p=sentry-node-${src#node-}
      if [ "$mode" = ratelimit ]; then echo "cd $ROOT/compat/sdk/node && node scenarios.cjs $p ratelimit"
      else echo "cd $ROOT/compat/sdk/node && node scenarios.cjs $p main; node scenarios.cjs $p uncaught; node scenarios.cjs $p tunnel"; fi ;;
    browser-*|vue-*) local p=sentry-$src
      echo "cd $ROOT/compat/sdk/browser && node scenarios.mjs $p $([ "$mode" = ratelimit ] && echo ratelimit)" ;;
    python-*) local v=${src#python-}
      if [ "$mode" = ratelimit ]; then echo "cd $ROOT/compat/sdk/python && .venv-$v/bin/python scenarios.py ratelimit"
      else echo "cd $ROOT/compat/sdk/python && .venv-$v/bin/python scenarios.py main; .venv-$v/bin/python scenarios.py uncaught"; fi ;;
    custom-store) [ "$mode" = ratelimit ] && echo "" || echo "cd $ROOT/compat/sdk/custom-store && node scenarios.mjs" ;;
  esac
}

run_one() {
  local src=$1 db="compat_${1//[.-]/_}"
  psql_admin "DROP DATABASE IF EXISTS $db WITH (FORCE)"; psql_admin "CREATE DATABASE $db"
  export RT_DATABASE_URL=$ADMIN/$db
  "$BIN" migrate >/dev/null && "$BIN" org create bench Bench >/dev/null && \
    "$BIN" project create bench bench Bench >/dev/null && "$BIN" key create 1 $KEY >/dev/null
  export SENTRY_DSN="http://$KEY@127.0.0.1:$PORT/1" RT_REC_BASE="http://127.0.0.1:$PORT"
  export RT_TUNNEL_URL="http://127.0.0.1:$PORT/api/1/envelope/"
  start_server "$db" "$WORK/$src-server.log"
  bash -c "$(commands "$src" main)" >"$WORK/$src-sdk.log" 2>&1
  sleep 1; stop_server
  local rl=""
  if [ -n "$(commands "$src" ratelimit)" ]; then
    docker exec rt-dev-postgres-1 psql -U rabbit -d "$db" -qc "UPDATE projects SET event_throttle_rate = 100"
    start_server "$db" "$WORK/$src-server-429.log"
    bash -c "$(commands "$src" ratelimit)" >"$WORK/$src-sdk-429.log" 2>&1
    sleep 1; stop_server
    rl="--server-429 $WORK/$src-server-429.log --sdk-429 $WORK/$src-sdk-429.log"
  fi
  $PY -I "$ROOT/compat/tools/verify_compat.py" --source "$src" --db "$db" --corpus "$ROOT/compat/corpus/sdk" \
    --server "$WORK/$src-server.log" --sdk "$WORK/$src-sdk.log" $rl --out "$OUT"
}

ALL=(node-11 node-8 node-7 browser-11 browser-7 vue-11 vue-7 python-3.0.2 python-2.77.0 python-1.45.1)
[ -d compat/sdk/custom-store ] && ALL+=(custom-store)
for s in "${@:-${ALL[@]}}"; do run_one "$s"; done
echo "registros en $WORK"
exit
}
