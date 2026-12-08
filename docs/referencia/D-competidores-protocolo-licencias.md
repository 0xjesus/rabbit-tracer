# D. Competidores de GlitchTip y qué copiar en rabbit-tracer

Fecha de la investigación: 6 de diciembre de 2026.

## Resumen

- **Ya existen clones en Rust.** Rustrak (AGPL-3.0, 2,106 estrellas, SQLite, un proceso) y Telebugs 2.0 (299 USD de pago único, reescrito de Rails a Rust, SQLite, 192 MiB medidos) cubren buena parte de lo que se quiere construir. Conviene probarlos antes de escribir código.
- **GlitchTip 7.0 tira datos que los SDK ya mandan.** Acepta y descarta `session`, `sessions`, `client_report`, `attachment`, `check_in`, perfiles y replay. De ahí salen las funciones más baratas de agregar: salud de releases, crons por SDK, capturas de Flutter y estadísticas de descartes.
- **El protocolo cambió en 2026.** Los SDK van en JS 11, Python 3 y Flutter 10. Las trazas llegan como ítems `span` v2 y ya no como `transaction`; los logs salen sin opción que activar. El servidor debe responder exactamente `200` con un cuerpo JSON, y saltarse los ítems que no conoce sin rechazar el envelope. La versión de protocolo sigue siendo 7.
- **Licencias.** `symbolic`, `sourcemap`, `sentry-types`, `js-source-scopes`, `rust-minidump`, `proguard` y `ophio` son MIT, BSD-3 o Apache-2.0. Relay, Sentry, Symbolicator y sentry-cli son FSL: uso interno sí, producto que compita no. Cada versión de FSL pasa a Apache-2.0 o MIT a los dos años, así que Relay y Sentry 24.11.1 ya son Apache-2.0. Ningún clon existente depende de Relay.
- **Agrupación.** El algoritmo de Sentry se puede tomar de tres fuentes permisivas: el último commit BSD de noviembre de 2019, el tag 24.11.1, y ophio para los enhancers en Rust.
- **Sentry autoalojado no cabe.** Pide 16 GB de RAM más 16 GB de swap, y no incluye Seer.
- **Las diez primeras funciones a agregar** (sección 6): regresiones y "resuelto en el próximo release", silencio condicional, filtros de entrada, mejor agrupación, crons, salud de releases, MCP con permisos, arreglo delegado a un agente propio, retención por relevancia y deploys con sospechoso.

## 0. Cómo leer este informe

- **Verificado** quiere decir que la página citada se abrió en esta sesión y el dato estaba ahí. La URL va junto al dato o al final de la ficha.
- **Tercero** quiere decir que el dato salió de una página que no es del fabricante.
- **Recordado** quiere decir que no se pudo confirmar hoy. Todo lo recordado está repetido en la sección 7.
- Las fichas de GlitchTip, Sentry y Bugsink las leí yo directamente. Las fichas 2.4 a 2.11, la sección de protocolo y la de licencias las investigaron tres agentes delegados, cada uno con la instrucción de citar la URL de cada dato. De su trabajo comprobé por mi cuenta cuatro cosas: el post y los precios de Telebugs, el README de Rustrak, los precios de Honeybadger y la versión 11.23.0 de `@sentry/browser`; las cuatro coincidieron. El resto de sus páginas no las volví a abrir, así que un error suyo aparecería aquí con el mismo tono que un acierto.
- El buscador estuvo limitado casi toda la sesión (varios motores bloqueados). Casi todo se leyó abriendo directamente las páginas oficiales, y por eso algunos precios que solo se muestran con JavaScript no se pudieron leer.
- Varias páginas de docs.sentry.io y un archivo de GitLab se leyeron con una herramienta que resume la página con un modelo pequeño. Donde pasó, lo indico con "(leído por resumen)".

## 1. Línea base: qué tiene y qué no tiene GlitchTip hoy

GlitchTip va en la versión 7.0, publicada el 9 de noviembre de 2026.

**Lo que tiene (verificado):**

| Área | Estado | Fuente |
| --- | --- | --- |
| Errores, issues, sourcemaps, minidumps, ProGuard, PDB | Sí. La simbolicación se rehízo en 7.0 y ahora cachea cada archivo subido | https://glitchtip.com/blog/2026-11-09-glitchtip-7-0-release |
| Transacciones y spans | Sí. Los spans exigen activar DuckDB | https://glitchtip.com/blog/2026-03-23-glitchtip-6-1-released |
| Logs | Sí, por envelope del SDK y por OTLP (`/v1/logs`) desde 6.2 | https://glitchtip.com/blog/2026-06-22-glitchtip-6-2-released |
| Uptime | Monitores Ping, GET, POST y Heartbeat. Hay status pages (aparecen en la tabla de permisos de 7.0) | https://glitchtip.com/documentation/uptime-monitoring |
| MCP integrado | 17 herramientas, OAuth 2.0 con registro dinámico o token. Desactivado por defecto (`GLITCHTIP_ENABLE_MCP`) | https://glitchtip.com/documentation/mcp |
| Almacenamiento frío | Eventos viejos a Parquet con DuckDB embebido, en disco o S3 | https://glitchtip.com/blog/2026-03-23-glitchtip-6-1-released |
| Alertas | Por frecuencia de errores, filtrables por entorno desde 7.0. Destinos: correo, webhook, Slack (7.0), Feishu (6.2). Teams, ntfy y Zulip desde 6.0.7 según un tercero | https://glitchtip.com/blog/2026-11-09-glitchtip-7-0-release |
| CLI propio | `glitchtip-cli` (beta), reemplazo de `sentry-cli` con licencia MIT | https://glitchtip.com/documentation/error-tracking |
| Botón "copy for AI" | Sí, desde 6.2 | https://glitchtip.com/blog/2026-06-22-glitchtip-6-2-released |
| Túnel del SDK | Aceptado desde 7.0: lee el DSN del envelope | https://glitchtip.com/blog/2026-11-09-glitchtip-7-0-release |

Las 17 herramientas del MCP: `list_organizations`, `list_projects`, `list_issues`, `get_issue`, `get_latest_event`, `get_event`, `update_issue`, `list_transaction_groups`, `get_transaction_group`, `list_transaction_spans`, `list_span_groups`, `detect_n_plus_one`, `get_transaction_trend`, `list_alerts`, `list_monitors`, `list_logs`, `get_log`. La versión 7.0 añade `get_event_detail` y devuelve el evento recortado por defecto para gastar menos tokens.

**Lo que acepta y lo que tira del envelope.** El esquema de ingesta (`apps/event_ingest/schema.py`, rama master, leído por resumen) separa los tipos de ítem en dos listas:

- Procesados: `event`, `transaction`, `user_report`, `feedback`, `log`, `otel_log`, `span`.
- Aceptados y descartados: `session`, `sessions`, `client_report`, `attachment`, `check_in`, `profile`, `profile_chunk`, `replay_event`, `replay_recording`, `replay_video`, `trace_metric`.

Fuente: https://gitlab.com/glitchtip/glitchtip-backend/-/raw/master/apps/event_ingest/schema.py

De esa segunda lista sale la mayor parte de lo que falta: GlitchTip no tiene salud de releases (sesiones), ni crons por check-in del SDK, ni adjuntos, ni replay, ni perfiles, ni usa los client reports.

**Requisitos y stack (verificado):** Django 6 con Granian, PostgreSQL obligatorio (15 o más desde 7.0), Valkey opcional. Recomiendan 512 MB de RAM y dan 256 MB como mínimo en modo todo-en-uno. Un millón de eventos al mes ocupa unos 30 GB de disco. Toda la ingesta corre ya sobre un pipeline en Rust (7.0). Licencia MIT. Fuentes: https://glitchtip.com/documentation/install y https://gitlab.com/glitchtip/glitchtip-backend/-/raw/master/README.md (leído por resumen).

**Precio del servicio alojado (verificado, sin cifras de los planes de pago):** gratis hasta 1,000 eventos al mes con 30 días de retención; el plan Small llega a 100,000 eventos con 90 días. El excedente opcional cuesta 0.17 USD por cada 1,000 eventos. Diez chequeos de uptime o diez logs cuentan como un evento. Fuente: https://glitchtip.com/pricing

**Rumbo declarado:** mover más Python a Rust (envelope y OTLP completos), spans y trazas por OTel, llaves de licencia de soporte, y "nuestra falta general de dashboards está en el radar". Fuentes: posts de 6.1 y 6.2.

## 2. Fichas por producto

### 2.1 Sentry (SaaS y autoalojado)

**Qué es.** La plataforma de referencia: errores, trazas, replay, perfiles, logs, crons, uptime y un agente de IA (Seer).

**Despliegue.** SaaS, y autoalojado con Docker Compose.

**Precio de entrada (verificado, https://sentry.io/pricing/):** Developer gratis para un solo usuario con 30 días de consulta. Team 26 USD al mes y Business 80 USD al mes, con facturación anual. La calculadora de Team incluye 50,000 errores; de 50K a 100K cada error cuesta 0.0003625 USD. Cada plan trae 5 GB de logs (0.50 USD por GB adicional), 1 monitor de uptime y 1 monitor de cron (0.78 USD por monitor adicional).

**Autoalojado (verificado, https://develop.sentry.dev/self-hosted/, actualizado el 9-nov-2026):** mínimo 4 núcleos, 16 GB de RAM más 16 GB de swap y 20 GB de disco; recomiendan 32 GB de RAM. ClickHouse 26.6 o posterior exige CPU x86-64-v3 (AVX2). La página dice que el consumo se queda en el mismo nivel sin importar el tráfico. No incluye Seer ni ninguna función de IA, porque son de código cerrado. No cabe en un servidor de 3.8 GB.

**Funciones distintivas que GlitchTip no tiene:**

- **Seer, Autofix.** Cuatro pasos: análisis de causa raíz, plan de solución, generación de código con vista de diffs, e iteración sobre el PR cuando falla el CI o hay comentarios. Corre solo cuando el issue tiene 10 eventos o más, ocurrió en los últimos 14 días y un modelo le da suficiente "fixability". Se configura hasta dónde llega: parar tras la causa raíz, tras el plan, o tras el borrador del PR. Puede ceder la escritura del código a Claude Code, Cursor o GitHub Copilot. Solo funciona con GitHub.com y GitLab.com. Fuentes: https://docs.sentry.io/product/ai-in-sentry/seer/ y https://docs.sentry.io/product/ai-in-sentry/seer/autofix/ (leído por resumen).
- **Seer Agent** (beta abierta): chat que consulta errores, trazas y logs, y además actúa: archiva issues, crea dashboards, monitores y alertas.
- **Cobro de Seer.** Hasta hoy, 40 USD por contribuidor activo al mes. El 8 de diciembre de 2026 pasa a créditos por uso con una "Seer Wallet" y límite de gasto diario. El mismo día desaparece Seer Code Review. Fuente: https://docs.sentry.io/pricing/quotas/manage-seer-budget/
- **Agrupación con IA.** Cuando la huella normal da un hash nuevo, Sentry calcula un embedding del mensaje y de los frames in-app, lo compara con los embeddings del proyecto y fusiona si la similitud pasa un umbral. Nunca divide issues y no se aplica a huellas totalmente personalizadas. Fuente: https://docs.sentry.io/concepts/data-management/event-grouping/
- **Reglas de huella incorporadas** para errores de carga de chunks y de hidratación. Misma fuente.
- **Prioridad de issues.** Alta, media o baja según el nivel del evento (error y fatal son alta, warning es media). Sube sola cuando el issue escala. Fuente: https://docs.sentry.io/product/issues/issue-priority/
- **Issues que escalan.** Un issue archivado vuelve a la bandeja si su volumen supera un umbral calculado con la semana anterior. La fórmula es pública: el límite es el máximo entre un límite de pico (media ponderada por día de la semana más entre 5 y 8 veces la media, según la desviación) y un límite para issues a ráfagas (máximo horario por un factor entre 2 y 5). Con menos de 7 días de historia, el límite es 10 veces el máximo horario. Fuente: https://docs.sentry.io/product/issues/states-triage/escalating-issues/
- **Suspect commits.** Para cada frame in-app consulta el `blame` de la línea exacta; si el commit más reciente tiene menos de un año, lo marca como sospechoso y sugiere al autor como responsable. Necesita integración con GitHub o GitLab y "code mappings". Fuente: https://docs.sentry.io/product/issues/suspect-commits/
- **Reglas de propiedad.** Formato `tipo:patrón dueños`, con tipos `path`, `module`, `url` y `tags.NOMBRE`, patrones glob, y opción de importar un archivo CODEOWNERS. Fuente: https://docs.sentry.io/product/issues/ownership-rules/
- **Salud de releases.** Sesiones en modo usuario (una por carga de página o arranque de app) y en modo servidor (una por petición). De ahí salen los porcentajes de sesiones y usuarios sin crash y la adopción por versión. No se cobran. Fuente: https://docs.sentry.io/product/releases/health/
- **Crons.** Monitores de trabajos programados por check-in desde el SDK, el CLI o HTTP. Fuente: https://docs.sentry.io/product/monitors-and-alerts/monitors/crons/
- **Uptime.** Crea solo un monitor para el hostname que más aparece en los errores. Intervalos de 1 minuto a 1 hora, timeout de hasta 30 segundos, tolerancia de 3 fallos seguidos para abrir y 1 éxito para cerrar. Añade la cabecera `Sentry-Trace` para enlazar el chequeo con la traza del backend. Las aserciones sobre cuerpo y cabeceras están en acceso anticipado. Fuente: https://docs.sentry.io/product/monitors-and-alerts/monitors/uptime-monitoring/
- **Monitores de métrica con detección de anomalías.** Umbral fijo, cambio porcentual o anomalía dinámica sobre errores, spans, logs, releases y métricas. Fuente: https://docs.sentry.io/product/monitors-and-alerts/monitors/
- **Session Replay.** Web y móvil (Android, iOS, React Native y Flutter, todos estables). En web guarda en memoria los últimos 60 segundos y los sube solo si hay un error. Por defecto enmascara todo el texto y bloquea los medios. Detecta rage clicks y dead clicks. Fuentes: https://docs.sentry.io/product/explore/session-replay/ y https://docs.sentry.io/platforms/javascript/session-replay/ (leídos por resumen).
- **User Feedback.** Widget persistente con captura de pantalla y hasta 60 segundos de replay previos; modal de reporte tras un crash; resumen y categorías por IA; detección de spam. Fuente: https://docs.sentry.io/product/user-feedback/ (leído por resumen).
- **Logs.** Ligados a la traza activa, búsqueda por atributos y regex, export de hasta 10,000 líneas, ventana de consulta de 7, 14 o 30 días según el plan. Fuente: https://docs.sentry.io/product/explore/logs/ (leído por resumen).
- **Filtros de entrada.** Extensiones de navegador, navegadores viejos, localhost, crawlers, health checks, errores de hidratación, ChunkLoadError, por IP, por mensaje, por release y por dominio de origen. Los eventos filtrados no consumen cuota y se grafican por causa. Fuente: https://docs.sentry.io/concepts/data-management/filtering/ (leído por resumen).
- **MCP oficial.** Remoto en `https://mcp.sentry.dev/mcp`, con OAuth y alcance opcional por organización o proyecto en la URL. También local con `sentry mcp` (stdio), que sirve para instalaciones autoalojadas. Agrupa las herramientas en "skills" (`inspect`, `triage`, `seer`, `project-management`) que se pueden activar o apagar. Las búsquedas en lenguaje natural (`search_errors`, `search_traces`, `search_logs`, `search_issues`) necesitan una llave de un proveedor de LLM. Fuentes: https://mcp.sentry.dev/llms.txt y https://raw.githubusercontent.com/getsentry/sentry-mcp/main/README.md

Herramientas del MCP de Sentry vistas en el directorio `packages/mcp-core/src/tools/catalog` del repo (lista parcial, el listado se corta en 101 archivos): `get-issue-details`, `get-event-stacktrace`, `get-issue-breadcrumbs`, `get-issue-activity`, `get-issue-tag-values`, `get-issue-user-reports`, `get-event-attachment`, `find-related-issues`, `add-issue-note`, `analyze-issue-with-seer`, `find-releases`, `get-release-details`, `find-dropped-events`, `get-replay-details`, `get-profile`, `find-monitors`, `create-monitor`, `create-uptime-monitor`, `create-metric-monitor`, `find-alert-rules`, `create-alert-rule`, `find-dashboards`, `find-organizations`, `find-projects`, `find-teams`, `create-project`, `create-team`, `create-dsn`, `find-dsns`, `get-doc`. Fuente: https://github.com/getsentry/sentry-mcp/tree/main/packages/mcp-core/src/tools/catalog (leído por resumen).

Ideas del MCP de Sentry que GlitchTip no tiene: notas en el issue, valores de tags por issue, breadcrumbs por separado, eventos descartados, crear DSN y proyecto desde el agente, y limitar la conexión a un proyecto desde la URL.

**No verificado hoy:** detalles de Profiling y de Trace Explorer, y la lista completa de integraciones de alertas (la página general solo nombra Slack, correo, PagerDuty, webhooks y Jira).

### 2.2 Bugsink

**Qué es.** Rastreador de errores compatible con el SDK de Sentry que solo hace errores, y lo dice: "Bugsink deliberately focuses on error tracking rather than reproducing every Sentry product" y "error tracking without the overhead of full APM". Fuente: https://www.bugsink.com/sentry-sdk-compatible/

**Despliegue.** Autoalojado o gestionado en la Unión Europea.

**Arquitectura (verificado, https://www.bugsink.com/built-to-self-host/):** un solo contenedor, SQLite por defecto, MySQL o PostgreSQL opcionales, sin cola de mensajes ni servicios externos. El repo es Python (Django). 2,239 estrellas y último push el 6 de diciembre de 2026 (https://api.github.com/repos/bugsink/bugsink).

**Huella (verificado, https://www.bugsink.com/scalable-and-reliable/):** en un VPS de 2 vCPU y 4 GB aguantó 18 eventos por segundo de 50 KB cada uno, que son 1.5 millones al día. Es el mismo tamaño de servidor que el objetivo de rabbit-tracer, así que sirve de vara de medir.

**Licencia (verificado, https://raw.githubusercontent.com/bugsink/bugsink/main/LICENSE):** PolyForm Shield 1.0.0, que prohíbe usarlo para competir con el licenciante. El directorio `ee/` tiene licencia aparte. El directorio `sentry/` es código de Sentry de 2019 bajo BSD de 3 cláusulas.

**Precio (verificado, https://www.bugsink.com/managed/):** autoalojado gratis con todas las funciones. Gestionado: gratis hasta 15,000 eventos al mes para un usuario; 16 EUR al mes por 75,000; 50 EUR por 600,000. Soporte premium para autoalojado a 15 EUR por usuario al mes.

**Funciones distintivas:**

- **Retención inteligente.** No borra por fecha ni corta por cuota. Cada evento recibe una puntuación de irrelevancia que crece con la edad y con el número de eventos que ya tiene su issue; cuando falta espacio se van los menos relevantes. Un issue raro puede conservar eventos durante años. Fuente: https://www.bugsink.com/docs/ingestion-rate-limits-and-retention/
- **Límites de ingesta por proyecto** en ventanas de 5 minutos y de 1 hora; al pasarse responde 429. Misma fuente.
- **Agrupación por tipo y mensaje normalizado**, no por stack trace. Desde la versión 2.5.0 sustituye en el mensaje correos, URL, hosts, IP, UUID, hashes, hexadecimales, enteros, flotantes, fechas, duraciones y literales entre comillas por marcadores como `<ip>` o `<int>`. Usa la última excepción de la cadena. Tiene una pestaña "Grouping" que muestra las llaves de cada issue, y una transición de 30 días al cambiar de algoritmo que conserva la historia del issue. Fuente: https://www.bugsink.com/docs/grouping/
- **Estados de issue.** Resuelto, resuelto en un release concreto, "resuelto en el próximo release" (sigue recibiendo eventos sin alertar hasta el despliegue) y silenciado. El silencio puede ser por tiempo o por condición ("avísame solo si pasan más de 5 al día"). Si el error vuelve después del release en que se resolvió, es una regresión y alerta. Fuente: https://www.bugsink.com/error-tracking/
- **Alertas** por issue nuevo, regresión y fin del silencio, a Slack, Mattermost, Discord, Teams, Telegram, Google Chat, webhook y correo. Tiene una política de destinos permitidos para los webhooks salientes. Fuente: https://www.bugsink.com/docs/
- **El stack trace primero.** Es lo primero que se ve, sin secciones colapsadas, con variables locales y frames propios separados de los de librerías.
- **Agentes.** No tiene MCP anunciado; ofrece su API REST para que el agente del usuario lea stack traces y eventos ("Bring Your Own Agent"). Fuente: https://www.bugsink.com/ (leído por resumen).
- **Pruebas de compatibilidad con SDK reales.** 72 guías probadas en 13 familias de SDK: instalan el SDK con su gestor de paquetes, provocan un error real y comprueban que llega. Fuente: https://www.bugsink.com/sentry-sdk-compatible/

**Lo que decidió no tener:** trazas y APM, replay, logs, uptime. No encontré una lista explícita de exclusiones; se deduce de las frases citadas arriba y de que la documentación no tiene esas secciones.

### 2.3 Telebugs

Es el producto más parecido a lo que se quiere construir, y ya hizo el mismo camino.

**Qué es.** Rastreador de errores autoalojado, compatible con el SDK de Sentry, de pago único.

**Stack (verificado por mí, https://telebugs.com/blog/telebugs-2-0-rewritten-in-rust):** la versión 2.0 se reescribió de Ruby on Rails a Rust. Rust lleva el servidor web, la ingesta, los trabajos en segundo plano, las migraciones y los comandos de operación. Un solo contenedor Docker con SQLite, sin Redis ni base de datos aparte, en AMD64 y ARM64. La interfaz es HTML renderizado en el servidor con Turbo y Stimulus. Según el agente, usa axum, Tokio y rusqlite.

**Huella (verificado por mí, misma fuente):** con 2 CPU y 2 GiB de límite, recibiendo 5 errores por segundo, usó 192 MiB de media contra 580 MiB de la versión en Rails. El autor aclara que es una instalación chica con tráfico ligero, no un mínimo ni un tope.

**Precio (verificado por mí, https://telebugs.com/pricing):** 299 USD una vez, con código fuente completo y licencia perpetua; después 99 USD al año opcionales por actualizaciones y soporte. Gestionado: 99 USD al mes en una instancia privada de 2 vCPU y 4 GB. No cuenta errores, proyectos ni usuarios.

**Funciones distintivas:**

- Reapertura automática de un error resuelto cuando vuelve a ocurrir, con aviso.
- Botón "Use with an Agent" que entrega un prompt de investigación, además de MCP y API REST.
- Búsqueda estructurada: `is:unresolved environment:production tags.component:api`. Un ID de evento de Sentry lleva directo a la ocurrencia.
- Paleta de comandos y atajos de teclado para resolver, silenciar o reclamar.
- CLI de operación: `telebugs setup`, `update` (conserva la versión previa), `auto-update` nocturno, `data backup` (archivo verificado con datos, configuración y versión) y `password reset`.
- Guardas de presión de cola y de disco libre, y uso de almacenamiento por proyecto.
- Variables locales en el backtrace, notificaciones push y enlace al código fuente del repositorio.
- No tiene trazas ni replay, por decisión.

**Una lección de su migración:** empezaron por el parser de envelopes y compararon su salida contra la implementación anterior con la misma entrada. Para rabbit-tracer, la implementación de referencia sería el GlitchTip que ya corre.

URLs: https://telebugs.com · https://telebugs.com/pricing · https://telebugs.com/alternatives/sentry · https://telebugs.com/blog/telebugs-2-0-rewritten-in-rust · https://telebugs.com/blog/rails-to-rust-performance

### 2.4 Highlight.io

**Qué es.** Monitoreo full-stack con session replay, errores, logs y trazas. LaunchDarkly lo compró en abril de 2025.

**Estado.** El SaaS se apagó el 28 de febrero de 2026 con migración a LaunchDarkly Observability (dato de un tercero; el post original ya redirige a launchdarkly.com). El repo `highlight/highlight` no está archivado, tiene 9,398 estrellas y su último push es del 23 de octubre de 2026, solo mantenimiento. Licencia Apache-2.0, salvo los directorios `enterprise/` y `highlight.io/`.

**Autoalojado.** La variante "hobby" recomienda 8 GB de RAM, 4 CPU y 64 GB de disco. No cabe en el servidor objetivo.

**Qué vale copiar:**

- Replay del DOM con rrweb que lleva en la misma sesión las peticiones de red y los logs de consola.
- Enlace en los dos sentidos: el error lista sus sesiones y la sesión lista sus errores.
- Comentarios sobre sesiones y errores.
- Reglas de agrupación editables.

URLs: https://api.github.com/repos/highlight/highlight · https://raw.githubusercontent.com/highlight/highlight/main/README.md · https://launchdarkly.com/blog/welcome-highlight-to-launchdarkly/ · https://cubeapm.com/blog/highlight-io-pricing-and-review/ (tercero)

### 2.5 Better Stack

**Qué es.** SaaS de uptime, incidentes, guardias, status pages, logs, trazas y errores.

**Despliegue.** Solo SaaS.

**Precio.** Plan gratis con 10 monitores y heartbeats, 1 status page, 100,000 excepciones al mes, 5,000 replays y 3 GB de logs con 3 días de retención. Errores a 0.00005 USD por evento. Licencia de quien atiende guardias a 29 USD al mes con pago anual. Bundles de observabilidad desde 25 USD al mes.

**SDK de Sentry.** Lo anuncian como "Sentry-compatible at 1/6th the price". Solo se cambia el DSN: `https://$APPLICATION_TOKEN@$INGESTING_HOST/$APPLICATION_ID`.

**Funciones distintivas:**

- Prompt listo por cada error: resume el contexto completo en un texto copiable para Claude Code o Cursor, con plantilla editable.
- MCP con contexto de error y consultas de agregación.
- "Snooze next 1,000 occurrences": silenciar por conteo y volver a avisar si se agrava.
- Escalar un error a incidente con guardia, y reconocerlo o resolverlo desde Slack o Teams.
- Tendencias por release.
- "AI SRE": agente en Slack cobrado por tokens, que propone hipótesis y abre un PR, sin actuar sin aprobación.

URLs: https://betterstack.com/pricing · https://betterstack.com/error-tracking · https://betterstack.com/docs/errors/start/ · https://betterstack.com/docs/errors/collecting-errors/

### 2.6 Rollbar

**Qué es.** SaaS de errores con replay, deploys y agente de arreglo. Usa SDK propios.

**Precio.** Gratis con 5,000 eventos y 1,000 replays al mes, 30 días de retención y usuarios y proyectos ilimitados. Essentials desde 9 USD al mes por 10,000 eventos; Advanced desde 13 USD. Los créditos de IA se pagan aparte.

**Funciones distintivas:**

- **Resolve.** Es el nombre actual del agente: el usuario elige los errores, el agente lee el código, aplica el arreglo en un entorno aislado, corre los tests y solo entonces abre el PR. Otro producto, Rollbar Lines, trabaja el backlog de tickets dentro de la infraestructura del cliente.
- **Suspect deploy.** El CI avisa cada deploy por API. El sospechoso es el último deploy antes de la primera ocurrencia, o antes de la reactivación si el ítem estaba resuelto. Los deploys salen en el feed de ítems y se puede resolver todo lo activo en cada deploy. Un deploy que se queda en `started` pasa a `timed_out` a los 60 minutos.
- **RQL.** `SELECT` de solo lectura sobre dos tablas lógicas, `item_occurrence` y `deploy`, con rutas JSON como columnas (`request.headers.User-Agent`), `GROUP BY` y agregados. Solo en el plan Advanced o superior.
- Tres comportamientos al llegar al límite del plan: parar, seguir bajo demanda o fijar un presupuesto de excedente.
- Agrupación con un motor entrenado por ML, reglas propias y fusión manual.
- MCP con errores, deploys y replays.

URLs: https://rollbar.com · https://rollbar.com/pricing · https://rollbar.com/blog/rollbar-pricing-explained-plans-features-and-what-you-actually-pay/ · https://docs.rollbar.com/docs/rql · https://docs.rollbar.com/docs/deploy-tracking · https://docs.rollbar.com/docs/grouping-occurrences

### 2.7 Honeybadger

**Qué es.** SaaS todo en uno para equipos chicos: errores, uptime, check-ins, Insights (logs y eventos), status pages y deploys. Usa SDK propios.

**Precio (verificado por mí en la página oficial, leída por resumen).** Plan Developer gratis: 5,000 errores al mes, 50 MB de logs al día, 1 monitor, 1 status page, 1 usuario y 15 días de retención. Team a 26 USD al mes (286 USD al año) con 50,000 errores, usuarios ilimitados, 5 monitores y 90 días de retención. Business a 80 USD al mes con 180 días. Los "monitores" cuentan tanto chequeos de uptime como check-ins.

**Por qué gusta a equipos chicos.** Plan gratis real, soporte por correo atendido por los propios desarrolladores y precios simples.

**Funciones distintivas:**

- **Check-ins.** Modo simple (intervalo) o modo cron (expresión, zona horaria y periodo de gracia). Se reportan con un GET a una URL, por correo, o con slug más la llave del proyecto. El comando `hb run --id X -- comando` envuelve el trabajo y manda la salida, el código de salida y la duración.
- **Insights y BadgerQL.** Lenguaje por tuberías con campos tipados, por ejemplo `fields … | filter event_type::str == "uptime_check" | stats avg(duration) by bin(1h)`. Errores, chequeos de uptime y logs viven como eventos en el mismo almacén. Trae traductor de lenguaje natural a consulta, gráficas que se guardan en dashboards y alarmas sobre consultas.
- **Aviso por tasa.** Por ejemplo, avisar a Slack solo si el error ocurre más de 10 veces en una hora.
- **Anomalía de volumen.** Aprende el volumen horario normal de cada proyecto y avisa si se desvía.
- Límite de tasa y retención por proyecto.
- Formulario de feedback del usuario ligado al error.
- Enrutado de alertas por entorno, host o clase de excepción.
- Novedades de 2026: SDK de Rust, provider de Terraform, API v3 con tokens acotados por alcance, proyecto y expiración, conector de Claude y MCP con modo de solo lectura o de lectura y escritura.

URLs: https://www.honeybadger.io/plans/ · https://www.honeybadger.io/changelog/ · https://www.honeybadger.io/changelog/claude-connector/ · https://docs.honeybadger.io/guides/insights/ · https://docs.honeybadger.io/guides/check-ins/

### 2.8 BugSnag (SmartBear)

**Qué es.** SaaS de errores centrado en la salud de los releases. La documentación sigue en docs.bugsnag.com con la marca BugSnag; el nombre "Insight Hub" solo apareció en terceros.

**Precio (página oficial, leída por resumen).** Gratis con 1 usuario, 7,500 eventos y 1 millón de spans al mes, y 7 días de retención. Los planes Select y Preferred empiezan en 50,000 y 100,000 eventos con usuarios ilimitados y 60 días de retención, pero su precio no se pudo leer: la página lo pinta con JavaScript. Terceros dan cifras que no coinciden entre sí, de 20 a 59 USD al mes.

**Funciones distintivas:**

- **Stability score.** Porcentaje de sesiones sin error no manejado; una sesión con varios errores cuenta una vez. Hay variante por usuarios diarios.
- Dos umbrales por proyecto, objetivo y crítico, con semáforo por release y a 30 días.
- Resumen de estabilidad por correo, diario o semanal.
- Los releases se crean solos a partir de la versión y la etapa que traen los eventos, con gráfica de adopción, diff de código y quién publicó.
- **Feature flags.** El SDK declara los flags y variantes activos; hay tablero de errores por flag y filtro en la bandeja.
- Saber si un error pasó de beta a producción.
- Asignación automática por reglas.

URLs: https://www.bugsnag.com/pricing/ · https://docs.bugsnag.com/product/stability/ · https://docs.bugsnag.com/product/releases/releases-dashboard/ · https://docs.bugsnag.com/product/features-experiments/

### 2.9 AppSignal

**Qué es.** SaaS de APM con errores, métricas de host, logs, uptime, check-ins y anomalías. Soporta Node.js (Express, Next.js, Koa, Apollo).

**Precio.** Gratis con 30,000 requests, 1 GB de logs y 5 días de retención. De pago desde 23.25 USD al mes con facturación anual por 250,000 requests. Usuarios, apps y dashboards ilimitados; no cobra excedentes ni corta el monitoreo.

**Funciones distintivas:**

- **Disparadores de anomalía.** Evalúan cada minuto con una máquina de cinco estados: warming up, open, closed, cooldown y ended. Solo notifican al abrir y al resolver. El warm-up y el cooldown son configurables, y eso evita el aviso que rebota.
- Política de uso: 30 días de revisión antes de subir de plan.
- Uptime desde cuatro ubicaciones con status page pública gratis.
- Check-ins de cron y de heartbeat.
- MCP en `https://appsignal.com/api/mcp` con tokens acotados por app y por herramienta, con lectura y escritura (cambiar estado, asignar, crear disparadores, monitores y dashboards).

URLs: https://www.appsignal.com/plans · https://docs.appsignal.com/mcp-server · https://docs.appsignal.com/anomaly-detection · https://www.appsignal.com/nodejs

### 2.10 PostHog Error Tracking

**Qué es.** Módulo de errores dentro de la suite de analítica. Nube y autoalojado.

**Precio.** 100,000 excepciones gratis al mes; después 0.00037 USD por excepción, bajando con el volumen.

**SDK de Sentry.** No se encontró ingestión compatible; la documentación solo lista SDK propios (dato inferido por ausencia).

**Funciones distintivas:**

- **Reglas de asignación.** Filtros "any/all" sobre propiedades del evento (tipo, mensaje, función, archivo), evaluados en la ingesta con el stack ya desminificado. El botón **Test** muestra cuántas excepciones de los últimos 7 días coinciden antes de guardar la regla.
- **Reglas de agrupación** ordenadas, gana la primera que coincide. También acepta una huella propia desde el cliente.
- **Reglas de supresión** que descartan antes de ingerir.
- Protección de ráfagas en el SDK: cubeta de 10 excepciones del mismo tipo.
- Cada issue trae el replay, los eventos y las propiedades del usuario afectado.

URLs: https://posthog.com/docs/error-tracking · https://posthog.com/pricing · https://posthog.com/docs/error-tracking/assigning-issues · https://posthog.com/docs/error-tracking/grouping-issues

### 2.11 SigNoz, Uptrace y OpenObserve

| | SigNoz | Uptrace | OpenObserve |
| --- | --- | --- | --- |
| Licencia | MIT, salvo `ee/` | AGPL-3.0 | AGPL-3.0 |
| Estrellas y último push | 32.8k, 4-dic-2026 | 4.3k, 2-dic-2026 | 23.3k, 6-dic-2026 |
| Vista de errores | Sí, "Exceptions" | No se verificó una vista dedicada | Sí, dentro de RUM |
| SDK de Sentry | Sin evidencia | Sí, confirmado | No, SDK propio |
| Requisitos | 4 GB o más con ClickHouse | ClickHouse 26.3+, PostgreSQL 15+ y Redis | Binario único en Rust; mínimo no verificado |

- **SigNoz.** La vista sale de los eventos `exception` de los spans, agrupados por servicio, tipo y mensaje, con primera y última vez, conteo, salto a la traza y alertas. Tiene MCP.
- **Uptrace.** El DSN se adapta a `https://<secreto>@api.uptrace.dev/1`. Implementa el protocolo chunk-upload y artifact-bundle de Sentry, así que `@sentry/vite-plugin` sube los sourcemaps sin cambios. Su tabla de hardware empieza en 24 vCPU y 48 GB.
- **OpenObserve.** Logs, métricas, trazas, RUM con Core Web Vitals y session replay, dashboards, alertas, incidentes y pipelines. Consultas en SQL y PromQL sobre Parquet.

Ninguno de los tres encaja junto a otras apps en 3.8 GB, salvo quizá OpenObserve. La idea que se lleva el clon es de Uptrace: aceptar tal cual los plugins de Sentry para subir sourcemaps.

URLs: https://signoz.io/docs/userguide/exceptions/ · https://signoz.io/docs/install/docker/ · https://uptrace.dev/ingest/sentry · https://uptrace.dev/get/hosted/install · https://raw.githubusercontent.com/openobserve/openobserve/main/README.md · https://openobserve.ai/docs/user-guide/rum/

## 3. Matriz de funciones por producto

Leyenda: **Sí** y **No** salen de una fuente leída hoy. **Parcial** se explica en las notas de abajo. Un asterisco marca un dato recordado, sin verificar hoy. Un punto (·) quiere decir que no se buscó o no se encontró el dato; no significa que el producto no lo tenga. "n/a" marca lo que no aplica a un SaaS.

| Función | GlitchTip 7.0 | Sentry | Bugsink | Telebugs | Better Stack | Rollbar | Honeybadger | BugSnag | AppSignal | PostHog |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Acepta el SDK de Sentry | Sí | Sí | Sí | Sí | Sí | No* | No* | No* | No* | No (inferido) |
| Autoalojable con menos de 1 GB de RAM | Sí | No (16 GB) | Sí | Sí (192 MiB medidos) | n/a | n/a | n/a | n/a | n/a | No* |
| Un proceso sin base de datos externa | No (PostgreSQL) | No | Sí (SQLite) | Sí (SQLite) | n/a | n/a | n/a | n/a | n/a | No* |
| Agrupación por stack trace con reglas | Parcial | Sí | No (tipo y mensaje normalizado) | · | · | Sí | · | · | · | Sí |
| Agrupación con IA o ML | No | Sí | No | · | · | Sí | · | · | · | · |
| Agente que arregla y abre PR | No | Sí (Seer, de pago, solo SaaS) | No | No | Sí (AI SRE) | Sí (Resolve) | · | · | · | · |
| Servidor MCP | Sí | Sí | No (API REST) | Sí | Sí | Sí | Sí | · | Sí | · |
| Prompt copiable para un agente | Sí | · | No | Sí | Sí | · | · | · | · | · |
| Salud de releases (sesiones sin crash) | No | Sí | No | · | · | · | · | Sí | · | · |
| Deploys con commit o deploy sospechoso | No | Sí (commit) | No | Parcial | Parcial | Sí (deploy) | Sí | Sí | · | · |
| Regresión y "resuelto en el próximo release" | Parcial | Sí* | Sí | Sí (reapertura) | · | Sí | · | · | · | · |
| Silencio por tiempo, conteo o tasa | · | Sí | Sí | · | Sí | · | Sí | · | · | · |
| Aviso por escalada o anomalía de volumen | No | Sí | No | · | · | · | Sí | · | Sí | · |
| Prioridad automática del issue | No | Sí | No | · | · | · | · | · | · | · |
| Reglas de asignación o propiedad | Parcial | Sí | · | · | · | · | Sí (enrutado) | Sí | · | Sí |
| Filtros de entrada o supresión | · | Sí | · | · | · | · | · | · | · | Sí |
| Crons por check-in | Parcial | Sí | No | No | Sí | · | Sí | · | Sí | · |
| Uptime | Sí | Sí | No | No | Sí | · | Sí | · | Sí | · |
| Status page pública | Sí | · | No | No | Sí | · | Sí | · | Sí | · |
| Guardias e incidentes | No | · | No | No | Sí | · | · | · | · | · |
| Logs | Sí | Sí | No | No | Sí | · | Sí | · | Sí | · |
| Lenguaje de consulta sobre eventos | · | Sí | No | Parcial | · | Sí (RQL) | Sí (BadgerQL) | · | · | · |
| Trazas y spans | Sí | Sí | No | No | Sí | · | · | Sí | Sí | · |
| Session replay | No | Sí | No | No | Sí | Sí | · | · | · | Sí |
| Feedback del usuario | Parcial | Sí | · | · | · | · | Sí | · | · | · |
| Adjuntos (capturas de Flutter) | No | Sí* | · | · | · | · | · | · | · | · |
| Perfiles | No | Sí | No | No | · | · | · | · | · | · |
| Retención por relevancia | No | No | Sí | · | · | · | · | · | · | · |
| Límite de tasa o cuota por proyecto | · | Sí* | Sí | · | · | Sí | Sí | · | · | Sí |
| Dashboards | No | Sí | No | No | · | · | Sí | · | Sí | · |
| Errores por feature flag | No | · | No | No | · | · | · | Sí | · | · |

Notas de las celdas "Parcial":

- **GlitchTip, agrupación:** agrupa, pero no encontré en su documentación reglas de huella ni de stack trace editables en el servidor.
- **GlitchTip, regresión:** "resolver en el próximo release" existe en la API y en el MCP; en marzo de 2026 todavía no estaba en la interfaz (post de 6.1).
- **GlitchTip, asignación:** desde 6.2 se puede asignar un issue por API; no hay reglas automáticas.
- **GlitchTip, crons:** tiene monitores "Heartbeat" por URL, pero descarta el ítem `check_in` de los SDK.
- **GlitchTip, feedback:** procesa los ítems `feedback` y `user_report`; no verifiqué qué muestra la interfaz.
- **Telebugs, deploys:** enlaza cada frame con el código fuente del repositorio, sin seguimiento de deploys.
- **Telebugs, consulta:** búsqueda estructurada por estado, entorno y tags, sin lenguaje de agregación.
- **Better Stack, deploys:** muestra tendencias por release.

Highlight.io queda fuera de la matriz porque su SaaS se apagó; tenía replay, errores, logs y trazas.

## 4. Protocolo: qué debe aceptar el servidor para no romper ningún SDK

Fuentes: la documentación de desarrollo de Sentry en MDX crudo (repo `getsentry/sentry-docs`, carpeta `develop-docs/sdk/`), el código de Relay y el código de cada SDK en su tag. Las rutas `master` y `main` son ramas móviles; lo citado es su estado del 6 de diciembre de 2026.

**Versiones actuales de los SDK (verificado):**

| SDK | Versión | Mayor vigente desde | Fuente |
| --- | --- | --- | --- |
| `@sentry/browser`, `@sentry/vue`, `@sentry/node` | 11.23.0 | 23-sep-2026 (v11) | https://registry.npmjs.org/@sentry/browser/latest |
| `sentry-sdk` (Python) | 3.0.2; la rama 2.x sigue viva en 2.77.0 | 23-nov-2026 (v3) | https://pypi.org/pypi/sentry-sdk/json |
| `sentry_flutter` | 10.7.0 | 9-oct-2026 (v10) | https://pub.dev/api/packages/sentry_flutter |

**Tres hallazgos que cambian el diseño:**

1. **Las trazas ya no llegan como `transaction`.** JS 11, Python 3 y Flutter 10 mandan por defecto ítems `span` (contenedor v2). En JS y Flutter `transaction` queda como opción (`traceLifecycle: 'static'`); en Python 3 se eliminó. Fuentes: https://github.com/getsentry/sentry-javascript/blob/11.23.0/MIGRATION.md, https://github.com/getsentry/sentry-python/blob/3.0.2/MIGRATION_GUIDE.md y https://github.com/getsentry/sentry-dart/blob/10.7.0/CHANGELOG.md
2. **`enableLogs` ya no existe en ninguno de los tres.** Los logs salen en cuanto el código llama a la API de logs o añade una integración de logging. Mismas fuentes.
3. **Hay que responder exactamente `200`.** El SDK de Android que va dentro de Flutter solo trata `200` como éxito y solo borra el envelope del disco con un código de 400 o más. Un 201, 202, 204 o un 3xx deja el envelope en caché y lo reenvía. Fuente: https://github.com/getsentry/sentry-java/blob/main/sentry/src/main/java/io/sentry/transport/HttpConnection.java

JS 11 declara compatibilidad con Sentry autoalojado 26.4.2 o superior. Sirve como referencia del nivel de protocolo que hay que igualar.

### 4.1 Endpoints

Rutas públicas de Relay, leídas en https://github.com/getsentry/relay/blob/master/relay-server/src/endpoints/mod.rs

| Ruta | Uso | Nota |
| --- | --- | --- |
| `POST /api/{project_id}/envelope/` | Todo lo que mandan los SDK actuales | Es el único imprescindible |
| `POST` o `GET /api/{project_id}/store/` | JSON de evento antiguo | Ningún SDK actual lo usa: JS solo construye `/envelope/` y Python solo conoce `envelope` y `integration/otlp/v1/traces` |
| `POST /api/{id}/security/` y `/csp-report/` | CSP y Reporting API | Acepta `application/json`, `application/csp-report` y `application/reports+json`; otro tipo da 415 |
| `POST /api/{id}/minidump` | Multipart con el campo `upload_file_minidump` | Con o sin barra final |
| `POST /api/{id}/integration/otlp/v1/traces` y `/v1/logs` | OTLP | Autentica con `X-Sentry-Auth` |
| `GET` o `POST /api/{id}/cron/{monitor_slug}/{sentry_key}/?status=` | Check-in por URL, sin SDK | Query `status`, `environment` y `duration`. Acepta `monitor_config` en el cuerpo para crear el monitor (https://docs.sentry.io/product/monitors-and-alerts/monitors/crons/getting-started/http/, leído por mí) |
| `/api/{id}/events/{event_id}/attachments/`, `/api/{id}/upload/`, `/api/{id}/nel/`, `/api/{id}/unreal/{key}/` | Adjuntos sueltos, subida reanudable, NEL, Unreal | No hacen falta para este caso |

### 4.2 Autenticación, cabeceras y CORS

- La cabecera es `X-Sentry-Auth: Sentry sentry_version=7, sentry_client=<nombre/versión>, sentry_key=<clave pública>`. `sentry_secret` y `sentry_timestamp` están deprecados. **La versión de protocolo vigente es 7.** Fuente: https://raw.githubusercontent.com/getsentry/sentry-docs/master/develop-docs/sdk/foundations/transport/authentication.mdx
- Relay acepta la clave por cinco vías: `X-Sentry-Auth`, `Authorization: Sentry …`, `Authorization: Basic`, la query `?sentry_key=…&sentry_version=7`, y un segmento de la ruta. También acepta el `dsn` de la cabecera del envelope cuando no hay otra.
- Dos formas de autenticación a la vez dan 401. Sin ninguna, 401 (la documentación dice 403). Un `sentry_version` mayor que 7 da 400. Fuente: https://github.com/getsentry/relay/blob/master/relay-server/src/extractors/request_meta.rs
- El `dsn` del envelope y el de la petición deben coincidir en proyecto y clave.

Lo que manda cada SDK:

| SDK | Autenticación | `Content-Type` | `Content-Encoding` |
| --- | --- | --- | --- |
| Navegador (browser, vue) | Query string `sentry_version=7&sentry_key=…&sentry_client=…`, sin cabeceras propias para evitar el preflight | No lo fija el SDK; lo pone el navegador | Ninguno |
| Node | Query string | No lo fija | `gzip` si el cuerpo pasa de 32 KiB |
| Python | `X-Sentry-Auth` y `User-Agent` | `application/x-sentry-envelope` | `br` si el módulo `brotli` está instalado; si no, `gzip` |
| Dart y Flutter (transporte Dart) | `X-Sentry-Auth` | `application/x-sentry-envelope` | `gzip` |
| Android dentro de Flutter | `X-Sentry-Auth` | `application/x-sentry-envelope` | `gzip` siempre |

Fuentes: https://github.com/getsentry/sentry-javascript/blob/11.23.0/packages/core/src/api.ts, https://github.com/getsentry/sentry-javascript/blob/11.23.0/packages/node/src/transports/http.ts, https://github.com/getsentry/sentry-python/blob/3.0.2/sentry_sdk/transport.py y https://github.com/getsentry/sentry-dart/blob/10.7.0/packages/dart/lib/src/transport/http_transport_request_handler.dart

- **Tipos de contenido.** El tipo oficial es `application/x-sentry-envelope`, y es el implícito si falta. `text/plain`, `multipart/form-data` y `application/x-www-form-urlencoded` deben tratarse igual. No hay que rechazar por `Content-Type`.
- **Codificaciones.** La especificación pide aceptar `gzip`, `deflate`, `br` y `zstd`. Para estos cinco SDK bastan `gzip` y `br`. Fuente: https://raw.githubusercontent.com/getsentry/sentry-docs/master/develop-docs/sdk/foundations/transport/compression.mdx
- **CORS.** Relay responde con origen `*`, métodos `POST, HEAD, PATCH` y `max-age` de 3600. Permite, entre otras, `x-sentry-auth, content-type, content-encoding, authorization, origin, referer, accept, x-requested-with, x-forwarded-for, transfer-encoding`. Expone `x-sentry-error, x-sentry-rate-limits, retry-after`. Fuente: https://github.com/getsentry/relay/blob/master/relay-server/src/middlewares/cors.rs
- **Túnel.** El navegador hace POST del envelope a una ruta del propio sitio y ese servidor lo reenvía a `/api/{id}/envelope/` con `X-Sentry-Forwarded-For` y sin cabeceras de autenticación. Con `tunnel` activo el SDK añade `dsn` a la cabecera del envelope, así que hay que autenticar por ahí. Es justo lo que GlitchTip arregló en 7.0.

### 4.3 Formato del envelope

Fuente: https://raw.githubusercontent.com/getsentry/sentry-docs/master/develop-docs/sdk/foundations/envelopes/index.mdx

- **Gramática:** `Envelope = Headers { "\n" Item } [ "\n" ]` e `Item = Headers "\n" Payload`. Las cabeceras son JSON UTF-8 en una sola línea. El salto es solo `\n`; un `\r` cuenta como parte del payload. `{}` es una cabecera válida.
- **Cabecera del envelope:** `event_id` (obligatorio con `event`, `transaction` y `feedback`; manda sobre el del payload), `dsn`, `sdk`, `sent_at` (RFC 3339 en UTC) y `trace` (obligatorio con `span`, prohibido con `log` y `trace_metric`).
- **Cabecera de ítem:** `type` es obligatorio y `length` es opcional. Sin `length`, el payload llega hasta el siguiente `\n`. Con `length`, tras los bytes debe venir `\n` o el fin del archivo.
- **`length` en la práctica:** JS no lo manda en los ítems JSON y sí en los binarios; Python lo manda siempre. Hay que soportar los dos modos.
- **Otras claves de ítem que Relay reconoce:** `item_count`, `content_type`, `filename`, `attachment_type`, `platform`, `span_count`, `sampled`, `meta_length`, `span_id`, `attachment_length`. En los contenedores (`log`, `span`, `trace_metric`), un `item_count` ausente o que no coincide invalida el envelope.
- **Límites documentados:** envelope descomprimido de 200 MiB; `event`, `span` y `log` de 1 MiB por ítem; `check_in` de 100 KiB; `client_report` de 4 KiB; `profile` de 50 MiB; replay de 10 MiB comprimido y 100 MiB descomprimido; 100 sesiones por envelope.

### 4.4 Tipos de ítem

Lista que Relay reconoce hoy, de https://github.com/getsentry/relay/blob/master/relay-server/src/envelope/item/item_type.rs

| `type` | Estado | Qué es |
| --- | --- | --- |
| `event` | Vigente | Error o mensaje en JSON; uno por envelope |
| `transaction` | Legado | Transacción con sus spans; los SDK nuevos ya no la mandan por defecto |
| `span` | Nuevo; especificación 1.0.0 estable desde el 22-jun-2026 | Contenedor `{version, ingest_settings, items:[…]}` con `content_type: application/vnd.sentry.items.span.v2+json`, de 1 a 1000 spans de una sola traza |
| `log` | Nuevo (2025) | Contenedor con `content_type: application/vnd.sentry.items.log+json`; máximo 100 por envelope |
| `trace_metric` | Nuevo (2025 a 2026) | Contenedor `application/vnd.sentry.items.trace-metric+json`; tipos `counter`, `gauge` y `distribution` |
| `attachment` | Vigente | Binario con `filename`; `attachment_type` puede ser `event.attachment`, `event.minidump`, `event.applecrashreport` o `event.view_hierarchy` |
| `session` y `sessions` | Vigente | Actualización individual, y agregados por minuto |
| `client_report` | Vigente | Contadores de lo que el SDK descartó |
| `feedback` | Vigente | Evento con `contexts.feedback` |
| `user_report` | Deprecado | `{event_id, name, email, comments}` |
| `replay_event` y `replay_recording` | Vigente | Siempre juntos; `replay_recording` exige `length` |
| `replay_video` | Vigente en Relay | No aparece en la especificación de replays |
| `profile` | Deprecado | Perfil ligado a una transacción |
| `profile_chunk` | Vigente | Perfilado continuo; la cabecera `platform` es obligatoria |
| `check_in` | Vigente | Check-in de cron; uno por envelope |
| `raw_security` | Vigente | Reporte CSP crudo |
| `security`, `unreal_report`, `form_data`, `metric_buckets`, `integration` | Reservados o internos | Los SDK no deben escribirlos |

`statsd`, `metric_meta`, `nel`, `otel_log` y `otel_span` ya no están en el enum de Relay. GlitchTip todavía tiene `otel_log` en su esquema.

**Regla para tipos desconocidos (confirmada):** "Implementations must gracefully skip and retain Items of unknown type". El servidor salta el ítem que no conoce, procesa el resto y responde 200. El SDK no se entera.

### 4.5 Qué debe responder el servidor

- **Éxito:** `200` con el JSON `{"id":"<event_id>"}`. Relay omite `id` si el envelope no trae `event_id`. JS solo mira el código y dos cabeceras. Dart hace `json.decode(body)['id']`, así que el cuerpo tiene que ser JSON. Fuente: https://github.com/getsentry/sentry-dart/blob/10.7.0/packages/dart/lib/src/transport/http_transport.dart
- **Códigos de Relay:** 400 para envelope o JSON mal formado, con la cabecera `X-Sentry-Error`; 401 para autenticación; 403 para evento rechazado; 413 para demasiado grande; 429 con `Retry-After` y `X-Sentry-Rate-Limits`; 503 si el servicio no está disponible. Fuente: https://github.com/getsentry/relay/blob/master/relay-server/src/endpoints/common.rs
- **`X-Sentry-Rate-Limits`:** lista separada por comas de `retry_after:categorías:scope:reason_code:namespaces`. `retry_after` va en segundos, las categorías se separan con `;` y la lista vacía significa "todas". Puede venir también en un 200. Ejemplo: `60:transaction:key, 2700:default;error;security:organization`. Fuente: https://raw.githubusercontent.com/getsentry/sentry-docs/master/develop-docs/sdk/foundations/transport/rate-limiting.mdx
- **Categorías documentadas:** `default, error, transaction, monitor, span, log_item, log_byte, security, attachment, session, replay, feedback, trace_metric, trace_metric_byte, internal, profile, profile_chunk, profile_chunk_ui`.
- **Un 429 sin cabeceras** hace que el SDK calle 60 segundos para todo.
- **Reintentos.** JS y Python no reintentan ante 4xx ni 5xx: descartan y lo anotan como `send_error` en el siguiente client report. Android reintenta desde disco ante error de red y no descarta si el código es distinto de 200 y menor que 400.
- **Regla práctica:** nunca redirigir (de http a https, o por la barra final) y nunca responder un 2xx distinto de 200.

### 4.6 Formatos por tipo de telemetría

- **Client reports:** `{"timestamp":…, "discarded_events":[{"reason","category","quantity"}]}`. Razones: `queue_overflow, cache_overflow, ratelimit_backoff, network_error, sample_rate, before_send, event_processor, send_error, internal_sdk_error, insufficient_data, backpressure, buffer_overflow, ignored, invalid, no_parent_span, callback_error`. Fuente: https://raw.githubusercontent.com/getsentry/sentry-docs/master/develop-docs/sdk/telemetry/client-reports.mdx
- **`session`:** `sid, did, seq, timestamp, started, init, duration, status, errors, abnormal_mechanism, attrs{release, environment, ip_address, user_agent}`. `started` y `attrs.release` son obligatorios. Estados: `ok`, `exited`, `crashed`, `abnormal` y `unhandled`. Cada actualización trae el estado completo y la primera lleva `init:true`.
- **`sessions`:** `{aggregates:[{started, did?, exited, errored, crashed, abnormal, unhandled}], attrs}`.
- **Sin crash:** el porcentaje de sesiones que no terminaron en crash, y el de usuarios distintos sin crash. JS 11 en navegador ya marca `unhandled` en vez de `crashed`, lo que mueve la tasa. Fuente: https://raw.githubusercontent.com/getsentry/sentry-docs/master/develop-docs/sdk/telemetry/sessions/index.mdx
- **Check-ins:** `check_in_id` (un UUID; todo ceros actualiza el último `in_progress`), `monitor_slug`, `status` (`in_progress`, `ok` o `error`), `duration`, `release`, `environment`. Para crear o actualizar el monitor: `monitor_config` con `schedule` (`{type:"crontab", value}` o `{type:"interval", value, unit}`), `checkin_margin`, `max_runtime`, `failure_issue_threshold`, `recovery_threshold` y `timezone`. Fuente: https://raw.githubusercontent.com/getsentry/sentry-docs/master/develop-docs/sdk/telemetry/check-ins.mdx
- **Logs:** cada elemento de `items` lleva `timestamp` en segundos, `trace_id`, `level` (de `trace` a `fatal`), `body`, y de forma opcional `span_id`, `severity_number` y `attributes` con la forma `{clave:{value,type}}`. Fuente: https://raw.githubusercontent.com/getsentry/sentry-docs/master/develop-docs/sdk/telemetry/logs.mdx
- **Feedback:** evento con `contexts.feedback {message (máximo 4096), contact_email, name, url, associated_event_id, replay_id}`. Las capturas van como `attachment` en el mismo envelope.
- **Replay:** el payload de `replay_recording` son dos partes separadas por `\n`: `{"segment_id":N}` y la grabación.

### 4.7 Qué manda cada SDK por defecto

"Por defecto" quiere decir solo `init({dsn})`. "Al usar" quiere decir que no hay opción que activar, pero el ítem solo sale si el código llama a esa API.

| Ítem | browser y vue 11.23.0 | node 11.23.0 | sentry-sdk 3.0.2 | sentry_flutter 10.7.0 |
| --- | --- | --- | --- | --- |
| `event` | Sí | Sí | Sí | Sí |
| `session` y `sessions` | `session` por carga de página, **solo si hay `release`** | `sessions` agregados por petición HTTP entrante cada 60 s, más `session` de proceso; requiere `release` | `sessions` por petición desde WSGI o ASGI; requiere `release` | `session` (`enableAutoSessionTracking = true`) |
| `client_report` | Sí, solo si hubo descartes | Sí | Sí | Sí |
| `transaction` o `span` | Nada sin `tracesSampleRate`. Con él, `span`. `transaction` solo con `traceLifecycle:'static'` | Igual | Nada sin `traces_sample_rate`. Con él, solo `span` | Nada sin `tracesSampleRate`. Con él, `span` |
| Replay | Solo con `replayIntegration` y sus tasas de muestreo | No aplica | No aplica | Solo con `replay.sessionSampleRate` u `onErrorSampleRate` |
| `profile_chunk` | Solo con `profileSessionSampleRate` | Igual | Solo con `profile_session_sample_rate` | No por defecto |
| `log` | Al usar `Sentry.logger.*` o `consoleLoggingIntegration` | Igual (también Pino) | Al usar la API | Al usar; la integración de logging reenvía por defecto |
| `feedback` | Solo con `feedbackIntegration` o `captureFeedback` | Solo por API | Solo por API | Solo al usar el formulario o la API |
| `attachment` | Solo si el código añade adjuntos | Igual | Igual | `attachScreenshot` y `attachViewHierarchy` son `false`; al activarlos van como adjuntos |
| `check_in` | No | Al usar `captureCheckIn` o `withMonitor` | Al usar `monitor` | Sin soporte en 10.7.0 |

Fuentes por columna:

- browser y vue: https://github.com/getsentry/sentry-javascript/blob/11.23.0/packages/browser/src/sdk.ts, `…/browser/src/integrations/browsersession.ts`, `…/core/src/types/options.ts` y `…/vue/src/sdk.ts`. Vue son los valores por defecto de browser más `vueIntegration`.
- node: https://github.com/getsentry/sentry-javascript/blob/11.23.0/packages/node/src/sdk/index.ts y `…/node/src/integrations/http/httpServerIntegration.ts`.
- Python: https://github.com/getsentry/sentry-python/blob/3.0.2/sentry_sdk/consts.py y `…/sentry_sdk/integrations/wsgi.py`.
- Flutter: https://github.com/getsentry/sentry-dart/blob/10.7.0/packages/flutter/lib/src/sentry_flutter_options.dart y `…/packages/dart/lib/src/envelope/sentry_envelope_item.dart`.

**Mínimo que el servidor debe aceptar el primer día:** `event`, `session`, `sessions`, `client_report`, `span` (v2), `transaction`, `log`, `attachment`, `feedback`, `user_report` y `check_in`. El resto se salta y se responde 200.

Dos consecuencias para rabbit-tracer:

- Los proyectos de JS solo mandan sesiones si definen `release`. La salud de releases depende de que cada proyecto lo configure.
- Flutter no tiene check-ins en el SDK. Para trabajos programados sirve la URL de ping, que funciona desde cualquier lenguaje.

### 4.8 Subida de sourcemaps y símbolos

- **Quién sube.** El paquete `@sentry/cli` de npm (4.6.0) es ahora un CLI nuevo en TypeScript con binario `sentry`; el clásico en Rust quedó en el dist-tag `old` (3.8.3). `@sentry/vite-plugin` 11.23.0 usa el CLI nuevo. `sentry_dart_plugin` 3.6.0 descarga el `sentry-cli` clásico 3.8.2. Los dos clientes usan `Authorization: Bearer <token>` y el mismo protocolo.
- **Protocolo chunk-upload:**
  1. `GET /api/0/organizations/{org}/chunk-upload/` devuelve `url, chunkSize, chunksPerRequest (64), maxRequestSize (32 MiB), maxFileSize, concurrency (8), hashAlgorithm ("sha1"), compression (["gzip","zstd"]), accept`.
  2. `POST` de ensamblado; el servidor responde `{state: not_found|created|assembling|ok|error, missingChunks, detail}`.
  3. `POST` multipart de los chunks que faltan a `url`, en el campo `file` o en el campo antiguo `file_gzip`.
  4. Se repite el `POST` de ensamblado hasta `ok` o `created`.
- **Sourcemaps:** un ZIP "artifact bundle" con `manifest.json`; cada archivo lleva `type` (`minified_source` o `source_map`) y la cabecera `debug-id`. Se ensambla en `POST /api/0/organizations/{org}/artifactbundle/assemble/` con `{checksum, chunks, projects, version?, dist?}`. El release es opcional porque el enlace va por debug ID.
- **Símbolos** (ProGuard, mapa de ofuscación de Dart, dSYM y ELF): `POST /api/0/projects/{org}/{project}/files/difs/assemble/` con el cuerpo `{<sha1 total>: {name, chunks, debug_id?}}`.
- **Releases y deploys:** `/api/0/organizations/{org}/releases/`, `…/releases/{version}/`, `…/{version}/commits/` y `…/{version}/deploys/`.
- **Comandos del plugin de Flutter:** `debug-files upload`, `dart-symbol-map upload`, `sourcemaps inject` y `upload --release --dist`, `releases new`, `finalize` y `set-commits`.

Fuentes: https://github.com/getsentry/cli/blob/main/packages/cli/src/lib/api/chunk-upload.ts, https://github.com/getsentry/sentry/blob/master/src/sentry/api/endpoints/chunk.py, https://github.com/getsentry/sentry-cli/blob/3.8.3/src/api/mod.rs y https://github.com/getsentry/sentry-dart-plugin/blob/main/lib/sentry_dart_plugin.dart

## 5. Licencias de las librerías Rust reutilizables

Esta sección describe lo que dice el texto de cada licencia. No es asesoría legal. Cada licencia se leyó hoy en el archivo LICENSE crudo del repositorio, en `https://crates.io/api/v1/crates/<nombre>` o en `https://api.github.com/repos/<org>/<repo>`.

**Resumen.** Las librerías de bajo nivel (`symbolic`, `sourcemap`, `sentry-types`, `js-source-scopes`, `rust-minidump`, `proguard`, `debugid`, `ophio`) son MIT, BSD de 3 cláusulas o Apache-2.0, y se pueden usar sin restricción de competencia. Relay, el monolito de Sentry, Symbolicator (desde 25.11.1) y sentry-cli (desde 3.0.0) son FSL: permiten el uso interno, pero su texto excluye ofrecer un producto comercial que los sustituya.

### 5.1 Tabla de licencias

| Librería | Licencia textual hoy | URL verificada | Versión y fecha | En crates.io | Veredicto |
| --- | --- | --- | --- | --- | --- |
| getsentry/relay (todos los crates `relay-*`) | FSL-1.1-Apache-2.0 | https://raw.githubusercontent.com/getsentry/relay/master/LICENSE.md y cada `relay-*/Cargo.toml` | 26.11.0, 15-nov-2026 | No (`publish = false`), solo por git | La versión actual, solo para uso interno. Los tags hasta 24.11.1 ya son Apache-2.0: se pueden usar con condiciones |
| getsentry/symbolic (`symbolic`, `-common`, `-debuginfo`, `-sourcemapcache`, `-symcache`, `-il2cpp`, `-cfi`, `-ppdb`, `-demangle`, `-unreal`) | MIT | https://raw.githubusercontent.com/getsentry/symbolic/master/LICENSE | 13.9.0 estable, 9-jul-2026; 14.0.0-alpha.6, 4-dic-2026 | Sí | Se puede usar |
| getsentry/rust-sourcemap (`sourcemap`) | BSD-3-Clause | https://raw.githubusercontent.com/getsentry/rust-sourcemap/master/LICENSE | 9.3.2, 20-ene-2026 | Sí | Se puede usar |
| getsentry/sentry-rust (`sentry`, `sentry-core`, `sentry-types`) | MIT | https://raw.githubusercontent.com/getsentry/sentry-rust/master/LICENSE | 0.49.6, 16-nov-2026 | Sí | Se puede usar. El parser de envelopes es estricto (nota 5.2) |
| `js-source-scopes` | Apache-2.0 | https://raw.githubusercontent.com/getsentry/js-source-scopes/master/LICENSE | 0.7.3, 27-ago-2026 | Sí | Se puede usar |
| rust-minidump (`minidump`, `-processor`, `-unwind`, `-common`, `breakpad-symbols`) | MIT | https://raw.githubusercontent.com/rust-minidump/rust-minidump/main/LICENSE | 0.28.1, 4-dic-2026 | Sí | Se puede usar |
| getsentry/symbolicator | FSL-1.1-MIT desde 25.11.1; MIT hasta 25.11.0 | https://raw.githubusercontent.com/getsentry/symbolicator/master/LICENSE.md y https://raw.githubusercontent.com/getsentry/symbolicator/25.11.0/LICENSE | 26.11.0, 17-nov-2026 | No | El tag 25.11.0 (MIT) se puede correr como servicio aparte. El actual, uso interno; ambiguo si se ofrece a terceros |
| getsentry/sentry (monolito) | FSL-1.1-Apache-2.0 | https://raw.githubusercontent.com/getsentry/sentry/master/LICENSE.md | 26.11.0, 15-nov-2026 | n/a | No copiar código actual a un producto que compita (ver 5.3) |
| getsentry/ophio (crate `rust-ophio`, PyPI `sentry-ophio`) | Apache-2.0 | https://raw.githubusercontent.com/getsentry/ophio/master/LICENSE | PyPI 1.3.1, 23-oct-2026 | No (`publish = false`), solo por git | Se puede usar por git o copiando con el aviso de Apache |
| getsentry/rust-proguard (`proguard`) | BSD-3-Clause | https://raw.githubusercontent.com/getsentry/rust-proguard/master/LICENSE | 5.10.5, 16-oct-2026 | Sí | Se puede usar |
| `debugid` | Apache-2.0 | https://raw.githubusercontent.com/getsentry/rust-debugid/master/LICENSE | 0.8.0, 26-abr-2022 | Sí | Se puede usar |
| getsentry/sentry-cli | FSL-1.1-MIT desde 3.0.0; BSD-3-Clause hasta 2.58.x | https://raw.githubusercontent.com/getsentry/sentry-cli/master/LICENSE y https://raw.githubusercontent.com/getsentry/sentry-cli/2.58.2/LICENSE | 3.8.3, 5-dic-2026 | No | Que los usuarios lo usen como cliente no es problema. No incrustar código de 3.0.0 en adelante |
| `sentry-release-parser` | Apache-2.0 | crates.io | 1.4.0, 17-nov-2025 | Sí | Se puede usar |
| `uaparser` | MIT | crates.io | 0.6.4, 11-jun-2024 | Sí | Se puede usar |
| `woothee` | Apache-2.0 | crates.io | 0.13.0, 31-oct-2021 | Sí | Se puede usar; sin releases desde 2021 |
| `maxminddb` | ISC | crates.io | 0.33.0, 12-nov-2026 | Sí | Se puede usar (la base GeoLite2 tiene su propia licencia, no consultada) |
| GlitchTip backend | MIT ("Copyright (c) 2019 GlitchTip") | https://gitlab.com/glitchtip/glitchtip-backend/-/raw/master/LICENSE | 7.0.0, 9-nov-2026 | n/a | Se puede portar con atribución |
| Bugsink | PolyForm Shield 1.0.0, más `ee/LICENSE` propia y `sentry/` en BSD-3 | https://raw.githubusercontent.com/bugsink/bugsink/main/LICENSE | 2.7.1, 26-nov-2026 | n/a | No portar a un producto que compita, tampoco si es gratuito |

### 5.2 Notas por librería

**Relay.** Todos los crates revisados (`relay-event-schema`, `relay-event-normalization`, `relay-pii`, `relay-protocol`, `relay-common`, `relay-filter`, `relay-sampling`, `relay-cabi`, `relay-pattern`, `relay-ua`, `relay-server`) declaran `license-file = "../LICENSE.md"` y `publish = false`. Ninguno tiene una licencia distinta ni está en crates.io.

- La conversión es por versión. El LICENSE dice: "We hereby irrevocably grant you an additional license to use the Software under the Apache License, Version 2.0 that is effective on the second anniversary of the date we make the Software available".
- La FAQ de https://fsl.software lo precisa: "The two year timeframe applies to each software version that is made available. Methods of making software available include pushing a Git commit, publishing a package to a repository…".
- El tag utilizable hoy es **24.11.1** (publicado el 26-nov-2024, Apache-2.0 desde el 26-nov-2026). En ese tag ya existen `relay-event-schema`, `relay-event-normalization`, `relay-pii`, `relay-protocol`, `relay-filter`, `relay-sampling` y `relay-ua`.
- El costo de fijar una versión vieja: no llegan correcciones ni ítems nuevos del protocolo (logs, spans v2) hasta que cumplan dos años, y el árbol de dependencias es grande.
- Definición literal de uso competidor: "A Competing Use means making the Software available to others in a commercial product or service that: 1. substitutes for the Software; 2. substitutes for any other product or service we offer using the Software that exists as of the date we make the Software available; or 3. offers the same or substantially similar functionality as the Software."
- El uso interno está permitido de forma expresa ("for your internal use and access"). Un rastreador propio para los 20 proyectos del mismo dueño entra ahí.
- Ofrecerlo a terceros como servicio comercial encaja en la definición, sobre todo por el punto 2, porque Sentry SaaS usa Relay.
- Dos ambigüedades. "Commercial" no está definido, así que un proyecto gratuito no es claramente comercial. Y aunque sea gratuito, los términos de la FSL siguen a toda copia o derivado, de modo que un proyecto que incluya Relay actual no se podría publicar entero como MIT o Apache.

**sentry-types como parser del servidor** (leído en `sentry-types/src/protocol/envelope.rs`, tag 0.49.6):

- Modela `event`, `session`, `sessions`, `transaction`, `attachment`, `check_in`, `log`, `trace_metric` y `client_report`.
- No modela `span`, `profile`, `profile_chunk`, `replay_event`, `replay_recording`, `user_report`, `feedback`, `statsd`, `security` ni `minidump`.
- El enum `EnvelopeItemType` no tiene variante `#[serde(other)]`. Un tipo de ítem desconocido hace fallar `Envelope::from_slice` para el envelope entero.
- Consecuencia: conviene escribir un parser propio de tramas (cabecera, ítems, `length`) que tolere tipos desconocidos, y reutilizar de `sentry-types` solo los structs de payload (`Event`, `Transaction`, `SessionUpdate`, `SessionAggregates`, `MonitorCheckIn`, `ClientReport`, `Log`). No se probó cuánto toleran esos structs los payloads de otros SDK.

**Symbolicator.** El cambio de licencia fue el 21-nov-2025. No hay cifra oficial de memoria. Para sourcemaps de JavaScript no hace falta: `sourcemap` o `symbolic-sourcemapcache` lo resuelven dentro del proceso. Para Flutter bastan `symbolic-debuginfo`, `symbolic-symcache` y `proguard`.

**sentry-cli.** Pasó a FSL-1.1-MIT en la versión 3.0.0. GlitchTip lo confirma en su post de 6.1 ("Sentry-cli recently switched to a non-free license") y por eso publica `glitchtip-cli` con licencia MIT.

**PII.** No se encontró un crate maduro e independiente para limpiar datos personales. `relay-pii` es FSL, y Apache-2.0 en el tag 24.11.1.

### 5.3 Efecto de la FSL sobre el algoritmo de agrupación

El código actual de `src/sentry/grouping/` y las tablas de reglas `enhancement-configs/*.txt` están bajo FSL-1.1-Apache-2.0. Copiarlos o traducirlos línea por línea a Rust produce una obra derivada sujeta a la FSL. Eso es compatible con el uso interno y encaja en "Competing Use" si el producto se ofrece comercialmente.

Hay tres fuentes permisivas verificadas:

1. **El último commit de Sentry bajo BSD de 3 cláusulas**: `7c92c4fa2b6b9f214764f48c82594acae1549e52`, del 6-nov-2019, justo antes del cambio a BSL. Ya contiene las estrategias `newstyle:2019-05-08` y `newstyle:2019-10-29`, `enhancer.py`, `fingerprinting.py`, `component.py`, `variants.py`, `src/sentry/stacktraces/` y las tablas `common@2019-03-23.txt` y `legacy@2019-03-12.txt`. Bugsink incluye código de Sentry de 2019 con esta misma licencia.
2. **Versiones que ya se convirtieron a Apache-2.0**: todo hasta el tag **24.11.1** de Sentry (26-nov-2024). Ahí están `newstyle:2023-01-11`, `enhancer/`, `fingerprinting/`, `parameterization.py` y `newstyle@2023-01-11.txt`.
3. **getsentry/ophio**, Apache-2.0: los enhancers ya escritos en Rust (`rust/src/enhancers/`: actions, cache, families, frame, grammar, matchers, rules). Sentry lo usa hoy en producción. Cubre los enhancers y las reglas de stack trace, no las estrategias ni las variantes. Su README avisa que no garantiza semver y que es código "not intended for usage outside of Sentry".

Sobre reimplementar a partir de la documentación: la sintaxis de las reglas de huella y de stack trace está documentada en público (https://docs.sentry.io/concepts/data-management/event-grouping/fingerprint-rules/ y https://docs.sentry.io/concepts/data-management/event-grouping/stack-trace-rules/, leídas hoy por resumen) y es además el formato que escribe el usuario. Los repos de documentación también son FSL, así que copiar su texto cae bajo la FSL. Implementar el comportamiento que describen es una actividad distinta de copiar código; el texto de la licencia no lo regula de forma expresa y el límite depende del derecho de autor aplicable.

**La ruta con menos ambigüedad:** estrategias y variantes desde el commit BSD de 2019 o desde el tag 24.11.1, enhancers desde ophio, conservando los avisos de copyright y el NOTICE. Lo posterior, como la tabla `all-platforms@2026-01-20`, queda fuera hasta que cumpla dos años. La alternativa más simple es portar la agrupación de GlitchTip (MIT), que es un md5 de la huella o de título, culprit y tipo, y mejorarla con normalización de mensajes al estilo de Bugsink, reimplementada sin copiar su código.

### 5.4 Clones que ya existen en Rust y Go

Las funciones y cifras de memoria son las que cada proyecto publica en su README; no se probaron.

| Proyecto | Lenguaje | Licencia | Estrellas y último push | Base de datos | Qué anuncia | Memoria publicada |
| --- | --- | --- | --- | --- | --- | --- |
| [rustrak/rustrak](https://github.com/rustrak/rustrak) | Rust | AGPL-3.0, con CLA | 2,106; 6-dic-2026 (v0.38.1) | SQLite, PostgreSQL opcional | Errores, rendimiento, logs, salud de releases, sourcemaps, alertas, MCP, plugins, PWA | Pico menor a 60 MB con ráfaga de 20,000 eventos a unos 5,000 por segundo |
| [gotempsh/temps](https://github.com/gotempsh/temps) | Rust | MIT o Apache-2.0 | 973; 6-dic-2026 | PostgreSQL | Plataforma de despliegue con rastreo de errores compatible con Sentry | No publicada |
| [urgentry/urgentry](https://github.com/urgentry/urgentry) | Go | FSL-1.1-ALv2 | 101; 19-ago-2026 (v0.2.12) | Modo Tiny con SQLite | Issues con merge, logs, trazas, replay, profiling, alertas, cron | Tiny: pico de 52 MB a 400 eventos por segundo |
| [biosshot/metric](https://github.com/biosshot/metric) | Rust | MIT | 67; 12-nov-2026 | MongoDB o PostgreSQL | Errores, logs, trazas, sesiones, check-ins, feedback, adjuntos, replay, scrubbing obligatorio, uptime | Perfil mínimo de 1 vCPU y 1 GiB |
| [TheHoltz/errex](https://github.com/TheHoltz/errex) | Rust | AGPL-3.0 | 34; 28-oct-2026 | SQLite | Huella, WebSocket, regresiones, webhooks; sin sourcemaps; alfa | 7 MB en reposo |
| [OpenFault/openfault](https://github.com/OpenFault/openfault) | Rust | MIT | 11; 29-nov-2026 | SQLite | MCP, alertas, app de iOS, respaldos a S3 o R2; "not ready for production" | Menos de 100 MB |
| [edde746/bugs](https://github.com/edde746/bugs) | Rust | GPL-3.0 | 5; 22-oct-2026 | SQLite | Errores, rendimiento, feedback, sourcemaps, releases, retención | Unos 3 MB en reposo |
| [lebe-dev/soika](https://github.com/lebe-dev/soika) | Rust | MIT | 4; 6-dic-2026 | SQLite o PostgreSQL | Issues, OIDC, passkeys, equipos | No publicada |
| [fuenfwerk/faultline](https://github.com/fuenfwerk/faultline) | Go | AGPL-3.0 | 2; 6-dic-2026 | PostgreSQL | Eventos, transacciones, spans, adjuntos, sourcemaps, parte de `/api/0/` para sentry-cli, MCP | No publicada |

Otros con menos de 11 estrellas vistos y no revisados: `darkspock/gosnag` (Go, MIT), `hauju/thermite-rs` (Rust, AGPL-3.0), `PhilHem/drillip` (Go, sin licencia), `anbraten/bugslide`.

Lo que sale de esta tabla:

- **Rustrak** es el competidor directo más maduro en Rust. Su parser (`apps/server/src/ingest/envelope.rs`) acepta `event`, `transaction`, `log`, `trace_metric`, `check_in`, `feedback`, `user_report`, `attachment`, `span`, `session`, `sessions` y `security`. Usa `symbolic-debuginfo`, `symbolic-symcache`, `sourcemap`, `proguard` y `sentry-types` 0.49.6. Su changelog dice haber portado `parameterization.py` de Sentry. Al ser AGPL-3.0 con CLA, se puede correr tal cual, pero no se puede tomar su código para un proyecto con otra licencia.
- **Ningún clon depende de los crates de Relay.** Todos usan la misma media docena de crates permisivos: `symbolic-*`, `sourcemap`, `js-source-scopes`, `proguard`, `minidump-processor` y a veces `sentry-types`.
- Antes de escribir rabbit-tracer conviene probar Rustrak y Telebugs una tarde. Si alguno cubre lo que se necesita, la decisión pasa a ser construir contra adoptar.

## 6. Lista priorizada: qué agregar que GlitchTip no tiene

El orden pondera el valor para una sola persona con unos 20 proyectos web y un servidor chico contra el costo de construirlo. Costo: **S** son días, **M** es de una a tres semanas, **L** es más de un mes. Varias funciones salen baratas porque los SDK ya mandan el dato y GlitchTip lo tira (ver secciones 1 y 4).

| # | Función | Valor | Costo | Quién la hace mejor y cómo |
| --- | --- | --- | --- | --- |
| 1 | Regresiones, "resuelto en el próximo release" y reapertura automática | Alto | S | **Bugsink**: un issue resuelto en un release que vuelve a ocurrir después de ese release es una regresión y alerta; "resuelto en el próximo release" calla las alertas hasta el despliegue. **Telebugs** reabre y avisa |
| 2 | Silencio condicional y aviso por tasa | Alto | S | **Bugsink**: silenciar por tiempo o "avísame solo si pasan más de 5 al día". **Better Stack**: silenciar las próximas 1,000 ocurrencias. **Honeybadger**: avisar solo si pasa más de 10 veces en una hora |
| 3 | Filtros de entrada con contador de lo descartado | Alto | S | **Sentry**: interruptores para extensiones de navegador, crawlers, localhost, navegadores viejos, errores de hidratación y ChunkLoadError, más patrones glob por mensaje, release y dominio de origen; gráfica de descartes por causa. **PostHog** añade reglas de supresión con prueba previa |
| 4 | Agrupación mejor que md5 de título y tipo | Alto | M | **Sentry**: huella del SDK, luego frames in-app del stack trace, luego tipo y valor, luego mensaje; reglas incorporadas para chunks e hidratación; DSL de reglas editable. **Bugsink**: normaliza IP, UUID, números y fechas del mensaje y muestra en una pestaña por qué se agrupó. Los enhancers ya existen en Rust (ophio, Apache-2.0) |
| 5 | Crons: aceptar `check_in` del SDK, URL de ping y envoltorio de comando | Alto | S a M | **Honeybadger**: horario simple o cron con zona horaria y gracia; `hb run -- comando` manda salida, código y duración. **Sentry**: el check-in puede crear o actualizar el monitor (`monitor_config`), así que el horario vive en el código |
| 6 | Salud de releases con las sesiones que ya llegan | Alto | M | **Sentry**: sesiones por carga de página o por petición, porcentaje de sesiones y usuarios sin crash, adopción por versión. **BugSnag**: umbral objetivo y crítico por proyecto con semáforo por release. Flutter manda sesiones siempre; JS, Node y Python solo si el proyecto define `release` |
| 7 | MCP con alcance y permisos, y prompt "usar con un agente" | Alto | S a M | **Sentry**: alcance por proyecto en la URL y grupos de herramientas que se apagan; herramientas para notas, tags, breadcrumbs, eventos descartados y crear DSN. **AppSignal** y **Honeybadger**: tokens por herramienta y modo de solo lectura. **Telebugs** y **Better Stack**: prompt de investigación listo para copiar |
| 8 | Arreglo automático delegado a un agente propio | Alto | M | **Sentry Seer**: corre solo con 10 eventos o más en los últimos 14 días; se elige dónde parar (causa raíz, plan o PR); cede la escritura a Claude Code. **Rollbar Resolve**: corre los tests antes de abrir el PR. En el clon no hace falta un LLM en el servidor: basta una cola de "issues listos para agente" que un agente local consuma por MCP |
| 9 | Retención por relevancia, límites por proyecto y guardas de disco | Alto | M | **Bugsink**: conserva menos eventos de los issues que más se repiten y de los más viejos, en vez de borrar por fecha; límites por proyecto en ventanas de 5 minutos y 1 hora con respuesta 429. **Telebugs**: guardas de disco libre y uso por proyecto |
| 10 | Deploys con sospechoso | Medio a alto | S el deploy, M el commit | **Rollbar**: el CI llama una API en cada deploy; el sospechoso es el último deploy antes de la primera ocurrencia; opción de resolver todo lo activo al desplegar. **Sentry**: consulta el `blame` de la línea del frame y señala el commit si tiene menos de un año |
| 11 | Aviso por escalada o anomalía de volumen | Medio a alto | S a M | **Sentry**: fórmula pública con la semana anterior (límite de pico y límite para ráfagas). **AppSignal**: máquina de estados con warm-up y cooldown que solo notifica al abrir y al cerrar. **Honeybadger**: línea base horaria por proyecto |
| 12 | Adjuntos: capturas y jerarquía de vistas de Flutter | Medio a alto | S a M | **Sentry**: muestra la captura y el árbol de widgets junto al evento. GlitchTip descarta el ítem `attachment` |
| 13 | Bandeja de feedback del usuario con captura | Medio | S | **Sentry**: widget del SDK con captura de pantalla, bandeja con resolver y asignar, enlace al issue. El servidor ya recibe el ítem `feedback`; falta la bandeja. **Honeybadger** liga el formulario al error |
| 14 | Prioridad automática del issue | Medio | S | **Sentry**: alta para error y fatal, media para warning, baja para info; sube sola si el issue escala; el cambio manual la congela |
| 15 | Uptime con menos ruido y status page | Medio | S | **Sentry**: crea el monitor del hostname más visto en los errores, abre tras 3 fallos seguidos y cierra con 1 éxito, y acepta aserciones sobre cabeceras y JSON. **Better Stack** y **AppSignal** dan status page pública |
| 16 | Resumen diario o semanal | Medio | S | **BugSnag**: resumen de estabilidad por correo. En el clon, un texto corto por proyecto: issues nuevos, regresiones, sesiones sin crash y monitores caídos |
| 17 | Búsqueda estructurada y SQL de solo lectura | Medio | S | **Telebugs**: `is:unresolved environment:production tags.component:api`. **Rollbar RQL**: `SELECT` sobre ocurrencias y deploys con rutas JSON. Con SQLite o PostgreSQL es exponer vistas de solo lectura |
| 18 | Mostrar lo que el SDK descartó (client reports) | Medio a bajo | S | **Sentry**: estadísticas de eventos descartados por causa y herramienta `find-dropped-events` en su MCP. GlitchTip tira el ítem `client_report` |
| 19 | CLI de operación | Medio | S a M | **Telebugs**: `setup`, `update` que conserva la versión previa, `data backup` verificado y `password reset` |
| 20 | Session replay solo cuando hay error | Medio | L | **Sentry**: guarda 60 segundos en memoria y los sube solo si hay error; enmascara todo el texto por defecto. **Highlight**: rrweb con red y consola en la misma línea de tiempo. Es lo más caro en disco y en interfaz |

**Lo que no conviene copiar ahora:**

- Reglas de propiedad y CODEOWNERS: sirven para repartir entre equipos, y aquí hay una sola persona.
- Guardias y gestión de incidentes (Better Stack): mismo motivo.
- Perfiles: mucho volumen y una interfaz cara para poco uso en proyectos chicos.
- Agrupación con embeddings (Sentry): exige un modelo y un índice vectorial. La normalización de mensajes y las reglas incorporadas dan casi todo el beneficio sin eso.
- Lenguaje de consulta propio (BadgerQL): cuesta un parser; el SQL de solo lectura cubre el caso.

**Tres lecciones de arquitectura que salen de los clones:**

- **Ingesta en dos fases** (Rustrak): el endpoint valida, escribe el envelope a disco y responde 200; otra tarea hace el trabajo de base de datos. Un pico de tráfico no se convierte en timeouts dentro de las apps.
- **Un proceso con SQLite** (Bugsink, Telebugs, Rustrak): Bugsink midió 1.5 millones de eventos al día en 2 vCPU y 4 GB.
- **Prueba diferencial** (Telebugs): empezar por el parser de envelopes y comparar su salida contra la implementación anterior con la misma entrada. Aquí la referencia sería el GlitchTip que ya corre.

## 7. Lo que no se verificó

**General**

- El buscador estuvo limitado toda la sesión. La lista de clones sale de la búsqueda de GitHub y puede omitir proyectos en GitLab o Codeberg.
- Lo marcado "leído por resumen" pasó por un modelo pequeño que resume la página. Ese resumen puede omitir o deformar detalles.
- Las cifras de memoria y rendimiento de Bugsink, Telebugs, Rustrak y los demás clones son las que publica cada proyecto. No se probó ninguno.

**GlitchTip**

- No confirmé en el código si tiene filtros de entrada, silencio condicional o límites por proyecto. En la matriz van con un punto.
- No vi qué muestra la interfaz para el feedback del usuario.
- Los precios de sus planes de pago no aparecieron en el texto de la página.
- Los destinos de alerta Teams, ntfy y Zulip salen de un resultado de búsqueda de un tercero.

**Sentry**

- Profiling y Trace Explorer: no abrí su documentación.
- Integraciones de alertas: la página general solo nombra Slack, correo, PagerDuty, webhooks y Jira. La lista completa (Discord, Teams, GitHub, Linear) es recordada.
- Adjuntos y errores por feature flag en Sentry: recordados.
- La lista de herramientas del MCP está cortada en 101 archivos; faltan las que empiezan por letras posteriores a la g, además de las de búsqueda.
- La tarifa nueva de Seer por créditos no está publicada con cifras; la calculadora de precios dice que la estimación de Seer no está disponible.

**Competidores (agente delegado)**

- Fecha de apagado de Highlight (28-feb-2026): solo por un tercero.
- Desde cuándo Better Stack acepta el SDK de Sentry: no encontrado; se recuerda 2025.
- Que Rollbar, Honeybadger, BugSnag y AppSignal no aceptan el SDK de Sentry: recordado, no buscado.
- PostHog: no se vio una etiqueta de disponibilidad general, y la falta de compatibilidad con el SDK de Sentry se infiere por ausencia.
- SigNoz sin SDK de Sentry: inferido. Requisitos mínimos de OpenObserve: no verificados.
- Flare, Grafana Faro, Uptime Kuma, Healthchecks.io, OpenReplay, Errbit y Exceptionless: no revisados.

**Protocolo (agente delegado)**

- El `Content-Type` real del navegador: el código del SDK no fija cabeceras. Que el navegador ponga `text/plain;charset=UTF-8` es el comportamiento estándar de fetch, no se midió.
- Flutter Web: no se confirmó si el envelope sale por el transporte de Dart, que sí provocaría un preflight de CORS, o por el SDK de JS embebido.
- iOS (sentry-cocoa): no se revisó su transporte ni sus reintentos. Lo de "solo 200" está verificado solo en Android.
- Que Flutter rellene solo el `release` con paquete, versión y build: recordado.
- De dónde saca Node el release (`SENTRY_RELEASE` y variables de CI): se vieron las llamadas, no el contenido.
- La fórmula exacta de sesiones sin crash: la documentación solo la define con palabras.
- Los endpoints antiguos de archivos de release (`/releases/{version}/files/`): no revisados. Un CLI 2.x viejo podría usarlos.
- Los límites de tamaño son los de la documentación; no se contrastaron con los valores por defecto de Relay.
- El formato de `replay_video` y la respuesta de `/minidump/`: no leídos.

**Licencias (agente delegado)**

- No se pudo abrir la plantilla de la FSL en fsl.software. El texto citado es el del `LICENSE.md` de Relay; la FAQ sí se leyó.
- Las fechas de conversión a Apache-2.0 usan la fecha de publicación del release en GitHub, no la del commit del tag.
- Memoria de Symbolicator: sin cifra oficial.
- No se probó cuánto toleran los structs de `sentry-types` los payloads de otros SDK.
- No se leyeron `ee/LICENSE` de Bugsink, el CLA de Rustrak, ni la licencia de la base GeoLite2.

