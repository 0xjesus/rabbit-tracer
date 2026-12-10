# Avisos de terceros

rabbit-tracer porta comportamiento, consultas y datos de prueba de proyectos con licencia permisiva. Cada port se
anota en la tabla de abajo con su origen. `LICENSE` (MIT) cubre el código de rabbit-tracer; las partes portadas
conservan la licencia de su origen, cuyos textos están en `licenses/`. No se usa el nombre ni el logo de GlitchTip ni de Sentry.

Fuentes prohibidas (no se copia código de ellas): `getsentry/sentry` actual, Relay, Symbolicator y `sentry-cli`
actuales (FSL), Bugsink (PolyForm Shield) y Rustrak (AGPL-3.0). Ver `docs/referencia/D-competidores-protocolo-licencias.md`, sección 5.

## Registro de ports

| Fecha | Qué se portó o copió | Origen | Licencia | Dónde quedó |
|---|---|---|---|---|
| 2026-12-06 | Fixtures de paridad de ingesta y eventos de prueba (datos, no código) | GlitchTip backend v6.2.6, `apps/event_ingest/tests/parity_fixtures/` y `events/test_data/` | MIT | `compat/corpus/glitchtip/` |
| 2026-12-06 | Diseño del perfil de carga `prodmix` (proporciones, tamaños log-normales, umbral de gzip, tipos de error, `junk` y `oversized`); reescrito en Rust | GlitchTip backend v6.2.6, `benchmarks/bench_ingest_ab.py` | MIT | `bench/rt-bench/src/load.rs` |
| 2026-12-07 | `is_global` y `anonymize` de IP (reglas IANA) y sus casos de prueba; reescritos | glitchtip-rust 0.12.0, `crates/gt-ingest` | MIT | `crates/rt-protocol/src/ip.rs` |
| 2026-12-07 | Función SQL `append_and_limit_tsvector` y armado del texto de búsqueda (`get_search_vector`); la función SQL se copió, el armado se reescribió | GlitchTip backend v6.2.6, migraciones de `issue_events` y `apps/event_ingest/process_event.py` | MIT | `crates/rt-store/migrations/0001_ingesta.sql`, `crates/rt-grouping/src/lib.rs` |
| 2026-12-07 | Reglas de regresión, contador de `short_id`, conversión de CSP, `user_report` y `feedback`, cuerpos de error de ingesta; reescrito | GlitchTip backend v6.2.6, `apps/event_ingest/{process_event,views,schema,tasks}.py` | MIT | `crates/rt-store/src/{ingest,user_reports}.rs`, `crates/rt-server/src/{http,process}.rs` |
| 2026-12-07 | Semántica de extracción de la llave, framing tolerante, tope de descompresión y ventana de zstd; reescrito, no copiado | glitchtip-rust 0.12.0, `crates/gt-ingest/src/auth.rs` y `crates/gt-envelope/src/lib.rs` | MIT | `crates/rt-protocol/src/{auth,envelope}.rs` |
| 2026-12-07 | Normalización del evento (esquema de ingesta, coerciones laxas, `formatted` de mensajes) y motor de agrupación `gt1`: título, culprit, metadata, hash, contextos y tags; reescrito en Rust | GlitchTip backend v6.2.6: `apps/event_ingest/{schema,utils,process_event}.py`, `apps/shared/schema/*`; `sentry/eventtypes/error.py`, `sentry/culprit.py`, `sentry/stacktraces/processing.py` (parte BSD-3 de 2019) | MIT y BSD-3 | `crates/rt-protocol/src/{event,py}.rs`, `crates/rt-grouping/src/lib.rs` |
| 2026-12-07 | Reglas de User-Agent (datos), exportadas sin cambios a JSON | uap-core vía `ua-parser-builtins` 202603 | Apache-2.0 (`licenses/uap-core-LICENSE`) | `crates/rt-grouping/data/uap-202603.json` |
| 2026-12-07 | Semántica de la API heredada `user_agent_parser` (reemplazos, `lastindex`, `MultiReplace`); reescrita | uap-python (`ua-parser` 1.0.2) | Apache-2.0 (`licenses/uap-python-LICENSE`) | `crates/rt-grouping/src/ua.rs` |
| 2026-12-07 | Armado de `family` y `version_string` (partes numéricas a entero); reescrito | python-user-agents 2.2.0 | MIT (`licenses/python-user-agents-LICENSE.txt`) | `crates/rt-grouping/src/ua.rs` |
| 2026-12-07 | Cadenas de User-Agent de prueba (datos) para la prueba diferencial | uap-core `tests/` y `test_resources/` | Apache-2.0 | `compat/diff/ua-glitchtip-6.2.6.json.gz` |
| 2026-12-07 | Volcado del evento guardado (`model_dump` de pydantic con sus exclusiones, `report_error_on_fail`, contextos estrictos, `hydrate_stacktrace`, formato de fechas); reescrito | GlitchTip backend v6.2.6, `apps/event_ingest/{schema,process_event}.py`, `apps/shared/schema/*` | MIT | `crates/rt-protocol/src/{dump,event,header}.rs` |
| 2026-12-07 | Servidor MCP: nombres, descripciones y esquemas de las 17 herramientas (texto copiado), serializadores, `base32_encode`, `get_entries` y textos de error; reescrito salvo el texto de las herramientas | GlitchTip backend v6.2.6, `apps/mcp/*`, `apps/issue_events/{utils,models}.py` | MIT | `crates/rt-server/src/mcp/{tools.json,tools.rs,mod.rs}` |
| 2026-12-07 | `get_context` de los frames | `sentry/interfaces/stacktrace.py` incluido en GlitchTip (parte BSD-3 de 2019) | BSD-3 | `crates/rt-server/src/mcp/tools.rs` |
| 2026-12-07 | API REST `/api/0/`: esquemas de organizaciones, proyectos, llaves, issues y eventos, filtros de la lista de issues, cabecera `Link`, `X-Hits` y errores de validación; reescrito | GlitchTip backend v6.2.6, `apps/{organizations_ext,projects,teams,issue_events}/`, `glitchtip/api/pagination.py` | MIT | `crates/rt-server/src/api/{mod,serialize}.rs` |
| 2026-12-07 | Paginación por cursor (`Cursor`, `next_link`, `previous_link`, codificación del cursor); reescrita | django-ninja-cursor-pagination 0.1.0 | Apache-2.0 (`licenses/django-ninja-cursor-pagination-LICENSE`) | `crates/rt-server/src/api/page.rs` |
| 2026-12-07 | OAuth 2.1 del MCP: metadatos, registro dinámico, authorize, token (PKCE S256, refresco con rotación), revocación, autenticación del cliente y textos de error; reescrito | MCP Python SDK 1.27.0 (`mcp/server/auth/*`) y GlitchTip backend v6.2.6 (`apps/oauth/*`) | MIT (`licenses/mcp-python-sdk-LICENSE`) | `crates/rt-server/src/oauth.rs` |

## GlitchTip

Origen: https://gitlab.com/glitchtip/glitchtip-backend (v6.2.6) y https://gitlab.com/glitchtip/glitchtip-rust.

```
MIT License

Copyright (c) 2019 GlitchTip

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.

```

## Sentry (BSD-3, 2019)

Incluido en GlitchTip como `sentry/`. Aplica a cualquier comportamiento portado desde ese directorio o desde el commit
BSD de noviembre de 2019 de `getsentry/sentry`.

```
Copyright (c) 2019 Sentry (https://sentry.io) and individual contributors.
All rights reserved.

Redistribution and use in source and binary forms, with or without modification, are permitted provided that the following conditions are met:

    1. Redistributions of source code must retain the above copyright notice, this list of conditions and the following disclaimer.

    2. Redistributions in binary form must reproduce the above copyright notice, this list of conditions and the following disclaimer in the documentation and/or other materials provided with the distribution.

    3. Neither the name Sentry nor the names of its contributors may be used to endorse or promote products derived from this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.```

## SDK de Sentry (MIT)

Los formatos de cable se leen de los SDK oficiales (`getsentry/sentry-javascript`, `getsentry/sentry-python`,
`getsentry/sentry-dart`), con licencia MIT. Los SDK se instalan como dependencias de prueba en `compat/`; no se
incluyen en el binario.

## uap-core, uap-python y python-user-agents

Las reglas de `crates/rt-grouping/data/uap-202603.json` son de uap-core (Copyright 2009 Google Inc., Apache-2.0); el
parser sigue la semántica de uap-python (Apache-2.0) y de python-user-agents (Copyright 2013 Selwin Ong, MIT). Los
textos completos de las licencias están en `licenses/`. Cambio hecho a las reglas: ninguno (solo el formato, de
Python a JSON).
| 2026-12-07 | Semántica de borrar y fusionar issues (borrado con sus eventos; fusión: las de origen quedan borradas y sus hashes pasan al destino); reescrita, con la diferencia de mover todos los eventos | GlitchTip backend v6.2.6, `apps/issue_events/{tasks,api/issues}.py` | MIT | `crates/rt-store/src/queries.rs` |
