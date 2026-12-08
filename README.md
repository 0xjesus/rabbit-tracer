# rabbit-tracer

A small, self-hosted error tracker written in Rust. It speaks the Sentry ingestion protocol, so the official Sentry
SDKs work with it unchanged, and it is a drop-in replacement for [GlitchTip](https://glitchtip.com) 6.2: same DSNs,
same grouping, same REST API and MCP server, and an importer that moves a GlitchTip database over with its users,
tokens, issues and events.

It runs as one static binary plus PostgreSQL, sized for a small server: the Docker image is about 12 MB and the
server is tuned to stay within a few hundred megabytes of RAM together with its database.

## Why

GlitchTip is a good open-source Sentry alternative, but its stack (Django web, worker, Redis, PostgreSQL) needs several
hundred megabytes of memory even when idle. rabbit-tracer keeps GlitchTip's behaviour, verified against a real GlitchTip
with differential tests, and drops the weight.

## Status

Usable and in production use for a small team. Implemented:

- **Ingestion**: `envelope`, `store`, `security` (CSP) and `minidump` endpoints; gzip, deflate, brotli and zstd bodies;
  rate limits, 429 back-pressure, duplicate suppression, a disk spool when PostgreSQL is down.
- **Grouping** (`gt1`): titles, culprits, metadata, tags, user-agent parsing and hashes identical to GlitchTip 6.2.6
  on a corpus of 270 events and 30,540 user agents.
- **API and MCP**: GlitchTip's `/api/0/` for organizations, projects, keys, teams, issues and events, plus its MCP
  server (17 tools) with token or OAuth 2.1 access.
- **Web interface**: server-rendered (no SPA): issue list and search, issue detail with stack, breadcrumbs, tags and
  grouping reason, resolve/ignore/merge/delete, projects, keys, members, teams, ingestion stats, API tokens and TOTP
  two-factor login.
- **Alerts**: new issue, regression and spike rules, delivered by webhook (Slack-compatible) or e-mail, with retries.
- **Operations**: consistent backups and restore, retention by weekly partitions, `/metrics` (Prometheus), `/readyz`,
  `doctor` self-check, a mirror mode that forwards ingestion to another server during a migration.

Not yet: releases and source maps (`sentry-cli`), uptime monitors, performance/transactions UI, the final visual
design of the web interface.

## Compatibility

Tested by recording what real SDKs send and replaying it (see `compat/` and `docs/COMPATIBILIDAD.md`):

| SDK | Versions |
|---|---|
| `@sentry/node` | 11.23.0, 8.55.2, 7.120.4 |
| `@sentry/browser`, `@sentry/vue` | 11.23.0, 7.120.4 |
| `sentry-sdk` (Python) | 3.0.2, 2.77.0, 1.45.1 |

## Running it

With Docker:

```bash
docker build -t rabbit-tracer:latest .
cp deploy/docker/.env.example deploy/docker/.env     # set RT_PG_PASSWORD and RT_PUBLIC_URL
docker compose -p rabbit -f deploy/docker/compose.yml --env-file deploy/docker/.env up -d --wait

R="docker exec -i rabbit-rabbit-tracer-1 /rabbit-tracer"
$R org create acme Acme
$R project create acme web Web node                  # prints the project id
$R key create 1                                      # prints the key; DSN: https://<key>@<host>/1
RT_PASSWORD='choose-one' $R user create ana@example.com Ana --superuser
$R member add acme ana@example.com owner
```

Put a reverse proxy with TLS in front of it (an nginx example is in `docs/OPERACION.md`). Without Docker there is a
hardened systemd unit in `deploy/rabbit-tracer.service`.

Coming from GlitchTip: `rabbit-tracer import-glitchtip --source <postgres url>` copies everything, can be repeated,
and `rabbit-tracer compare-glitchtip` checks both databases match. See `docs/MIGRACION.md`.

## Development

Requires Rust (pinned in `rust-toolchain.toml`) and Docker for the test database.

```bash
docker compose -f deploy/dev/compose.yml up -d       # PostgreSQL 18 on 127.0.0.1:7339
cargo test --workspace                               # RT_TEST_DATABASE_URL overrides the test database
cargo clippy --workspace --all-targets -- -D warnings
cargo deny check
```

Layout:

| Path | What |
|---|---|
| `crates/rt-protocol` | Envelope framing, decompression, auth, event normalization |
| `crates/rt-grouping` | Grouping engine and user-agent parser |
| `crates/rt-store` | PostgreSQL schema, ingestion writes, queries, backups |
| `crates/rt-server` | HTTP server: ingestion, API, MCP, OAuth, web UI, alerts |
| `crates/rt-migrate` | GlitchTip importer and comparer |
| `bench/` | Load generator (`rt-bench`) and benchmark scripts |
| `compat/` | Recorded SDK traffic and differential tests against GlitchTip |
| `fuzz/` | Fuzz targets for the parsers |

Most documentation and code comments are in Spanish. `docs/DISENO.md` summarizes the design (architecture, decisions,
intentional differences from GlitchTip, phases); code comments that cite "PLAN" sections refer to it.
`docs/referencia/` holds detailed studies of GlitchTip's source code (with file:line citations) that the implementation
follows.

## License

MIT, see `LICENSE`. Code and data ported from GlitchTip (MIT), Sentry (BSD-3-Clause, 2019), uap-core and uap-python
(Apache-2.0) and others are listed with their licenses in `NOTICE.md`. rabbit-tracer is not affiliated with Sentry or
GlitchTip.

## En español

rabbit-tracer es un rastreador de errores propio, en Rust, compatible con los SDK de Sentry y con GlitchTip 6.2 (mismos
DSN, misma agrupación, misma API y MCP). Corre como un binario más PostgreSQL en un servidor chico. El diseño está en `docs/DISENO.md`. La documentación de
operación (`docs/OPERACION.md`), migración (`docs/MIGRACION.md`) y compatibilidad (`docs/COMPATIBILIDAD.md`) está en
español. Para reportar una vulnerabilidad, ver `SECURITY.md`.
