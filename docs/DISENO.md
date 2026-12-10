# Diseño de rabbit-tracer

Resumen público del plan de diseño. Los comentarios del código citan secciones de ese plan («PLAN 3.13», «PLAN fase 5»,
«D-05») y del registro de trabajo por fase («BITACORA, fase 2»); este documento recoge lo que esas citas necesitan para
entenderse.

## Arquitectura (PLAN 3.1)

```
                    ┌─────────────────────────── rabbit-tracer (un proceso) ───────────────────────────┐
 SDK de Sentry ───▶ │ ingesta HTTP ──▶ cola en memoria ──▶ procesador por lotes ──┐                     │
                    │ (auth, límites,   (acotada, con       (normaliza, agrupa)    │                     │
                    │  descompresión)    contrapresión)                            ▼                     │
 navegador ───────▶ │ interfaz web (HTML + htmx) ───────────────────────────▶ PostgreSQL ◀── tareas      │
 agente (MCP) ────▶ │ /mcp (17 herramientas) ───────────────────────────────▶             (alertas,      │
 clientes REST ───▶ │ /api/0/ (subconjunto compatible) ─────────────────────▶              retención)    │
                    └──────────────────────────────────────────────────────────────────────────────────┘
```

Un solo proceso con un runtime de tokio de 2 hilos de trabajo. El único servicio externo es PostgreSQL.

## Decisiones (PLAN 3.2)

- **D-01. Un proceso, sin Redis ni worker aparte.** La cola de ingesta vive en memoria y las tareas durables en una
  tabla de Postgres.
- **D-02. PostgreSQL, no SQLite.** Mismo motor que GlitchTip: la búsqueda de texto (`tsvector` en inglés) da los
  mismos resultados, la migración es de Postgres a Postgres y la retención borra particiones enteras. Cuesta unos 60 a
  100 MB de memoria afinado.
- **D-03. Esquema propio.** Una tabla `issues`, eventos en particiones semanales, sin sub-particiones por hash. El
  migrador traduce desde el esquema de GlitchTip.
- **D-04. Interfaz renderizada en el servidor (Askama + htmx).** Plantillas compiladas en el binario, sin Node ni paso
  de build; se prueba con peticiones HTTP normales.
- **D-05. Dos motores de agrupación.** `gt1` reproduce a GlitchTip byte a byte, para que los hashes migrados sigan
  casando. `rt2` es el motor nuevo (fase 6). Cada proyecto elige.
- **D-06. Compatibilidad del MCP por perfil.** El perfil por defecto reproduce las 17 herramientas de GlitchTip 6.2
  con su salida exacta; las herramientas nuevas llevan nombres nuevos.
- **D-07. IA fuera del servidor por defecto.** El análisis lo hace el agente del usuario leyendo por MCP; el servidor
  no llama a modelos salvo que se configure un proveedor.
- **D-08. Parser de envelopes propio.** Tolerante a tipos de ítem desconocidos y probado con fuzzing (`fuzz/`).

## Agrupación `gt1` (PLAN 3.6)

Título de la última excepción truncado a 100 caracteres, culprit desde `transaction` o desde el último frame `in_app`,
`md5(título + culprit + tipo)`, fingerprint del cliente concatenado sin separador y solo `{{ default }}`, con las
normalizaciones previas que afectan al hash (`docs/referencia/A-ingesta-agrupacion.md`, sección 11). Se valida con
una prueba diferencial contra GlitchTip 6.2.6 (`crates/rt-grouping/tests/gt1_differential.rs`).

## Almacenamiento (PLAN 3.7)

- Se conservan los ids numéricos de organización, proyecto e issue de GlitchTip (van en los DSN, las URL y el MCP),
  y el `short_id` y el contador por proyecto de las issues migradas.
- Eventos en particiones semanales creadas por la propia app, con 4 semanas de adelanto; la retención borra
  particiones enteras. `data` jsonb con compresión `lz4`.
- Búsqueda de issues con `tsvector` en inglés (el mismo texto que arma GlitchTip) más trigramas.
- Tokens de API guardados como sha256 más un prefijo para reconocerlos; los migrados se hashean al importar.
- Postgres afinado para poca memoria (ver `deploy/docker/compose.yml`): `shared_buffers=32MB`, `max_connections=20`,
  `work_mem=4MB`, y sin lo que este uso no necesita: lanzador de replicación lógica
  (`max_logical_replication_workers=0`), JIT (`jit=off`), los tres procesos de E/S de Postgres 18
  (`io_method=sync`), replicación (`wal_level=minimal`, `max_wal_senders=0`, `max_replication_slots=0`) y más de un
  trabajador de autovacuum (`autovacuum_max_workers=1`). En reposo quedan 5 procesos en lugar de 8. La app usa un
  pool de hasta 8 conexiones y cierra las que llevan 5 minutos sin uso (`RT_DB_IDLE_S`): en reposo queda una.

## Divergencias intencionales respecto a GlitchTip 6.2.6 (PLAN 3.13)

Todo lo demás se replica. Cada diferencia tiene una prueba.

| # | GlitchTip 6.2.6 | rabbit-tracer |
|---|---|---|
| 1 | Un ítem desconocido corta el resto del envelope | Se salta y se sigue |
| 2 | No acepta el DSN de la cabecera del envelope | Lo acepta (modo túnel), como 7.0 |
| 3 | Exige barra final | Acepta con y sin barra |
| 4 | Una llave desactivada o un proyecto borrado siguen ingiriendo | Se rechazan |
| 5 | Deduplicación global de 5 minutos | Por proyecto, y además índice único |
| 6 | El throttle se muestrea dos veces | Una vez |
| 7 | No emite `X-Sentry-Rate-Limits` | Lo emite junto a `Retry-After` |
| 8 | Descarta sesiones, client reports, adjuntos, check-ins y spans | Los cuenta y, por fases, los procesa |
| 9 | Un frame `webpack:` remapeado tumba el lote | Un fallo de simbolización nunca tumba el lote |
| 10 | Cada issue alerta una sola vez por regla | Vuelve a alertar por regresión y por escalada |
| 11 | Webhooks sin reintentos ni lectura del status | Reintentos y registro de entregas |
| 12 | Tokens de API en claro | Hasheados |
| 13 | `list_issues` del MCP sin orden por defecto | Ordena por `-last_seen` |
| 14 | Store responde `{"event_id", "task_id"}` | Responde `{"id", "event_id"}` |

Las del MCP y su OAuth (registradas en la fase 2) están en la cabecera de `crates/rt-server/src/mcp/mod.rs` y de
`crates/rt-server/src/oauth.rs`.

## Pruebas (PLAN 6)

- **Diferenciales (6.2).** GlitchTip 6.2.6 local en Docker (`bench/baseline/glitchtip/`) como referencia: respuestas
  de ingesta, agrupación (`compat/diff/`), MCP (`compat/mcp/`) y REST (`compat/rest/`). Los esperados se guardan en el
  repo para que las pruebas corran sin GlitchTip.
- **SDK reales (6.3).** `@sentry/node`, `@sentry/browser`, `@sentry/vue` y `sentry-sdk` de Python, instalados con su
  gestor de paquetes (`compat/sdk/`). Resultado en `docs/COMPATIBILIDAD.md`.

## Fases (PLAN 8)

| Fase | Contenido |
|---|---|
| 0 | Cimientos, arnés de benchmark y línea base de GlitchTip |
| 1 | Ingesta y agrupación compatibles |
| 2 | Cuentas, permisos, API REST mínima y MCP |
| 3 | Migrador desde GlitchTip (`docs/MIGRACION.md`) |
| 4 | Interfaz web |
| 5 | Empaquetado y operación: imagen, respaldo, salud, métricas, alertas mínimas, modo espejo (`docs/OPERACION.md`) |
| 6 | Agrupación `rt2`, estados, filtros y alertas completas |
| 7 | Releases, deploys y sourcemaps |
| 8 | Uptime, crons y página de estado |
| 9 | Performance, logs, salud de releases, adjuntos y feedback |
| 10 | Agentes, IA opcional y pulido |

Las fases 0 a 5 están hechas; las demás están pendientes.
