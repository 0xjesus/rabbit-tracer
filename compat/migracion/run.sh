#!/usr/bin/env bash
# Criterios de la fase 3 (PLAN 8) sobre el GlitchTip local (bench/baseline/glitchtip, Postgres en 127.0.0.1:7338):
#  1. import-glitchtip a una base vacía y compare-glitchtip con 0 diferencias;
#  2. segunda pasada sin cambios: 0 filas nuevas; con eventos nuevos en el origen: llegan solo esos;
#  3. el usuario migrado entra con su contraseña de GlitchTip y su token sirve en /api/0/ y /mcp;
#  4. un evento nuevo con un hash que ya existía cae en la issue migrada.
# El origen se lee con el rol `rt_lector` (solo SELECT) que crea este script en la base local de GlitchTip.
# Uso: compat/migracion/run.sh [directorio de salida]
{
set -uo pipefail
cd "$(dirname "$0")/../.."
OUT=${1:-$(mktemp -d)}
mkdir -p "$OUT"
GT=bench/baseline/glitchtip
fail() { echo "FALLA: $*"; exit 1; }
taskset -c 0-23 cargo build -q -j 4 --release -p rt-server || exit 1
B=target/release/rabbit-tracer
for p in $(pgrep -x rabbit-tracer); do kill -TERM "$p"; done
while pgrep -x rabbit-tracer >/dev/null; do sleep 0.1; done

# Rol de solo lectura en el origen.
(cd $GT && docker compose exec -T postgres psql -U postgres -qAt -v ON_ERROR_STOP=1 -c "
  DO \$\$ BEGIN IF NOT EXISTS (SELECT FROM pg_roles WHERE rolname = 'rt_lector') THEN
    CREATE ROLE rt_lector LOGIN PASSWORD 'rt-lector-local'; END IF; END \$\$;
  GRANT SELECT ON ALL TABLES IN SCHEMA public TO rt_lector;") >/dev/null || fail "rol de lectura"
SRC=postgres://rt_lector:rt-lector-local@127.0.0.1:7338/postgres
# Un comentario en una issue del origen (la API de GlitchTip), para que la tabla de comentarios tenga datos.
python3 -I - <<'PY' || fail "comentario en GlitchTip"
import json, urllib.request
H = {"Authorization": "Bearer " + "b" * 64, "Content-Type": "application/json"}
issues = json.load(urllib.request.urlopen(urllib.request.Request(
    "http://127.0.0.1:7289/api/0/organizations/bench/issues/?limit=1", headers=H)))
i = issues[0]["id"]
have = json.load(urllib.request.urlopen(urllib.request.Request(f"http://127.0.0.1:7289/api/0/issues/{i}/comments/", headers=H)))
if not have:
    body = json.dumps({"data": {"text": "Revisado en la migración: es el pago con tarjeta vencida."}}).encode()
    urllib.request.urlopen(urllib.request.Request(f"http://127.0.0.1:7289/api/0/issues/{i}/comments/", data=body, headers=H))
print("comentario en la issue", i)
PY

# Un usuario con segundo factor en el origen (allauth): TOTP y códigos de recuperación con el primero ya gastado.
(cd $GT && docker compose exec -T postgres psql -U postgres -qAt -v ON_ERROR_STOP=1 -c "
  INSERT INTO users_user (password, is_superuser, email, is_staff, is_active, created, subscribe_by_default, name, options)
  SELECT password, false, 'dospasos@example.com', false, true, now(), false, 'Dos pasos', '{}' FROM users_user
  WHERE email = 'bench@example.com' AND NOT EXISTS (SELECT FROM users_user WHERE email = 'dospasos@example.com');
  INSERT INTO mfa_authenticator (type, data, user_id, created_at)
  SELECT t, d::jsonb, (SELECT id FROM users_user WHERE email = 'dospasos@example.com'), now() FROM (VALUES
    ('totp', '{\"secret\": \"JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP\"}'),
    ('recovery_codes', '{\"seed\": \"$(printf '0123456789abcdef%.0s' 1 2 3 4 5)\", \"used_mask\": 1}')) v(t, d)
  ON CONFLICT DO NOTHING;") >/dev/null || fail "usuario con TOTP en GlitchTip"

docker exec rt-dev-postgres-1 psql -U rabbit -qAt -c "DROP DATABASE IF EXISTS migracion WITH (FORCE)" -c "CREATE DATABASE migracion" >/dev/null
export RT_DATABASE_URL=postgres://rabbit:rabbit@127.0.0.1:7339/migracion
$B migrate >/dev/null || fail "migrate"

echo "== 1. importación y comparación"
/usr/bin/time -f "importación: %e s, RSS máx %M KB" $B import-glitchtip --source "$SRC" | tee "$OUT/import-1.txt" || fail "import 1"
$B compare-glitchtip --source "$SRC" | tee "$OUT/compare-1.txt"; [ "${PIPESTATUS[0]}" = 0 ] || fail "compare 1"

echo "== 2. segunda pasada sin cambios"
$B import-glitchtip --source "$SRC" | tee "$OUT/import-2.txt" || fail "import 2"
grep -q '^total: 0 nuevas, 0 actualizadas$' "$OUT/import-2.txt" || fail "la segunda pasada trajo filas"

echo "== 2b. eventos nuevos en el origen"
python3 -I compat/migracion/nuevos.py --base http://127.0.0.1:7289 --wait-db "$GT" | tee "$OUT/nuevos.txt" || fail "eventos nuevos"
$B import-glitchtip --source "$SRC" | tee "$OUT/import-3.txt" || fail "import 3"
grep -q '^events: 3 nuevas' "$OUT/import-3.txt" || fail "no llegaron exactamente los 3 eventos nuevos"
$B compare-glitchtip --source "$SRC" > "$OUT/compare-3.txt"; s=$?; tail -3 "$OUT/compare-3.txt"; [ $s = 0 ] || fail "compare 3"

echo "== 3. inicio de sesión y token migrados"
(RT_DATA_DIR=$OUT/data RT_BATCH_WAIT_MS=50 setsid $B serve >"$OUT/server.log" 2>&1 &)
# Al salir (bien o con falla), se detiene el servidor de prueba.
trap 'for p in $(pgrep -x rabbit-tracer); do kill -TERM "$p"; done' EXIT
for _ in $(seq 1 50); do (exec 3<>/dev/tcp/127.0.0.1/7286) 2>/dev/null && break; sleep 0.1; done
python3 -I compat/migracion/acceso.py --base http://127.0.0.1:7286 || fail "acceso"
python3 -I compat/migracion/dospasos.py --base http://127.0.0.1:7286 || fail "segundo factor migrado"

echo "== 4. evento con hash ya existente"
python3 -I compat/migracion/mismo_hash.py --base http://127.0.0.1:7286 || fail "mismo hash"
echo "TODO EN VERDE ($OUT)"
}
