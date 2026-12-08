#!/usr/bin/env bash
# Graba en compat/corpus/sdk/<fuente>/ lo que manda un SDK real. Uso:
#   compat/record.sh <fuente> <comando...>
# El comando recibe SENTRY_DSN apuntando al grabador (puerto 7361, rec.rabbit-tracer.localhost en devhost).
set -euo pipefail
cd "$(dirname "$0")/.."
SRC=${1:?fuente}; shift
PORT=${REC_PORT:-7361}
OUT=compat/corpus/sdk/$SRC
rm -rf "$OUT"
cargo build -q --release -p rt-bench
target/release/rt-bench record --listen 127.0.0.1:$PORT --out "$OUT" --source "$SRC" 2>/dev/null &
REC=$!
trap 'kill $REC 2>/dev/null || true' EXIT
for _ in $(seq 1 50); do (exec 3<>/dev/tcp/127.0.0.1/$PORT) 2>/dev/null && break; sleep 0.1; done
export SENTRY_DSN="http://0123456789abcdef0123456789abcdef@127.0.0.1:$PORT/1"
export RT_REC_BASE="http://127.0.0.1:$PORT"
"$@" || echo "(el comando terminó con error; es esperado en los escenarios de excepción no capturada)"
sleep 1
echo "$SRC: $(ls "$OUT" | wc -l) peticiones grabadas en $OUT"
