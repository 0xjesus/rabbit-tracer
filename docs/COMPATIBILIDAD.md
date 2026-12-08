# Compatibilidad con SDK reales

Matriz de la PLAN 6.3. Cada SDK se instala con su gestor de paquetes y manda datos reales a un rabbit-tracer local; se
verifica lo que quedó guardado en la base.

- **Cómo se corre:** `compat/run-compat.sh [fuente ...]`. Verifica `compat/tools/verify_compat.py` y arma esta
  tabla `compat/tools/matrix_md.py compat/results/compat-<fecha>.jsonl`.
- **Última corrida:** 7 de diciembre de 2026, rabbit-tracer de la fase 1, Postgres 18 de desarrollo, máquina de pruebas con load 7
  a 9.

## Qué se comprueba por SDK

| Comprobación | Qué quiere decir |
|---|---|
| Respuestas 2xx | Toda petición del SDK recibió 200 o 201 (registro de accesos del servidor, `RT_ACCESS_LOG=1`). |
| Eventos guardados | Los eventos (`event` y `store`) que ese SDK mandó en el corpus de la fase 0 son los que quedaron en `events`. |
| Escenarios | Cada escenario etiquetado (`scenario`) tiene su evento guardado. |
| Nivel, release, entorno, usuario | El nivel, `release`, `environment` y `user.id` guardados son los que mandó el SDK. |
| Feedback | Los `feedback` y `user_report` quedaron en `user_reports`. |
| Sin reintentos | Ningún `event_id` llegó dos veces (contador de duplicados en 0). |
| SDK sin errores | La salida del SDK no trae errores ni avisos de envío. Se ignoran el aviso de configuración de sentry-sdk 3, la línea de arranque del cliente propio y los escenarios que la versión del SDK no soporta. |
| Respeta 429 | Con el proyecto limitado, el primer envío recibe 429 con `Retry-After` y `X-Sentry-Rate-Limits`. Tras una pausa de 1 s, el SDK no manda los 3 eventos siguientes. |

## Matriz

| SDK (corpus) | Respuestas 2xx | Eventos guardados | Escenarios | Nivel, release, entorno, usuario | Feedback | Sin reintentos | SDK sin errores | Respeta 429 |
|---|---|---|---|---|---|---|---|---|
| node-11 (node-11.23.0) | ok | ok (15 guardados de 15 enviados) | ok (14 de 14) | ok | ok (1 guardados de 1 enviados) | ok | ok | ok (2 peticiones en la primera ráfaga (todas 429), 0 después de la pausa) |
| node-8 (node-8.55.2) | ok | ok (15 guardados de 15 enviados) | ok (14 de 14) | ok | ok (1 guardados de 1 enviados) | ok | ok | ok (2 peticiones en la primera ráfaga (todas 429), 0 después de la pausa) |
| node-7 (node-7.120.4) | ok | ok (15 guardados de 15 enviados) | ok (14 de 14) | ok | ok (0 guardados de 0 enviados) | ok | ok | ok (2 peticiones en la primera ráfaga (todas 429), 0 después de la pausa) |
| browser-11 (browser-11.23.0) | ok | ok (7 guardados de 7 enviados) | ok (6 de 6) | ok | ok (1 guardados de 1 enviados) | ok | ok | ok (3 peticiones en la primera ráfaga (todas 429), 0 después de la pausa; el SDK registró: ['POST http://127.0.0.1:7286/api/1/envelope/?sentry_version=7&sentry_key=0123456789abcdef0123456789abcdef&sentry_client=sentry.javascript.browser%2F11.23.0 429 (Too Many Requests)', 'POST http://127.0.0.1:7286/api/1/envelope/?sentry_version=7&sentry_key=0123456789abcdef0123456789abcdef&sentry_client=sentry.javascript.browser%2F11.23.0 429 (Too Many Requests)', 'POST http://127.0.0.1:7286/api/1/envelope/?sentry_version=7&sentry_key=0123456789abcdef0123456789abcdef&sentry_client=sentry.javascript.browser%2F11.23.0 429 (Too Many Requests)']) |
| browser-7 (browser-7.120.4) | ok | ok (7 guardados de 7 enviados) | ok (6 de 6) | ok | ok (0 guardados de 0 enviados) | ok | ok | ok (3 peticiones en la primera ráfaga (todas 429), 0 después de la pausa; el SDK registró: ['POST http://127.0.0.1:7286/api/1/envelope/?sentry_key=0123456789abcdef0123456789abcdef&sentry_version=7&sentry_client=sentry.javascript.browser%2F7.120.4 429 (Too Many Requests)', 'POST http://127.0.0.1:7286/api/1/envelope/?sentry_key=0123456789abcdef0123456789abcdef&sentry_version=7&sentry_client=sentry.javascript.browser%2F7.120.4 429 (Too Many Requests)', 'POST http://127.0.0.1:7286/api/1/envelope/?sentry_key=0123456789abcdef0123456789abcdef&sentry_version=7&sentry_client=sentry.javascript.browser%2F7.120.4 429 (Too Many Requests)']) |
| vue-11 (vue-11.23.0) | ok | ok (8 guardados de 8 enviados) | ok (6 de 6) | ok | ok (1 guardados de 1 enviados) | ok | ok | ok (3 peticiones en la primera ráfaga (todas 429), 0 después de la pausa; el SDK registró: ['POST http://127.0.0.1:7286/api/1/envelope/?sentry_version=7&sentry_key=0123456789abcdef0123456789abcdef&sentry_client=sentry.javascript.vue%2F11.23.0 429 (Too Many Requests)', 'POST http://127.0.0.1:7286/api/1/envelope/?sentry_version=7&sentry_key=0123456789abcdef0123456789abcdef&sentry_client=sentry.javascript.vue%2F11.23.0 429 (Too Many Requests)', 'POST http://127.0.0.1:7286/api/1/envelope/?sentry_version=7&sentry_key=0123456789abcdef0123456789abcdef&sentry_client=sentry.javascript.vue%2F11.23.0 429 (Too Many Requests)']) |
| vue-7 (vue-7.120.4) | ok | ok (8 guardados de 8 enviados) | ok (6 de 6) | ok | ok (0 guardados de 0 enviados) | ok | ok | ok (3 peticiones en la primera ráfaga (todas 429), 0 después de la pausa; el SDK registró: ['POST http://127.0.0.1:7286/api/1/envelope/?sentry_key=0123456789abcdef0123456789abcdef&sentry_version=7&sentry_client=sentry.javascript.vue%2F7.120.4 429 (Too Many Requests)', 'POST http://127.0.0.1:7286/api/1/envelope/?sentry_key=0123456789abcdef0123456789abcdef&sentry_version=7&sentry_client=sentry.javascript.vue%2F7.120.4 429 (Too Many Requests)', 'POST http://127.0.0.1:7286/api/1/envelope/?sentry_key=0123456789abcdef0123456789abcdef&sentry_version=7&sentry_client=sentry.javascript.vue%2F7.120.4 429 (Too Many Requests)']) |
| python-3.0.2 (python-3.0.2) | ok | ok (13 guardados de 13 enviados) | ok (13 de 13) | ok | ok (0 guardados de 0 enviados) | ok | ok | ok (1 peticiones en la primera ráfaga (todas 429), 0 después de la pausa) |
| python-2.77.0 (python-2.77.0) | ok | ok (13 guardados de 13 enviados) | ok (13 de 13) | ok | ok (0 guardados de 0 enviados) | ok | ok | ok (1 peticiones en la primera ráfaga (todas 429), 0 después de la pausa) |
| python-1.45.1 (python-1.45.1) | ok | ok (13 guardados de 13 enviados) | ok (13 de 13) | ok | ok (0 guardados de 0 enviados) | ok | ok | ok (1 peticiones en la primera ráfaga (todas 429), 0 después de la pausa) |
| custom-store (custom-store-1.0) | ok | ok (29 guardados de 29 enviados) | ok (29 de 29) | ok | ok (0 guardados de 0 enviados) | ok | ok | no aplica |

- **node-11**: attachment accepted × 1, client_report accepted × 1, error accepted × 15, error rate_limited/throttle × 2, log accepted × 1, monitor accepted × 2, session accepted × 4, span accepted × 1, user_report accepted × 1
- **node-8**: attachment accepted × 1, client_report accepted × 1, default accepted × 5, error accepted × 10, error rate_limited/throttle × 2, monitor accepted × 2, session accepted × 7, transaction accepted × 1, user_report accepted × 1
- **node-7**: attachment accepted × 1, default accepted × 5, error accepted × 10, error rate_limited/throttle × 2, monitor accepted × 2, session accepted × 9, transaction accepted × 1
- **browser-11**: client_report accepted × 1, error accepted × 7, error rate_limited/throttle × 3, log accepted × 1, session accepted × 3, span accepted × 1, user_report accepted × 1
- **browser-7**: default accepted × 2, error accepted × 5, error rate_limited/throttle × 3, session accepted × 3
- **vue-11**: client_report accepted × 1, error accepted × 8, error rate_limited/throttle × 3, log accepted × 1, session accepted × 3, span accepted × 1, user_report accepted × 1
- **vue-7**: default accepted × 2, error accepted × 6, error rate_limited/throttle × 3, session accepted × 3
- **python-3.0.2**: attachment accepted × 1, client_report accepted × 1, default accepted × 5, error accepted × 8, error rate_limited/throttle × 1, log accepted × 1, monitor accepted × 2, span accepted × 1
- **python-2.77.0**: attachment accepted × 1, client_report accepted × 1, default accepted × 5, error accepted × 8, error rate_limited/throttle × 1, log accepted × 1, monitor accepted × 2, transaction accepted × 1
- **python-1.45.1**: attachment accepted × 1, client_report accepted × 1, default accepted × 5, error accepted × 8, error rate_limited/throttle × 1, monitor accepted × 2, transaction accepted × 1
- **custom-store**: default accepted × 6, error accepted × 23

## Escenarios no soportados por el SDK (no son fallas del servidor)

- `sentry-sdk` de Python (3.0.2, 2.77.0 y 1.45.1) no tiene API pública de feedback en esas versiones. El escenario
  se salta.
- `sentry-sdk` 1.45.1 no tiene `sentry_sdk.logger`. El escenario de logs se salta.
- `@sentry/node` 7, `@sentry/browser` 7 y `@sentry/vue` 7 no mandan feedback.
- El cliente propio (custom-store) usa `/store/` y no interpreta 429 (ni `Retry-After`). Por eso la prueba de 429 no aplica.
  Ese cliente sigue mandando aunque esté limitado: se rechaza sin costo, pero conviene que respete `Retry-After`
  cuando se toque su código.
- En las versiones de navegador, «el SDK registró 429» es el aviso de la consola del DOM simulado cuando recibe el
  429. Ese aviso es esperado.

## Navegador real (nav)

La prueba se hizo el 7 de diciembre de 2026 en un Brave 146 real, en una pestaña propia y
minimizada:

- **Página:** `compat/web/`, servida en `http://web.rabbit-tracer.localhost` (devhost 7398).
- **SDK:** `@sentry/browser` 11.23.0, empaquetado con esbuild.
- **DSN:** `http://<llave>@rabbit-tracer.localhost/1`, de otro origen, así que hubo preflight CORS.

| Acción | Resultado |
|---|---|
| Preflight `OPTIONS /api/1/envelope/` | 200 |
| Botón «Excepción» | Issue `TypeError: nav real browser type error`, nivel error, tags `browser` = Chrome 146.0.0 y `os.name` = Linux, release `compat-nav@1.0.0` |
| Botón «Mensaje» (`captureMessage`, warning) | Evento guardado, nivel warning. Título «?», igual que GlitchTip 6.2.6 (ver abajo) |
| Botón «No capturada» | Issue `Error: nav real browser uncaught` |
| Botón «Feedback» | Fila en `user_reports` con nombre, correo y comentario |
| Sesiones | 3 aceptadas |

Las 7 peticiones respondieron 200 y la consola de la página no mostró errores del SDK.

**Hallazgo.** `@sentry/browser` 11 manda `captureMessage` como una excepción sintética sin `type`. Con eso,
GlitchTip 6.2.6 le pone de título el nombre de la función del último frame, que suele ser «?». Además junta en una sola
issue los mensajes y errores que comparten ese frame anónimo: en el corpus quedaron juntos «compat browser info» y
«compat uncaught window error».

rabbit-tracer lo reproduce igual, porque el criterio de la fase 1 es agrupar idéntico. Se propone corregirlo como
divergencia en el motor `rt2` (fase 6).
