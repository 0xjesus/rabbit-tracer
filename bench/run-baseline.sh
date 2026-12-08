#!/usr/bin/env bash
# Línea base de un sistema con los perfiles de la fase 0. Uso:
#   bench/run-baseline.sh glitchtip-6.2.6 [salida.jsonl]
#   bench/run-baseline.sh rustrak-0.38.1  [salida.jsonl]      (SQLite)
#   bench/run-baseline.sh rustrak-pg-0.38.1 [salida.jsonl]    (Postgres 18 afinado)
# Levanta solo el sistema pedido, lo mide y lo deja detenido. El generador corre fuera de los núcleos del servidor.
# Todo va dentro de un bloque { …; exit; }: bash lo lee completo antes de ejecutarlo, así que editar el archivo a
# media corrida no lo rompe.
# SKIP=n salta los primeros n perfiles (para retomar una corrida interrumpida sin repetir lo ya medido).
{
set -euo pipefail
main() {
cd "$(dirname "$0")/.."
SYS=${1:?sistema}
OUT=${2:-bench/results/baseline-$(date +%F).jsonl}
CPUSET=${RT_CPUSET:-26,27}
GEN_CPUS=${GEN_CPUS:-0-23}
BIN=target/release/rt-bench
cargo build -q --release -p rt-bench
mkdir -p "$(dirname "$OUT")"

case "$SYS" in
  glitchtip-*)
    DIR=bench/baseline/glitchtip; BASE=http://127.0.0.1:7289
    C=(--container app=rt-glitchtip-web-1 --container app=rt-glitchtip-worker-1
       --container db=rt-glitchtip-postgres-1 --container aux=rt-glitchtip-redis-1)
    count_events() { docker exec rt-glitchtip-postgres-1 psql -U postgres -tAc \
      "select (select count(*) from issue_events_issueevent), (select count(*) from issue_events_issue)"; }
    ;;
  rustrak-pg-*)
    DIR=bench/baseline/rustrak; BASE=http://127.0.0.1:7235
    export RUSTRAK_TAG=v0.38.1-postgres COMPOSE_FILE=compose.yml:compose.postgres.yml
    C=(--container app=rt-rustrak-server-1 --container db=rt-rustrak-postgres-1)
    count_events() { echo "n/d"; }
    ;;
  rustrak-*)
    DIR=bench/baseline/rustrak; BASE=http://127.0.0.1:7235
    C=(--container app=rt-rustrak-server-1)
    count_events() { echo "n/d"; }
    ;;
  rabbit-tracer-*)
    # La imagen y el compose de producción (deploy/docker/compose.yml), ya levantados como proyecto rt-e2e (puertos
    # 7286 y 7301). Se fijan a los mismos 2 núcleos que GlitchTip y Rustrak.
    DIR=; BASE=http://127.0.0.1:7286
    C=(--container app=rt-e2e-rabbit-tracer-1 --container db=rt-e2e-rabbit-pg-1)
    docker update --cpuset-cpus "$CPUSET" rt-e2e-rabbit-tracer-1 rt-e2e-rabbit-pg-1 >/dev/null
    PGPW=$(docker inspect rt-e2e-rabbit-pg-1 --format '{{range .Config.Env}}{{println .}}{{end}}' | sed -n 's/^POSTGRES_PASSWORD=//p')
    count_events() { docker exec -e PGPASSWORD="$PGPW" rt-e2e-rabbit-pg-1 psql -h 127.0.0.1 -p 7301 -U rabbit -d rabbit -tAc \
      "select (select count(*) from events), (select count(*) from issues)"; }
    docker exec rt-e2e-rabbit-tracer-1 /rabbit-tracer key create 1 0123456789abcdef0123456789abcdef >/dev/null 2>&1 || true
    ;;
  *) echo "sistema desconocido: $SYS"; exit 1 ;;
esac

if [ -n "$DIR" ]; then
(cd "$DIR" && RT_CPUSET=$CPUSET docker compose up -d --wait >/dev/null 2>&1 || RT_CPUSET=$CPUSET docker compose up -d)
for _ in $(seq 1 90); do
  code=$(curl -s -o /dev/null -w '%{http_code}' -m 2 "$BASE/api/0/" || true)
  case "$code" in 000|502|503) sleep 2 ;; *) break ;; esac
done
[ -f "$DIR/seed.py" ] && docker compose -f "$DIR/compose.yml" exec -T web ./manage.py shell < "$DIR/seed.py" | tail -1
fi

STEP=0
run() { STEP=$((STEP + 1)); if [ "$STEP" -le "${SKIP:-0}" ]; then echo "== (saltado) $*"; return; fi
  echo "== $SYS $* (eventos guardados antes: $(count_events))"; taskset -c "$GEN_CPUS" "$BIN" run --base "$BASE" --label "$SYS" "${C[@]}" --out "$OUT" "$@" > /dev/null; echo "   después: $(count_events)"; }
run --profile idle --seconds 120 --settle 30
# Semilla distinta por perfil: con la misma, dos perfiles repiten event_id y el servidor los descarta como duplicados.
run --profile small --seed 1 --settle 10
run --profile prodmix --seed 2 --count 10000 --concurrency 100 --settle 10
run --profile prodmix --seed 3 --rate 200 --seconds 60 --concurrency 200 --settle 10
run --profile burst --seed 4 --count 20000 --concurrency 100 --settle 10
run --profile idle --seconds 120 --settle 30
[ -n "$DIR" ] && (cd "$DIR" && docker compose stop >/dev/null 2>&1)
echo "listo: $OUT"
}
main "$@"
exit
}
