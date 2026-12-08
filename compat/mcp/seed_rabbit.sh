#!/usr/bin/env bash
# Siembra una base de rabbit-tracer igual a la de seed_glitchtip.py (mismos slugs, llaves, usuarios y tokens).
# Uso: compat/mcp/seed_rabbit.sh <base>   (en el Postgres de desarrollo, puerto 7339)
set -euo pipefail
cd "$(dirname "$0")/../.."
DB=${1:-mcp}
docker exec rt-dev-postgres-1 psql -U rabbit -qAt -c "DROP DATABASE IF EXISTS $DB WITH (FORCE)" -c "CREATE DATABASE $DB" 2>/dev/null
export RT_DATABASE_URL=postgres://rabbit:rabbit@127.0.0.1:7339/$DB
B=target/release/rabbit-tracer
$B migrate >/dev/null
$B org create bench bench >/dev/null
$B project create bench bench bench python >/dev/null
$B project create bench web-nandu "Web Ñandú 🚀" javascript >/dev/null
$B org create otra Otra >/dev/null
$B project create otra secreto Secreto node >/dev/null
$B key create 1 0123456789abcdef0123456789abcdef >/dev/null
$B key create 2 11111111111111111111111111111111 >/dev/null
$B key create 3 22222222222222222222222222222222 >/dev/null
RT_PASSWORD=bench-pass-local $B user create bench@example.com --superuser >/dev/null
RT_PASSWORD=otra-pass-local $B user create otra@example.com >/dev/null
$B member add bench bench@example.com owner >/dev/null
$B member add otra otra@example.com owner >/dev/null
$B token create bench@example.com bench all "$(printf 'b%.0s' $(seq 64))" >/dev/null
$B token create bench@example.com dddd org:read "$(printf 'd%.0s' $(seq 64))" >/dev/null
$B token create otra@example.com cccc all "$(printf 'c%.0s' $(seq 64))" >/dev/null
# Equipo «bench» con los dos proyectos de bench y su dueño, como el seed de GlitchTip (no hay comando para equipos).
docker exec rt-dev-postgres-1 psql -U rabbit -d "$DB" -qAt -v ON_ERROR_STOP=1 -c "
  INSERT INTO teams (organization_id, slug) SELECT id, 'bench' FROM organizations WHERE slug = 'bench';
  INSERT INTO team_members (team_id, organization_user_id)
    SELECT t.id, m.id FROM teams t JOIN organization_users m ON m.organization_id = t.organization_id
    JOIN users u ON u.id = m.user_id WHERE t.slug = 'bench' AND u.email = 'bench@example.com';
  INSERT INTO team_projects (team_id, project_id)
    SELECT t.id, p.id FROM teams t JOIN projects p ON p.organization_id = t.organization_id WHERE t.slug = 'bench';" >/dev/null
echo "sembrada $DB"
