# C — Uptime, alertas, performance, logs, estadísticas, tareas, retención y operación (GlitchTip 6.2.6)

Estudio de código para la reimplementación "rabbit-tracer". Referencia principal: tag `v6.2.6` (`.referencia/glitchtip-backend-6.2.6`, commit `d303908`). Las rutas sin prefijo son relativas a ese árbol. `master:` = `.referencia/glitchtip-backend-master` (commit `cfdd94b`, 7.0.1 sin publicar).

Marcas: **[V]** = leído directamente en el código citado. **[I]** = inferido (derivado del ORM, de una dependencia externa que no está en el árbol —django-vtasks, django-vcache, gt_rust—, o de un comentario/CHANGELOG sin ejecutar). No se ejecutó nada: todo es lectura estática.

## 0. Hallazgos que cambian el diseño (leer primero)

1. **6.2.6 ya no usa Celery.** Usa `django-vtasks ~=3.1.0` (`pyproject.toml:10`) desde 6.0.0 (CHANGELOG, "Switch Celery to django-vtasks"). `bin/run-celery-with-beat.sh` es un envoltorio que imprime "deprecated" y hace `exec bin/run-worker.sh` → `./manage.py runworker --scheduler` (`bin/run-celery-with-beat.sh`, `bin/run-worker.sh`). No existe ninguna lectura de variables `CELERY_*` en el árbol (grep vacío): las que tenga el compose desplegado son ruido inerte. [V]
2. **El motor de BD y parte de la ingesta ya son Rust.** `DATABASE_ENGINE = "gt_rust.django_backend"` (`glitchtip/settings.py:908`), caché y broker Valkey van por `gt_rust.valkey.RustValkeyDriver` (`:1054`), y `GLITCHTIP_RUST_INGEST` (default `False`, `:933`) sirve `/api/<id>/envelope/` entero en Rust. La línea base a superar no es "Django puro". [V]
3. **No se guarda ninguna transacción individual.** En 6.2.6 no existe `TransactionEvent`: solo agregados (`TransactionGroup`) y, si DuckDB está activado, spans en staging → Parquet (§3). Sin `GLITCHTIP_ENABLE_DUCKDB=true` (default: apagado) **no se guarda ningún span** y los endpoints de spans/N+1/tendencia devuelven `[]`. [V]
4. **No hay digest de correos** ni tarea periódica de Stripe propia: solo 2 tareas fijas + 4 condicionales (§6). [V]
5. **`apps/importer` importa desde otro GlitchTip** (o cualquier servidor con la API estilo Sentry `/api/0/`), solo organización/miembros/proyectos/llaves/equipos; **no importa issues ni eventos** (§8). [V]
6. `stats_v2` tiene tres bugs conocidos en 6.2.6 (corregidos en 7.0.1) que un clon "bug-compatible" debe decidir si replica (§5). [V]

---

## 1. Uptime (`apps/uptime`)

### 1.1 Modelo de datos

`Monitor` (`apps/uptime/models.py:39-131`) [V]:

| Campo | Tipo / default | Notas |
|---|---|---|
| `organization` | FK CASCADE | obligatorio |
| `project` | FK SET_NULL, null | **las notificaciones dependen de que exista** (§1.5) |
| `environment` | FK SET_NULL, null | en 6.2.6 solo informativo |
| `created` | auto_now_add; índice `-created` | |
| `interval` | PositiveInteger, default 60, validado 1..86400 (s) | |
| `timeout` | PositiveSmallInt null, 1..60; null ⇒ 20 s | `int_timeout`, `DEFAULT_TIMEOUT = 20` (`utils.py:40`) |
| `expected_status` | PositiveSmallInt default 200, null | exigido para GET/POST (`schema.py:82-86`) |
| `confirmation_threshold` | PositiveSmallInt default 1, 1..100 | fallos consecutivos antes de "down" |
| `monitor_type` | CharField(12) default `Ping` | ver tipos |
| `endpoint_id` | UUID null, no editable | se genera `uuid4` al guardar un Heartbeat (`:108-109`) |
| `name` | CharField(200) | |
| `url` | CharField(2000) blank | URL http(s) o `host:puerto` |
| `expected_body` | CharField(2000) blank | subcadena buscada en el cuerpo |
| `cached_is_up` | bool null (None = sin estado) | estado oficial desnormalizado |
| `cached_last_change` | datetime null | |
| `cached_consecutive_down` | PositiveSmallInt default 0 | contador de antirrebote |

Tipos (`constants.py:5-14`) [V]: `"Ping"`, `"GET"`, `"POST"`, `"TCP Port"`, `"SSL"`, `"Heartbeat"`. `HTTP_MONITOR_TYPES = (Ping, GET, POST)`.

- **`SSL` está declarado pero no implementado**: `fetch()` (`utils.py:70-152`) no tiene rama para SSL; el flujo cae al `else`, no hace ninguna petición, deja `is_up=False` sin `reason` (queda NULL) y sí calcula `response_time` (~0 ms). Un monitor SSL está "down" siempre. Tampoco está implementado en master (grep de `MonitorType.SSL` solo aparece en la validación de esquema). [V]
- No hay tipo ICMP: "Ping" es un `HEAD` HTTP.

`MonitorCheck` (`models.py:139-224`) [V]: PK compuesta `(id, organization)`; `id` es **UUIDv7 cuya marca de tiempo es el inicio del chequeo** (no hay columna de timestamp desde 6.2.5; `start_check` es una propiedad que la extrae del id, `:186-194`). Columnas: `monitor` FK, `organization` FK, `response_time` (ms, int null), `reason` (smallint null), `is_up` bool, `is_change` bool, `data` JSONB null. Índices: `(monitor, -id)` y parcial `(monitor, -id) WHERE is_change`. Particionado `RANGE(id)` → sub-`HASH(organization_id)`; particiones **semanales** (§7.2).

`MonitorCheckReason` (`constants.py:17-23`) [V]: 0 Unknown, 1 Timeout, 2 "Wrong status code", 3 "Expected response not found", 4 "SSL error", 5 "Network error".

`UptimeCheckHourlyStatistic` (`models.py:227-241`) [V]: `(organization, date)` PK, `count`; particionado semanal por `date`. `StatusPage` (`:244-271`): `organization`, `is_public`, `name`, `slug` (AutoSlug de `name`, único por organización), M2M `monitors`.

### 1.2 Agenda y despacho

- Tarea periódica `uptime-dispatch-checks` → `apps.uptime.tasks.dispatch_checks` **cada 1 s** (`settings.py:971`, `:996-1000`), solo si `GLITCHTIP_ENABLE_UPTIME` (default `True`, `:291`). [V]
- `dispatch_checks` (`tasks.py:33-60`) [V]: incrementa un contador en caché (`uptime_counter`, TTL 2147483647) y selecciona:

  ```python
  Monitor.objects.filter(organization__event_throttle_rate__lt=100)
      .annotate(mod=(tick + F("id")) % F("interval")).filter(mod=0)
      .exclude(Q(url="") & ~Q(monitor_type=MonitorType.HEARTBEAT))
  ```

  Es decir: un monitor corre cuando `(tick + id) % interval == 0`. El `id` reparte la carga dentro de la ventana. El "tick" cuenta **ejecuciones del scheduler, no segundos de reloj**: si el scheduler se atrasa, los intervalos se estiran. Las organizaciones con throttle 100 % dejan de chequearse.
- Todos los ids del tick van en **una sola tarea** `perform_checks(monitor_ids)` (`:59-60`).
- Además, `Monitor.save()` encola `perform_checks([pk])` en `on_commit` para todo lo que no sea Heartbeat (`models.py:107-117`): crear o editar un monitor dispara un chequeo inmediato. [V]

### 1.3 Ejecución (`perform_checks` → `run_checks` → `fetch`)

`perform_checks` (`tasks.py:240-260`) carga los monitores como dicts (`.values()` con las anotaciones `latest_is_up`/`last_change` = campos `cached_*`) y llama `run_checks` (`:197-237`) [V]:

- Una `aiohttp.ClientSession` segura por tarea (`safe_session`), un `asyncio.create_task(fetch(...))` por monitor, **sin semáforo propio**. El único límite es el del conector por defecto de aiohttp (100 conexiones) [I]; los chequeos TCP no pasan por él y no tienen límite.
- Resultados se acumulan y se escriben por lotes: `BATCH_SIZE = 100` o `FLUSH_INTERVAL = 1.0` s.
- Los Heartbeat "up" se descartan (no generan fila); solo se guarda el Heartbeat caído (`:218-223`).

`fetch` (`utils.py:70-152`) por tipo [V]:

| Tipo | Qué hace | Criterio de "up" |
|---|---|---|
| Heartbeat | `EXISTS` de un `MonitorCheck` del monitor con `id >= uuid7(now - interval)` | hubo latido en la ventana |
| TCP Port | `host, port = url.split(":")`; resuelve y valida IP una vez; `asyncio.open_connection(ip, port)` con `wait_for(timeout)` | conecta |
| Ping | `HEAD url` siguiendo redirecciones validadas | **cualquier respuesta, sea cual sea el status** |
| GET | `GET url` | `status == expected_status` y, si hay `expected_body`, subcadena presente |
| POST | `POST url` **sin cuerpo** | igual que GET |

- Timeout: `ClientTimeout(total=timeout or 20)`; cubre **toda la cadena de redirecciones** (`ssrf_protection.py:161-169`).
- Cuerpo (`process_response`, `utils.py:45-67`): lee como máximo `PAYLOAD_LIMIT = 2_000_000` bytes, decodifica con la codificación de la respuesta (`errors="ignore"`). Si no aparece `expected_body`: `reason = BODY`, y **solo si cambia de estado** guarda `data = {"payload": payload[:500_000]}`.
- `response_time` = ms (float) de `time.monotonic()`; solo se asigna si no hubo excepción (un status incorrecto sí lo lleva; un timeout no).
- Mapeo de excepciones → `reason` (`:134-151`): `SSLError`→4, `TimeoutError`→1, `BlockedRedirectError`→5 (y warning), `ClientConnectorError`/`ServerConnectionError`→5, `OSError`/`ClientResponseError`→0, cualquier otra→0.
- User-Agent `GlitchTip/<versión>`, `trust_env = PROXY_ENV`, `max_field_size=16380` (`settings.py:597-607`).

### 1.4 Protección SSRF (`glitchtip/ssrf_protection.py`, `glitchtip/url_validation.py`)

- `is_ip_blocked` (`url_validation.py:22-34`) [V]: bloquea `is_private | is_loopback | is_link_local | is_reserved | is_multicast` de `ipaddress`.
- Tres capas [V]:
  1. **Al guardar** (`uptime/schema.py:60-80`, `:101-113`): literal IP o `getaddrinfo` del host; fallo DNS no bloquea.
  2. **Al conectar**: `ValidatingResolver` (`ssrf_protection.py:94-130`) filtra las direcciones que devuelve el resolver de aiohttp; si todas son internas lanza `OSError`. Cierra la ventana de DNS rebinding.
  3. **Redirecciones**: `request_with_validated_redirects` (`:145-189`) desactiva el auto-redirect, valida cada salto con `check_url_safe`, máximo `MAX_REDIRECTS = 8`, estados `{301,302,303,307,308}`; 301/302/303 convierten no-GET/HEAD en GET. Excedido ⇒ `BlockedRedirectError("too many redirects")`.
  - TCP: `resolve_validated_ip` (`:68-91`) resuelve, valida y **fija la IP** que se marca.
- Interruptores separados: `GLITCHTIP_UPTIME_ALLOW_PRIVATE_IPS` (uptime) y `GLITCHTIP_ALLOW_PRIVATE_IPS` (webhooks e importador), ambos `False` (`settings.py:296-304`).
- `check_url_safe` devuelve `True` si falla el DNS ("el fetch fallará igual"), y `False` si **cualquiera** de las IP resueltas es interna (`:68-76`).

### 1.5 Decisión up/down y notificación

`_next_state` (`tasks.py:96-128`), literal [V]:

```python
prev_state = result["latest_is_up"]            # None hasta el primer estado confirmado
threshold = result.get("confirmation_threshold") or 1
if result["is_up"]:
    consecutive_down, new_state = 0, True
else:
    consecutive_down = min((result.get("cached_consecutive_down") or 0) + 1, threshold)
    new_state = False if consecutive_down >= threshold else prev_state
state_changed = new_state is not None and new_state != prev_state
is_change = new_state is not None and (state_changed or result["last_change"] is None)
```

- Caída: tras `confirmation_threshold` fallos consecutivos. **Recuperación: inmediata** al primer éxito.
- `MonitorCheck.is_up` guarda siempre el resultado crudo; el estado oficial va en `Monitor.cached_is_up`.
- `save_monitor_checks` (`:131-194`): `bulk_create` de checks con `id = UUID7(now del tick)`, `bulk_update` de los tres campos `cached_*`, upsert de estadísticas horarias y, **solo si `state_changed`**, encola `send_monitor_notification(monitor_id, [check_id, org_id], went_down=not new_state, last_change_iso)`.
- No hay recordatorios: una notificación por transición. Sin reintentos de entrega.
- **Primer chequeo** [I, por lectura de la fórmula]: con `prev_state=None`, tanto el primer fallo como el **primer éxito** dan `state_changed=True`. Un monitor recién creado que responde bien emite una notificación "is back up". El test `test_heartbeat_grace_period` (`tests/tests.py:398-403`) afirma que no se avisa de un heartbeat que nunca llegó, pero no crea destinatarios ni recorre el tick, así que no lo demuestra.

`send_monitor_notification` (`tasks.py:263-288`) [V]:

```python
recipients = AlertRecipient.objects.filter(alert__project__monitor__id=monitor_id, alert__uptime=True)
```

- Requiere `monitor.project` y un `ProjectAlert` de ese proyecto con `uptime=True` **y al menos un destinatario**. A diferencia de las alertas de issues, aquí **no hay caída a correo** si la alerta no tiene destinatarios.
- Por cada destinatario `email` envía `MonitorEmail` a todos los usuarios elegibles; dos alertas con destinatario email ⇒ correo duplicado.

Correo de uptime (`uptime/email.py`, plantillas en `apps/uptime/templates/uptime/`) [V]:
- Asunto (`alert-subject.txt`): `GlitchTip: {{ object.monitor }} {{ status_msg }}` con `status_msg` = `is down` / `is back up`.
- Texto (`alert.txt`): `GlitchTip Alert`, `{{monitor_name}} {{status_msg}}`, `URL:`, `Reason:` (etiqueta del enum), `When: {{ object.start_check }}`, `View at GlitchTip: {base}/{org_slug}/uptime-monitors/{id}`, enlace a `{base}/{org_slug}/settings/projects/{project_slug}`.
- HTML `uptime-drip.html` (tabla inline tipo Foundation, botón "View on GlitchTip", pie "Manage Email Notifications").
- Destinatarios: `User.objects.uptime_monitor_recipients(monitor)` (§2.5).

Webhooks de uptime (`uptime/webhooks.py`) [V]: `subject = "GlitchTip Uptime Alert"`, mensaje `"The monitored site has gone down."` / `"The monitored site is back up."`. Enlace: `monitor.get_detail_url()` = `{GLITCHTIP_URL}/{org_slug}/uptime-monitors/{pk}`.

| Tipo | Payload |
|---|---|
| `webhook` | `{"text": subject, "attachments": [{"title": monitor.name, "title_link": url, "text": message}]}` |
| `discord` | `{"content": subject, "embeds": [{"title": monitor.name, "description": message, "color": null, "url": url, "fields": []}]}` |
| `googlechat` | `cardsV2[0].card = {"header": {"title": subject, "subtitle": monitor.name}, "sections": [{"widgets": [{"decoratedText": {"text": message, "button": {"text": "View", "onClick": {"openLink": {"url": url}}}}}]}]}` |
| `ntfy` | cuerpo `**{name}**\n{message}`; cabeceras `Title: subject`, `Markdown: yes`, `Click: url`, `Tags: warning` |
| `teams` | Adaptive Card: TextBlock Large/Bolder `subject`, TextBlock Bolder `name`, TextBlock `message` wrap; acción `Action.OpenUrl` "View Monitor" |
| `zulip` | `content = "## {subject}\n\n**{name}**\n{message}\n\n[View Monitor]({url})"` |
| `feishu` | **no tiene manejador**: cae al genérico estilo Slack y Feishu lo rechaza (corregido en 7.0.0) |

### 1.6 Endpoint de heartbeat

`POST /api/0/organizations/{organization_slug}/heartbeat_check/{endpoint_id}/`, `auth=None` (`uptime/api.py:188-243`) [V]:
- Busca el monitor por `(organization__slug, endpoint_id)`; 404 si no existe. Sin límite de tasa.
- Crea `MonitorCheck(is_up=True, reason=None, is_change = latest_is_up is not True or last_change is None)` con id UUIDv7 de "ahora".
- Suma 1 a la estadística horaria, pone `cached_is_up=True`, `cached_consecutive_down=0`, y `cached_last_change` si hubo cambio.
- Si el estado previo era exactamente `False`, encola la notificación de recuperación.
- Respuesta `MonitorCheckSchema` en camelCase: `{"isUp": true, "reason": null, "startCheck": "..."}`.
- Solo hay ruta POST (el README de benchmarks lo llama con GET; con el router leído, GET no está definido).
- La caída del heartbeat la detecta el despachador (§1.3): cada `interval` sin latidos escribe un check caído.

### 1.7 API y páginas de estado

Todas bajo `/api/0/`, registradas solo si `GLITCHTIP_ENABLE_UPTIME` (`glitchtip/api/api.py:74-77`) [V]:

| Método y ruta | Notas |
|---|---|
| `GET organizations/{org}/monitors/` | paginado (Link header); adjunta los **últimos 60 checks** por monitor con un `CROSS JOIN LATERAL` (`api.py:110-123`) |
| `POST organizations/{org}/monitors/` | 201 |
| `GET/PUT/DELETE organizations/{org}/monitors/{id}/` | PUT reemplaza todo (`MonitorIn`) |
| `GET organizations/{org}/monitors/{id}/checks/?is_change=` | orden `-id` |
| `GET/POST organizations/{org}/status-pages/` | **solo listar y crear** |

- Autorización: basta ser miembro de la organización (`organization__users=user_id`); ningún endpoint de uptime usa `@has_permission`, así que no se comprueban scopes del token. [V]
- `MonitorSchema` (`schema.py:128-181`): `id, monitorType, endpointId, created, name, url, expectedStatus, expectedBody, interval, timeout, confirmationThreshold, projectId (string), environmentId, isUp, lastChange (ISO con Z), heartbeatEndpoint (URL absoluta), projectName, envName, checks[], organizationId`.
- Validación `MonitorIn` (`schema.py:40-125`): URL obligatoria salvo Heartbeat; para TCP normaliza a `hostname:port`; `expectedStatus` obligatorio en GET/POST.
- **Páginas de estado**: la API no permite asociar monitores (`StatusPageIn` solo tiene `name` e `isPublic`), ni editar ni borrar; el M2M solo se toca desde el admin de Django (`uptime/admin.py`). Además el listado ignora el slug de organización y devuelve las de todas las organizaciones del usuario (`api.py:369-371`; corregido en 7.0.0).
- Vista pública HTML: `GET /status-pages/<organization>/<slug>/` (`uptime/urls.py`, `views.py:10-41`), fuera de `/api/`. Pública si `is_public`; si no, solo miembros autenticados. `Cache-Control: public, max-age=60` y caché de servidor 60 s (`status_page_monitors:{pk}`). Plantilla `statuspage_detail.html`: por monitor muestra ✔ "Service is working normally", ✖ "Down since {last_change}" o "? No status reported", y el logo "Powered by GlitchTip". Sin historial ni porcentaje de disponibilidad.
- Comando `resync_monitor_cache` y `make_sample_checks` en `apps/uptime/management/commands/` (no leídos en detalle).

### 1.8 Estadísticas y retención de checks

- Upsert horario (`tasks.py:80-88`) [V]:

  ```sql
  INSERT INTO uptime_uptimecheckhourlystatistic (organization_id, date, count)
  SELECT * FROM unnest(%s::int[], %s::timestamptz[], %s::int[])
  ON CONFLICT (organization_id, date)
  DO UPDATE SET count = uptime_uptimecheckhourlystatistic.count + EXCLUDED.count
  ```

  Si falta la partición, captura `IntegrityError` y solo registra un warning.
- Uso: cuota. Cada check pesa **0.1 evento** (`USAGE_WEIGHTS`, `organizations_ext/models.py:48-54`).
- Retención: `GLITCHTIP_UPTIME_RETENTION_DAYS` (default = `GLITCHTIP_RETENTION_DAYS` = 90). Se borran **particiones semanales completas** cuando todo su rango pasó la retención (`maintain_partitions.py:78-103`): un dato puede vivir hasta 7 días de más. No hay almacenamiento frío para checks.

---

## 2. Alertas (`apps/alerts`)

### 2.1 Modelos (`apps/alerts/models.py`) [V]

- `ProjectAlert` (`:14-25`): `name` (255, blank), `project` FK, `timespan_minutes` (PositiveSmallInt null), `quantity` (PositiveSmallInt null), `uptime` bool default False, `created`. Semántica: "avisa cuando una issue tenga ≥ `quantity` eventos en `timespan_minutes`". **El conteo es por issue, no por proyecto.**
- `AlertRecipient` (`:28-56`): `alert` FK, `recipient_type` (16), `url` (URLField 2000, blank), `config` JSON (Zulip: `bot_email, api_key, channel, topic`), `tags_to_add` (array de varchar 255). Único `(alert, recipient_type, url)`.
- `Notification` (`:59-81`): `project_alert` FK, `is_sent` bool, M2M `issues`, `created`.
- Tipos (`constants.py:7-15`): `email`, `webhook` ("General Slack-compatible webhook"), `discord`, `googlechat`, `ntfy`, `teams`, `zulip`, `feishu`. **No hay tipo Slack nativo en 6.2.6** (llega en 7.0.0).

### 2.2 Evaluación

Tarea `send-alert-notifications` → `process_event_alerts` cada `ALERT_NOTIFICATION_INTERVAL` s (default 60; `settings.py:972-977`). Código completo (`apps/alerts/tasks.py:29-75`) [V]:

1. **Con Valkey** (`CACHE_IS_VALKEY`): la ingesta, tras escribir los eventos, hace `SADD alert_issue_ids <ids>` + `EXPIRE 3600` en un script Lua (`event_ingest/process_event.py:1110-1124`). La tarea drena el set de forma atómica:

   ```lua
   local members = redis.call('SMEMBERS', KEYS[1])
   redis.call('DEL', KEYS[1])
   return members
   ```

   Set vacío ⇒ `return` sin tocar la BD. Con ids ⇒ solo evalúa alertas de proyectos con esas issues.
2. **Sin Valkey**: `issue_ids = None` ⇒ evalúa **todas** las `ProjectAlert` con `quantity` y `timespan_minutes` no nulos, cada minuto.
3. Por alerta:

   ```python
   start_time = now - timedelta(minutes=alert.timespan_minutes)
   start_uuid = UUID7Helper._uuid7_for_timestamp(start_time, min_random=True)
   issues = (Issue.objects.filter(project_id=alert.project_id,
                                  issueevent__id__gte=start_uuid,
                                  issueevent__organization_id=alert.project.organization_id)
             .exclude(notification__project_alert=alert)
             .annotate(num_events=Count("issueevent"))
             .filter(num_events__gte=alert.quantity)
             .values_list("id", flat=True))
   if issue_ids: issues = issues.filter(id__in=issue_ids)
   ```

   SQL equivalente [I, derivado del ORM; no se capturó el SQL real]:

   ```sql
   SELECT i.id FROM issue_events_issue i
   JOIN issue_events_issueevent e ON e.issue_id = i.id
   WHERE i.project_id = $1 AND e.id >= $2 /* uuid7 mínimo de now-ventana */ AND e.organization_id = $3
     AND NOT EXISTS (SELECT 1 FROM alerts_notification_issues ni
                     JOIN alerts_notification n ON n.id = ni.notification_id
                     WHERE ni.issue_id = i.id AND n.project_alert_id = $4)
     [AND i.id = ANY($5)]
   GROUP BY i.id HAVING COUNT(e.id) >= $6
   ```

4. Si hay issues: crea **una** `Notification` con todas, y encola `send_notification(notification.pk)`.

- La ventana es por **id de evento (UUIDv7 de hora de servidor)** y termina en el instante de la ejecución.
- **Deduplicación**: `.exclude(notification__project_alert=alert)` ⇒ una issue dispara cada alerta **una sola vez en su vida** (mientras exista la fila M2M). No se vuelve a avisar por regresión, reapertura ni nuevo pico.
- Bug conocido (#525, corregido en 7.0.1): con ventana de 1 minuto y cantidad 1 (los defaults de la UI), un evento recibido justo después de una ejecución puede quedar fuera de la ventana de la siguiente y no alertar nunca; además la ingesta marcaba la issue antes de terminar de escribir el lote. [V en CHANGELOG de master]

### 2.3 Envío (`Notification.send_notifications`, `models.py:64-81`) [V]

- Destinatarios en paralelo con `asyncio.gather(..., return_exceptions=True)`.
- **Si la alerta no tiene destinatarios ⇒ correo por defecto.**
- Luego `is_sent = True` **siempre**, falle o no la entrega. No hay reintentos ni registro de fallos.
- Webhooks (`webhooks.py:32-52`): `POST` con `ClientTimeout(total=10)`, `allow_redirects=False`, sesión segura, re-validación SSRF en el momento del envío; ante timeout, error de cliente o URL bloqueada devuelve `None`. **No se mira el status HTTP.**
- Se adjuntan como mucho `MAX_ISSUES_PER_ALERT` issues (default 3, `settings.py:1034`); el total real va en el título.
- Etiquetas (`gather_issue_tags`, `:71-93`): siempre `environment`, `server_name`, `release` (rótulos "Environment", "Server Name", "Release") más `tags_to_add` (rótulo `key.capitalize()`), solo si la issue tiene valor.
- Auxiliares de `Issue` (`issue_events/models.py:187-209`): `str(issue)` = título; `get_detail_url()` = `{GLITCHTIP_URL}/{org_slug}/issues/{pk}`; `short_id_display` = `{PROJECT_SLUG_MAYÚS}-{base32(short_id)}`; `get_hex_color()` = `#4b60b4` info, `#e9b949` warning, `#e52b50` error/fatal, `None` el resto. La rama warning compara con `is` y en la práctica no colorea (corregido en 7.0.1).

### 2.4 Payloads exactos por tipo (issues) [V, `apps/alerts/webhooks.py`]

Título común: `"GlitchTip Alert"` y, si `issue_count > 1`, `" ({n} issues)"`.

**`webhook`** (`:133-187`), JSON:

```json
{"text": "GlitchTip Alert (2 issues)",
 "attachments": [{
   "title": "<issue.title>", "title_link": "<url de la issue>", "text": "<culprit>",
   "color": "#e52b50",
   "fields": [{"title": "Project", "value": "<project.name>", "short": true},
              {"title": "Environment", "value": "prod", "short": true},
              {"title": "Server Name", "value": "web-1", "short": true},
              {"title": "Release", "value": "1.2.3", "short": false}],
   "mrkdown_in": ["text"]}]}
```

Las claves con valor `None` o `[]` se omiten (`to_dict`, `:119-130`). `short` es `true` solo para `environment` y `server_name`. La clave es **`mrkdown_in`** (errata respecto al `mrkdwn_in` de Slack; forma parte del contrato).

**`discord`** (`:212-260`): `{"content": título, "embeds": [{"title", "description": culprit, "color": <entero RGB o null>, "url", "fields": [{"name": "Project", "value", "inline": true}, {"name": <rótulo>, "value", "inline": <solo environment>}]}]}`. Colores: `#e52b50` → 15018832, `#4b60b4` → 4939956.

**`googlechat`** (`:263-353`): `{"cardsV2": [{"cardId": "createCardMessage", "card": {"header": {"title": "GlitchTip Alert", "subtitle": project.name}, "sections": [{"header": "<font color='#e52b50'>título</font>", "widgets": [{"decoratedText": {"topLabel": "Culprit", "text": culprit}}, {"decoratedText": {"topLabel": rótulo, "text": valor}}..., {"buttonList": {"buttons": [{"text": "View Issue PROJ-1A", "onClick": {"openLink": {"url": ...}}}]}}]}]}}]}`. Una tarjeta por issue; el título no incluye el recuento.

**`ntfy`** (`:356-402`): `POST` con cuerpo de texto UTF-8 y cabeceras `Title`, `Markdown: yes`, `Click: <url de la primera issue>`, `Tags: warning`. Cuerpo por issue: `**{título}**`, `Project: …`, `Culprit: …` (si hay), `{rótulo}: {valor}`, `[View Issue {short_id}]({url})`, línea en blanco.

**`teams`** (`:405-470`): `{"type": "message", "attachments": [{"contentType": "application/vnd.microsoft.card.adaptive", "contentUrl": null, "content": {"$schema": "http://adaptivecards.io/schemas/adaptive-card.json", "type": "AdaptiveCard", "version": "1.4", "body": [...], "actions": [...]}}]}`. `body`: TextBlock Large/Bolder con el título; por issue un TextBlock Bolder `color: "Attention"` con wrap, TextBlock con el culprit si existe, y `FactSet` (`Project` + etiquetas). `actions`: un `Action.OpenUrl` "View Issue {short_id}" por issue.

**`zulip`** (`:473-512`): `POST {url}/api/v1/messages` form-encoded `type=channel, to=<channel>, topic=<topic o "GlitchTip Alerts">, content=…` con Basic Auth `bot_email:api_key`. Contenido: `## {título}`, y por issue `**[{título}]({url})**`, `Project:`, `Culprit:`, etiquetas.

**`feishu`** (`:515-591`): `{"msg_type": "interactive", "card": {"header": {"title": {"tag": "plain_text", "content": título}, "template": "red"}, "elements": [...]}}`; por issue un `div` con `lark_md` `**[título](url)**\nculprit` y `fields` (`is_short: true`, `**Project**\nnombre`, etiquetas), un `action` con botón `primary` "View Issue {short_id}" y un `hr`.

**Prueba** `POST projects/{org}/{proj}/alerts/{id}/test/?recipient_id=` (`api.py:172-224`): usa la issue más reciente del proyecto o, si no hay, un mensaje fijo `"GlitchTip Test Notification"` / `"Test notification for project {name}. Your alert recipient is configured correctly."` (`webhooks.py:605-673`). Los destinatarios email se devuelven como `skipped`. Como `_post` traga los errores, el resultado es `sent` aunque el destino falle.

### 2.5 Correo de alertas y a quién se envía [V]

- `AlertEmail` (`apps/alerts/email.py`), plantillas `apps/alerts/templates/alerts/`:
  - Asunto (`issue-subject.txt`): `Error in {{ first_issue.project }}: {{ first_issue.title }}` o `{{ issue_count }} errors reported in {{ first_issue.project }}`. Recortado a 998 caracteres (`glitchtip/email.py:43-46`).
  - Texto (`issue.txt`): `GlitchTip`, cabecera, una línea por issue `{{ title }} {{ base_url }}/{{ org_slug }}/issues/{{ pk }}`, y `View project {{ project_name }} at {{ project_link }}`.
  - HTML: `issue.html` incluye `issue-drip.html` (1 issue; variables `issue_title`, `issue_link`, `project_name`, `project_notification_settings_link`) o `multiple-issues-drip.html` (bucle `issues`, `project_link`).
  - El correo lista **todas** las issues de la notificación (no aplica el tope de 3).
- Cabeceras (`glitchtip/email.py:21-68`): `Auto-Submitted: auto-generated`, `X-Mailer: GlitchTip`, `List-Id: <{project_slug}.{org_slug}.{hostname}>`, `X-GlitchTip-Organization`, `X-GlitchTip-Project`.
- Un único `EmailMultiAlternatives` con **todos los destinatarios en `To:`** y `merge_metadata = {email: {"unique_id": user.id}}` (`:77-90`); solo los proveedores de Anymail con envío por lotes ocultan las direcciones; por SMTP normal los destinatarios se ven entre sí. [V el código; I el efecto por proveedor]
- Si `EMAIL_ENABLED` es falso, `_send_email` sale sin hacer nada.
- Destinatarios (`apps/users/models.py:44-73`):

  ```python
  queryset = self.filter(organizations_ext_organizationuser__teams__projects__projectalert__notification=notification)
  explicit_off = UserProjectAlert(user, project, status=OFF)
  has_project_alert = UserProjectAlert(user, project)
  queryset.exclude(Exists(explicit_off) | (~Exists(has_project_alert) & ~Q(subscribe_by_default=True))).distinct()
  ```

  Reglas: (a) solo **miembros de un equipo que tenga el proyecto** —un owner sin equipo no recibe nada—; (b) fuera quien tenga `UserProjectAlert.status = OFF (0)`; (c) quien no tenga registro por proyecto depende de `User.subscribe_by_default` (default `True`); (d) `ON (1)` recibe siempre. Uptime usa la misma exclusión con `...__teams__projects__monitor=monitor`.
- Preferencias por API: `GET/PUT /api/0/users/{id|me}/notifications/` (`subscribeByDefault`, `users/api.py:222-246`) y `GET/PUT /api/0/users/{id|me}/notifications/alerts/` (`projects/api.py:344-389`): mapa `{project_id: status}`; el PUT acepta exactamente un par con `-1` (borra el registro = default), `0` o `1`.

### 2.6 API de alertas (`apps/alerts/api.py`) [V]

`GET/POST projects/{org}/{proj}/alerts/`, `PUT/DELETE .../alerts/{id}/`, `POST .../alerts/{id}/test/`. Entrada `ProjectAlertIn`: `name, timespanMinutes, quantity, uptime, alertRecipients[]` con unión discriminada por `recipientType` (`schema.py:24-66`): email (url opcional), webhook/discord/feishu/googlechat/teams/ntfy (url obligatoria, validada contra IP internas), zulip (`url, botEmail, apiKey, channel, topic`). Los campos de Zulip se mueven a `config` (`api.py:19-33`). El PUT hace `update_or_create` por `(alert, recipient_type, url)` y borra los que no vengan. Crear exige ser admin de la organización o miembro de un equipo del proyecto; borrar exige rol admin. La API devuelve `config` tal cual, incluida la `api_key` de Zulip (`AlertRecipientSchema`, `schema.py:69-72`).

### 2.7 Throttling y cuota (`apps/organizations_ext/tasks.py`) [V]

- Solo actúa con `BILLING_ENABLED` (hay llaves de Stripe): `_check_and_update_throttle` retorna de inmediato si no (`:198-199`). En un despliegue propio sin Stripe, `event_throttle_rate` solo cambia a mano (admin o API de proyecto).
- Rampa (`_progressive_throttle`, `:71-83`): uso > cuota ⇒ 10 %; > 1.5× ⇒ 50 %; > 2× ⇒ 100 %. Plan gratuito: `GLITCHTIP_FREE_TIER_EVENTS` = 1000 por ciclo.
- Disparadores: 1 de cada `GLITCHTIP_THROTTLE_CHECK_INTERVAL` (5000) peticiones de ingesta (`event_ingest/authentication.py:236-240`), con candado de caché `org-throttle-{id}`; barrido `check_all_organizations_throttle` cada 4 h; webhooks de Stripe.
- Conteo de uso (`organizations_ext/models.py:48-128`): suma de las tablas horarias con pesos issue 1, transacción 1, log 0.1, uptime 0.1, más MB de símbolos de depuración.
- Efecto en ingesta (`authentication.py:207-233`): 100 % ⇒ 429 con `Retry-After: 600`; parcial ⇒ muestreo y `Retry-After = ceil(0.02 * rate^2.3)`; bloqueo cacheado `REJECTION_WAIT = 30` s.
- Aviso: si el throttle **sube**, `send_throttle_email` manda `ThrottleNoticeEmail` a `organization.email` (el owner de facturación). Asunto `Met event quota for {org}` o `Choose a GlitchTip subscription for {org}`; plantillas `apps/organizations_ext/templates/organizations/throttle-notice-drip.*`.

---

## 3. Performance / transacciones (`apps/performance`)

### 3.1 Qué se guarda y dónde [V]

| Dato | Almacén | Detalle |
|---|---|---|
| `TransactionGroup` | Postgres, **HASH por `organization_id`** | un grupo por `(transaction, project, op, method, organization)` (`models.py:15-91`) |
| `SpanStaging` | Postgres, `RANGE(id uuid7)` diario → `HASH(org)` | tabla de paso, sin índices extra (`models.py:94-119`) |
| Spans crudos | Parquet (`cold_storage/performance_spans/org_{id}/…`) | solo con DuckDB activado |
| Rollups horarios | Parquet (`cold_storage/performance_spans_rollup/…`) | para tendencias |
| Conteo horario | Postgres `projects_transactioneventprojecthourlystatistic` | estadísticas y cuota |

- **No hay tabla de eventos de transacción** ni de trazas: no se puede abrir una transacción concreta ni ver su cascada de spans.
- `TransactionGroup`: `transaction` (1024), `op` (255), `method` (255, ""), `first_seen`, `last_seen`, `avg_duration` (ms), `p50`, `p95`, `count`, `error_count`, `duration_histogram` (`integer[50]`), `created`. Propiedades: `error_rate = round(error_count / count * 100, 2)`; `throughput = round(count / (last_seen − first_seen en s) * 60, 2)` —media histórica por minuto, no una tasa reciente.
- Backend de almacenamiento frío (`glitchtip/cold_storage.py:93-124`): alias `"cold"` en `STORAGES` → bucket S3 `GLITCHTIP_COLD_STORAGE_BUCKET` (default = `AWS_STORAGE_BUCKET_NAME`) → directorio `GLITCHTIP_COLD_STORAGE_DIR`. Todo bajo el prefijo `cold_storage/`. Activación explícita: `GLITCHTIP_ENABLE_DUCKDB=true`.
- Escritura: **arro3** (Arrow/Parquet en Rust), zstd nivel 3. Lectura: **DuckDB embebido** (1.5.2 en `uv.lock`), con `httpfs` para S3; sin extensiones de Postgres.

### 3.2 Ingesta de una transacción (`event_ingest/process_event.py:1601-1807`) [V]

1. Clave de grupo: `(project_id, transaction[:1024], contexts.trace.op, request.method)`, limpiando bytes NUL.
2. Alta de grupos con `INSERT … ON CONFLICT (transaction, project_id, op, method, organization_id) DO NOTHING` y relectura de ids.
3. Duración = `max(0, (timestamp − start_timestamp) en ms)`.
4. Error si `contexts.trace.status` ∈ `{internal_error, unavailable, deadline_exceeded, unimplemented, permission_denied, unauthenticated, resource_exhausted, data_loss, aborted, failed_precondition, out_of_range, unknown}` (`:1328-1345`).
5. Estadística horaria por **hora de recepción en servidor**.
6. Spans (solo si DuckDB): máximo `MAX_SPANS_PER_TRANSACTION = 1000` por transacción (`:85`); por span: `id` UUIDv7 de **hora de servidor**, `duration` ms, `timestamp` = `span.start_timestamp or event.start_timestamp`, `transaction_name`, `span_id[:32]`, `transaction_id = event_id hex[:32]`, `op[:255]`, y `description` parametrizada y cortada a 500.
7. Actualización de agregados en dos fases (`_update_transaction_group_stats`, `:1348-1447`):

   ```sql
   UPDATE performance_transactiongroup AS tg
   SET count = tg.count + v.batch_count,
       error_count = tg.error_count + v.error_count,
       avg_duration = CASE WHEN tg.count + v.batch_count > 0
           THEN (tg.avg_duration * tg.count + v.batch_total) / (tg.count + v.batch_count) ELSE 0 END,
       last_seen = NOW(),
       duration_histogram = ARRAY(SELECT COALESCE(a,0) + COALESCE(b,0)
                                  FROM unnest(tg.duration_histogram, v.hist_arr) AS t(a, b))
   FROM (VALUES …) AS v(group_id, org_id, batch_count, batch_total, error_count, hist_arr)
   WHERE tg.id = v.group_id AND tg.organization_id = v.org_id
   ```

   Después relee `count` e histograma y escribe `p50`/`p95` (consistencia eventual).

Rechazo por reloj: transacciones con timestamp más de 1 h en el futuro ⇒ 400 (`GLITCHTIP_TRANSACTION_FUTURE_SKEW`, `settings.py:216`, no configurable).

### 3.3 Cálculo de avg / p50 / p95 [V]

- `avg`: media incremental ponderada (SQL de arriba). Todo es **histórico acumulado**, sin ventana.
- Histograma (`apps/performance/histogram.py`): 50 cubetas exponenciales entre 1 ms y 60 000 ms, límites `b_i = 60000^(i/50)`, i = 0..50. Índice: 0 si `d ≤ 1`, 49 si `d ≥ 60000`, si no `bisect_right(b, d) − 1`.
- Percentil: `target = ceil(count * pct / 100)`; se acumula hasta alcanzarlo y se devuelve el **punto medio** `(b_i + b_{i+1}) / 2` de esa cubeta. Error ≤ una cubeta (factor ≈ 1.246 entre límites). Valores extremos [I, calculados]: mínimo ≈ 1.12 ms; máximo ≈ 54 075 ms (todo lo que dure más de ~48 s satura ahí).
- Spans (lectura en DuckDB): `PERCENTILE_DISC(0.95) WITHIN GROUP (ORDER BY duration)` exacto. Rollup: `approx_quantile(duration, 0.5 | 0.95)` (`promotion.py:469-479`); master lo cambia a `quantile_disc` porque el estado aproximado no respeta el límite de memoria.

### 3.4 Promoción y compactación de spans (`apps/performance/promotion.py`) [V]

- `promote_spans` cada 300 s (`settings.py:984-988`): toma filas de staging con `id < uuid7(now − 5 min)`, por organización, hasta `BATCH_LIMIT_PER_ORG = 20_000`; agrupa por (fecha, hora) del **timestamp del span**; escribe `…/org_{id}/{YYYYMMDD}/{HH}/chunk_{time_ns}_{pid}.parquet` y borra exactamente esas filas (`DELETE … WHERE id = ANY(%s) AND organization_id = %s`). Si el borrado falla, elimina el chunk. Descarta spans sin timestamp, más viejos que `GLITCHTIP_SPAN_RAW_RETENTION_DAYS` (30) o más de 1 h en el futuro. Si se truncó, se re-encola.
- Esquema Parquet (`cold_storage.py:32-42`): `organization_id INT, project_id INT, transaction_name, span_id, transaction_id, op, description VARCHAR, duration DOUBLE, timestamp TIMESTAMPTZ(us)`.
- `compact_span_chunks` cada 900 s: una hora se **sella** `SEAL_GRACE = 20 min` después de terminar; los chunks se funden con `COPY (SELECT * FROM read_parquet([...])) TO … (FORMAT PARQUET, COMPRESSION ZSTD, ROW_GROUP_SIZE 20000)` en `{date}/{HH}.parquet`; luego escribe el rollup de la hora (por `project_id, transaction_name, op, description`: `count, sum_duration, min_duration, max_duration, p50, p95, transaction_count, hour_bucket`). Un día sellado se enrolla en `{date}.parquet`. **Un span que llega para una hora ya sellada se pierde.**
- Lectura (`glitchtip/cold_storage.py:523-590`): gana el nivel más nuevo (día > hora sellada > chunks).
- Concurrencia DuckDB: semáforo de proceso `max(2, DUCKDB_THREADS)`, espera 10 s; si no hay hueco, la lectura devuelve vacío y la compactación reintenta (`:297-332`). `DUCKDB_MEMORY_LIMIT` = 25 % de la memoria del contenedor con tope 256 MB; `DUCKDB_THREADS` = CPU del cgroup o `min(cpu, 4)` (`settings.py:352-402`).

### 3.5 Parametrización de descripciones (`apps/performance/parameterize.py`) [V]

- `op` que empieza por `db`: cadenas entre comillas simples → `%s`, literales numéricos → `%s`, `IN (%s, %s…)` → `IN (%s)`.
- `op` que empieza por `http`: quita query y fragmento; segmentos UUID, hex ≥ 32 y numéricos → `/%s`.
- Resto: solo segmentos numéricos de ruta. Corte a 500 caracteres.

### 3.6 Detección de N+1 (`cold_storage.py:180-261`) [V]

No es un detector por traza; es una agregación:

```sql
SELECT transaction_name, op, description,
       COUNT(*) AS total_spans, COUNT(DISTINCT transaction_id) AS transaction_count,
       ROUND(COUNT(*) * 1.0 / COUNT(DISTINCT transaction_id), 1) AS spans_per_txn,
       AVG(duration) AS avg_duration, SUM(duration) AS total_time
FROM read_parquet([...])
WHERE timestamp >= $1 AND timestamp < $2 [AND op LIKE 'db%'] [AND project_id IN (...)]
GROUP BY transaction_name, op, description
HAVING COUNT(*) * 1.0 / COUNT(DISTINCT transaction_id) > $umbral
ORDER BY spans_per_txn DESC LIMIT $n
```

Defaults: `op="db"`, `threshold=5.0`, `limit=50` (tope 100), últimos 7 días. Es decir: "la misma consulta parametrizada se repite, de media, más de 5 veces por transacción".

### 3.7 Tendencias y endpoints [V, `apps/performance/api.py`]

| Ruta (`/api/0/organizations/{org}/…`) | Fuente | Notas |
|---|---|---|
| `transaction-groups/` | Postgres | filtros `start/end` (sobre `last_seen`), `project[]`, `query` (icontains), `sort` ∈ `±created, ±avg_duration, ±count` (default `-avg_duration`) |
| `transaction-groups/{id}/` | Postgres | |
| `transaction-groups/{id}/spans/` | Parquet | grupos `(op, description)`: `count, avgDuration, p95Duration, totalTime`; top 50 por `total_time` |
| `span-groups/` | Parquet | organización entera; `op` (prefijo), `sort`, `limit` ≤ 100 |
| `n-plus-one/` | Parquet | §3.6 |
| `transaction-groups/{id}/trend/` | Parquet rollup | por **día**: `date, count, transactionCount, avgDuration, totalTime` |

Permisos `event:read|write|admin`. Ventana por defecto 7 días. La tendencia cuenta **spans**, no transacciones (`count` = spans; `transactionCount` = suma de distintos por hora, sobreestima). Salida de `TransactionGroupSchema`: `id, project, transaction, op, method, count, avgDuration, p50, p95, errorCount, firstSeen, lastSeen, errorRate, throughput`.

Retención: grupos con `last_seen` anterior a `GLITCHTIP_TRANSACTION_RETENTION_DAYS` (90) se borran en lotes de 500; Parquet crudo a los 30 días; rollups a los 90 (`apps/performance/maintenance.py`). Particiones de staging: 3 días.

---

## 4. Logs (`apps/logs`)

### 4.1 Modelo [V]

`LogEvent` (`apps/logs/models.py:40-166`): PK `(id, organization)`; `id` **UUIDv7 generado con el timestamp del cliente** (no hay columna de tiempo); `trace_id` UUID null; `organization`, `project` FK; `span_id` BIGINT con signo; `level` smallint (0 trace, 1 debug, 2 info, 3 warn, 4 error, 5 fatal); `severity_number` smallint null (OTel 1-24); `body` text; `service`, `environment`, `host` (255); `data` JSONB. Índices: `(org, -id)`, `(project, -id)`, `(org, level, -id)`, `(org, service, -id)`, `(org, environment, -id)`, `(org, host, -id)`, parcial `trace_id`. Particionado `RANGE(id)` diario → `HASH(organization_id)`.

`LogResource` (`:169-208`): `(organization, name, type ∈ service|environment|host)` único, `first_seen`, `last_seen`; alimenta los desplegables.

`LogProjectHourlyStatistic` (`apps/projects/models.py:220-243`): PK `(project, organization, date, level, service_bucket, environment_bucket)`; las cubetas son el **primer byte del MD5** del nombre (0-255; vacío → 0) (`logs/models.py:24-37`).

### 4.2 Entradas [V]

1. **Item `log` del envelope** (`event_ingest/views.py:283-311`): payload `{"items": [...]}`; cada item (`LogItemSchema`, `schema.py:676-768`) tiene `timestamp` (float; acepta ISO-8601 por sentry-dart ≤ 9.6.0), `level`, `body`, `trace_id`, `span_id`, `severity_number` y `attributes` con valores tipados `{"value": …, "type": …}`. Mapeo de atributos a columnas: `sentry.service`/`service.name` → `service`; `sentry.environment`/`deployment.environment.name` → `environment`; `host.name` → `host`; `sentry.severity_number` → `severity_number`. Se descartan `sentry.severity_text` y `sentry.message.template`. El resto pasa a `data`.
2. **Item `otel_log`** del envelope: un registro OTel por item, convertido con `otel_log_to_log_item` (`schema.py:828-882`).
3. **OTLP/HTTP nativo**: `POST /v1/logs` (barra final opcional; `glitchtip/urls.py:79`, `event_ingest/otlp_views.py`). Proyecto resuelto por la llave pública del DSN en la cabecera de autenticación. Acepta `application/x-protobuf` (default) y JSON (camelCase o snake_case); cuerpo comprimido según `Content-Encoding`. Respuestas: 200 con cuerpo vacío o `{}`; 401 DSN inválido; 404 si los logs están apagados; 413; 400 `Malformed OTLP logs payload`; 429 con `Retry-After`. Los atributos de `resource` se copian a cada registro (salvo `telemetry.sdk.*` y `telemetry.auto.*`); ids todo-cero se tratan como ausentes (`otlp.py`). No hay `/v1/traces` ni `/v1/metrics` (el enrutador de ingesta ya reserva el patrón, `ingest_asgi.py:15`).
- Severidad OTel → nivel: 1-4 trace, 5-8 debug, 9-12 info, 13-16 warn, 17-20 error, 21-24 fatal; si no, el texto; si no, `info` (`schema.py:776-799`).
- `GLITCHTIP_ENABLE_LOGS=False` ⇒ los items de log se ignoran en silencio.

### 4.3 Procesamiento (`apps/logs/process_logs.py:137-340`) [V]

- Cola `ingest` por lotes (tarea `ingest_logs`).
- Timestamp: número = epoch en segundos; cadena = ISO; ausente = hora del servidor. **Se rechaza si difiere más de 1 día del servidor** (`MAX_TIMESTAMP_DRIFT`), contando y avisando en el log del servidor.
- `trace_id` todo-cero o inválido → NULL. `span_id` hex → entero con signo de 64 bits (complemento a dos).
- Nivel: `LEVEL_MAP` (`warning` → warn); desconocido → info.
- Inserción con `COPY`; ante violación de unicidad reintenta con `INSERT … SELECT FROM unnest(...) ON CONFLICT DO NOTHING`. Un id fuera de las particiones existentes hace fallar el lote entero.
- La estadística horaria se agrupa por **hora del timestamp del cliente** (los eventos y transacciones usan la de recepción). Upsert sobre `projects_logprojecthourlystatistic` y sobre `logs_logresource` (`last_seen = NOW()`).

### 4.4 Búsqueda y API (`apps/logs/api.py`) [V]

| Ruta (`/api/0/organizations/{org}/…`) | Notas |
|---|---|
| `logs/` | filtros `project[]`, `level[]`, `service`, `environment`, `host` (exactos), `traceId`, `query`, `start`, `end`, `cursor`, `limit` (1-200, default 100) |
| `logs/{uuid}/` | busca en caliente y luego en frío |
| `logs/stats/` | series horarias por nivel desde la tabla de estadísticas; máximo 90 días |
| `logs/resources/?resource_type=` | 100 más recientes por `last_seen` |

- "Búsqueda de texto" = `body ILIKE '%…%'` con `\`, `%`, `_` escapados (`:164-167`). **No hay índice de texto**.
- Rango por defecto 7 días, traducido a `id >= uuid7(start) AND id < uuid7(end)`; orden `id DESC`.
- Cursor: base64 de `p=<uuid>`; página siguiente con `id < cursor`. Cabeceras de paginación con `hits` acotado a 1000 (solo se calcula en la primera página).
- Dos niveles: caliente (Postgres, últimos `GLITCHTIP_LOG_HOT_DAYS` = 7) y frío (Parquet por organización y día vía DuckDB). Estrategia "primero caliente"; el frío solo se consulta si la página no se llena.
- Salida `LogEventSchema`: `id, timestamp, level (texto), body, service, environment, host, traceID, spanID (hex de 16), severityNumber, data, projectId`.

### 4.5 Retención de logs (`apps/logs/maintenance.py`) [V]

- Con DuckDB: particiones de más de `GLITCHTIP_LOG_HOT_DAYS` (7) días se exportan a `cold_storage/logs_logevent/org_{id}/{YYYYMMDD}.parquet`, se desprenden (`DETACH … CONCURRENTLY` con reintentos) y se eliminan; los ficheros fríos se borran a los `GLITCHTIP_LOG_RETENTION_DAYS` (90).
- **Sin DuckDB (default): las particiones se borran a los `GLITCHTIP_LOG_RETENTION_DAYS` (90 días), no a los 7.**
- `GLITCHTIP_COLD_STORAGE_CLEANUP_ENABLED=False` delega el borrado frío a reglas de ciclo de vida del bucket.

---

## 5. Estadísticas (`apps/stats`, tablas `*HourlyStatistic`)

Tablas (todas particionadas por `RANGE(date)` semanal, `count` entero ≥ 0) [V]:

| Tabla | PK | Cubo de tiempo |
|---|---|---|
| `projects_issueeventprojecthourlystatistic` | `(project, organization, date)` | hora de recepción |
| `projects_transactioneventprojecthourlystatistic` | igual | hora de recepción |
| `projects_logprojecthourlystatistic` | + `level, service_bucket, environment_bucket` | hora del cliente |
| `uptime_uptimecheckhourlystatistic` | `(organization, date)` | hora del tick |
| `issue_events_issueaggregate` | `(issue, organization, date)` | por issue |

Upsert común (`event_ingest/process_event.py:1252-1284`): `INSERT … SELECT * FROM unnest(...) ON CONFLICT (...) DO UPDATE SET count = tabla.count + EXCLUDED.count`, con filas ordenadas para evitar interbloqueos.

`GET /api/0/organizations/{org}/stats_v2/` (`apps/stats/api.py`, permisos `org:read|write|admin`) [V]:
- Parámetros (`schema.py`): `category` ∈ `error|transaction`; `interval` ∈ `1d|1h|1m` (default `1h`); `project[]` (enteros ≥ −1); `field` ∈ `sum(quantity)|sum(times_seen)`; `start`, `end` obligatorios. Máximo 1000 intervalos (`(end − start).days` × 24 o × 1440), si no error de validación `Too many intervals`.
- `start` se trunca a la hora; `end` = hora siguiente truncada. 404 si el usuario no tiene proyectos coincidentes.
- SQL literal:

  ```sql
  SELECT gs.ts, sum(event_stat.count)
  FROM generate_series(%s, %s, %s::interval) gs (ts)
  LEFT JOIN projects_issueeventprojecthourlystatistic event_stat
  ON event_stat.date >= gs.ts AND event_stat.date < gs.ts +  interval '1 hour'
  WHERE event_stat.project_id = ANY(%s) or event_stat is null
  GROUP BY gs.ts ORDER BY gs.ts;
  ```

- Respuesta: `{"intervals": [ISO…], "groups": [{"series": {"<field>": [n…]}}]}`. Es el formato que consume la integración de Sentry para Grafana. Los `intervals` salen con `astimezone()` (zona del servidor).
- Bugs de 6.2.6 (confirmados por el CHANGELOG de 7.0.1): con `1d` solo cuenta la **primera hora** de cada día; con `1m` repite cada hora en 60 minutos; los intervalos donde solo otros proyectos tienen datos **desaparecen** de la serie (el `WHERE` anula el `LEFT JOIN`); no filtra por organización, así que recorre todos los hash.

Otros consumidores: el uso para cuota (§2.7) y `GET /api/0/stripe/…` de conteos por periodo.

---

## 6. Tareas en segundo plano

### 6.1 Motor

- `django-vtasks` 3.1.0 sobre la API `django.tasks` (`@task`, `.aenqueue()`), todo `async`. [V]
- Backend: con `VALKEY_URL` → `django_vtasks.backends.valkey.ValkeyTaskBackend` (`settings.py:1070-1075`); sin él → `django_vtasks.backends.db.DatabaseTaskBackend` (`:1002-1006`, app `django_vtasks.db`). En tests, `ImmediateBackend`.
- Colas (`settings.py:1011-1026`): `default` e `ingest` (por lotes: `count` 25 —`VTASKS_INGEST_BATCH_COUNT`—, `timeout` 2.0 s, concurrencia 12 —`VTASKS_INGEST_CONCURRENCY`—). Las tareas de la cola `ingest` reciben `tasks: list` y validan mensaje a mensaje, descartando los inválidos.
- `VTASKS_CONCURRENCY` lo lee la propia librería (aparece en `compose.yml` con 4). [I]
- **El scheduler se elige una sola vez en todo el clúster**: las entradas de `VTASKS_SCHEDULE` corren una vez por intervalo aunque haya varios procesos (`AGENTS.upstream.txt:61`). Los `aenqueue()` manuales sí pueden competir con la ejecución programada. [V el comentario; I el mecanismo]
- Modos de proceso: `bin/run-worker.sh` (`./manage.py runworker --scheduler`, `IS_WORKER=true`) o **all-in-one**: `GLITCHTIP_EMBED_WORKER=true` envuelve la app ASGI con `django_vtasks.asgi.get_worker_application` (`glitchtip/asgi.py:33-37`): web, worker y scheduler en un proceso y un bucle de eventos.
- Por tarea: scope aislado de sentry-sdk (`glitchtip/vtasks_context.py`) y cierre de conexiones async al terminar (`glitchtip/task_signals.py`).

### 6.2 Tareas periódicas (lista completa de `VTASKS_SCHEDULE`) [V]

| Nombre | Tarea | Frecuencia | Condición |
|---|---|---|---|
| `send-alert-notifications` | `apps.alerts.tasks.process_event_alerts` | `ALERT_NOTIFICATION_INTERVAL` = 60 s | siempre |
| `perform-maintenance` | `glitchtip.tasks.perform_maintenance` | `crontab(hour=5, minute=0)` diario | siempre |
| `uptime-dispatch-checks` | `apps.uptime.tasks.dispatch_checks` | 1 s | `GLITCHTIP_ENABLE_UPTIME` |
| `promote-spans` | `apps.performance.tasks.promote_spans` | 300 s | `GLITCHTIP_ENABLE_DUCKDB=true` |
| `compact-span-chunks` | `apps.performance.tasks.compact_span_chunks` | 900 s | `GLITCHTIP_ENABLE_DUCKDB=true` |
| `check-all-organizations-throttle` | `apps.organizations_ext.tasks.check_all_organizations_throttle` | 4 h | `BILLING_ENABLED` |

`perform_maintenance` (`glitchtip/tasks.py:30-58`): pasos aislados (un fallo no detiene el resto), con `gc.collect()` + `malloc_trim(0)` tras cada uno:

1. `maintain_partitions` — crea particiones futuras y borra las vencidas (§7.2).
2. `cleanup_old_transaction_events` — grupos y Parquet de spans (§3.7).
3. `cleanup_old_files` — `FileBlob` con más de `GLITCHTIP_FILE_RETENTION_DAYS` (90) sin `File` reciente, y huérfanos de más de 24 h; máximo 10 000 por pasada; borra primero la fila y luego el objeto.
4. `cleanup_old_issue_events` — con DuckDB: archiva particiones de más de `GLITCHTIP_EVENT_HOT_DAYS` (30) y borra el frío a los `GLITCHTIP_EVENT_RETENTION_DAYS` (90). Sin DuckDB no hace nada (lo cubre el paso 1).
5. `cleanup_old_issues` — issues con `last_seen` anterior a retención **+ 7 días**, en lotes de 1000, borrando a mano las dependientes (`issue_events/maintenance.py:47-195`).
6. `cleanup_old_debug_symbol_bundles` — por `last_used` anterior a la retención de ficheros.
7. `cleanup_old_releases` — releases con más de `GLITCHTIP_RELEASE_RETENTION_DAYS` (365), anulando antes las FK.
8. `cleanup_old_logs` (§4.5).
9. `sync_stripe_models` y `update_subscription_cycles` — solo con facturación.

No hay limpieza de `Notification` ni de `LogResource`.

### 6.3 Tareas bajo demanda [V]

`ingest_event`, `ingest_transaction`, `ingest_user_report`, `ingest_logs` (cola `ingest`); `perform_checks`, `send_monitor_notification`; `send_notification`; `check_organization_throttle`, `send_throttle_email`, `send_email_invite`, `delete_organization`; `delete_project` (reescribe los Parquet excluyendo el proyecto); `delete_issue_task`, `update_issues_task`; `assemble_artifacts_task`, `difs_assemble`.

### 6.4 Qué usa Valkey/Redis y qué pasa sin él [V]

`VALKEY_URL` (alias `REDIS_URL`, o componentes `VALKEY_HOST/PORT/DATABASE/PASSWORD` y sus alias `REDIS_*`); TLS con `rediss://`/`valkeys://` y `VALKEY_SSL_*` (`settings.py:909-924`, `:1048-1094`).

| Uso | Clave / detalle |
|---|---|
| Broker de tareas | `ValkeyTaskBackend` |
| Caché de Django | `django_vcache.backend.ValkeyCache` |
| Sesiones | `SESSION_ENGINE = cache` |
| Cola de issues para alertas | SET `alert_issue_ids`, TTL 3600 s, Lua atómico |
| Contador de uptime | `uptime_counter` |
| Páginas de estado | `status_page_monitors:{pk}`, 60 s |
| sentry-wizard | `setup-wizard-keys:v1:{hash}`, 600 s |
| Límite de invitaciones | `email_invite_throttle_{user_id}` |
| Candados | `org-throttle-{id}`, `overage-report-{stripe_id}` (60 s) |
| Ingesta | caché de bloqueo/throttle por proyecto (30 s) y deduplicación de eventos |
| Métricas | `observability_org_metrics`, 1 h |

Sin Valkey (`compose.e2e.no-valkey.yml`: `VALKEY_URL: ""`): caché en la tabla `django_cache` (`DatabaseCache`, `MAX_ENTRIES` 100 000), broker en Postgres, sesiones en BD (`django.contrib.sessions`), y las alertas evalúan todas las reglas cada minuto. El contador de uptime pasa a ser una escritura por segundo en la tabla de caché. El README lo resume: "Valkey is optional improved performance".

**Ojo**: el default de `VALKEY_URL` es `redis://redis:6379/0` (`settings.py:924`); para funcionar sin Valkey hay que poner la variable **vacía de forma explícita**.

---

## 7. Settings y operación

### 7.1 Variables de entorno y defaults (`glitchtip/settings.py`) [V]

**Identidad y seguridad**: `SECRET_KEY` (`change_me`, solo avisa); `GLITCHTIP_URL` ← `APP_URL` ← `GLITCHTIP_DOMAIN` (`http://localhost:8000`; debe empezar por http/https); `ALLOWED_HOSTS` (`*`); `POD_IP`; `BASE_PATH` / `FORCE_SCRIPT_NAME`; `CSRF_TRUSTED_ORIGINS`; `CORS_ORIGIN_ALLOW_ALL` (`True`), `CORS_ORIGIN_WHITELIST`; `SESSION_COOKIE_SECURE`/`CSRF_COOKIE_SECURE` (true si la URL es https); `SESSION_COOKIE_AGE`; `SECURE_HSTS_*`; `CSP_*`; `ENABLE_ADMIN` (`True`), `ENABLE_OPENAPI` (`True`); `GLITCHTIP_INSTANCE_NAME`; `TIME_ZONE` (`UTC`).

**Retención** (días):

| Variable | Default | Alias heredado |
|---|---|---|
| `GLITCHTIP_RETENTION_DAYS` | 90 | `GLITCHTIP_MAX_EVENT_LIFE_DAYS` |
| `GLITCHTIP_EVENT_RETENTION_DAYS` | = maestro | — |
| `GLITCHTIP_TRANSACTION_RETENTION_DAYS` | = maestro | `GLITCHTIP_MAX_TRANSACTION_EVENT_LIFE_DAYS` |
| `GLITCHTIP_SPAN_RAW_RETENTION_DAYS` | 30 | — |
| `GLITCHTIP_UPTIME_RETENTION_DAYS` | = maestro | `GLITCHTIP_MAX_UPTIME_CHECK_LIFE_DAYS` |
| `GLITCHTIP_FILE_RETENTION_DAYS` | = maestro | `GLITCHTIP_MAX_FILE_LIFE_DAYS` |
| `GLITCHTIP_LOG_RETENTION_DAYS` | = maestro | `GLITCHTIP_LOGS_COLD_DAYS` |
| `GLITCHTIP_RELEASE_RETENTION_DAYS` | 365 | — |
| `GLITCHTIP_EVENT_HOT_DAYS` | 30 | `GLITCHTIP_EVENTS_HOT_DAYS` |
| `GLITCHTIP_LOG_HOT_DAYS` | 7 | `GLITCHTIP_LOGS_HOT_DAYS` |

**Tamaños**: `GLITCHTIP_MAX_UNZIPPED_PAYLOAD_SIZE` 5 MiB (se aplica al descomprimir, en Rust); `DATA_UPLOAD_MAX_MEMORY_SIZE` `max(15 MiB, payload + 1 MiB)`; `GLITCHTIP_MAX_UNZIPPED_ARCHIVE_SIZE` 512 MiB; `GLITCHTIP_MAX_ARCHIVE_MEMBERS` 10 000; `MAX_ISSUES_PER_ALERT` 3; `SEARCH_MAX_LEXEMES` 3800 (constante); `PARTITION_HASH_BUCKETS` 2 (recomiendan `max_locks_per_transaction ≥ 512`).

**Funciones**: `GLITCHTIP_ENABLE_LOGS` (`True`), `GLITCHTIP_ENABLE_UPTIME` (`True`), `GLITCHTIP_ENABLE_MCP` (`False`), `GLITCHTIP_ENABLE_DUCKDB` (sin valor = apagado), `GLITCHTIP_RUST_INGEST` (`False`), `MAINTENANCE_EVENT_FREEZE`, `GLITCHTIP_PII_SCRUB_DEFAULT` (`{}`), `GLITCHTIP_THROTTLE_CHECK_INTERVAL` 5000, `GLITCHTIP_FREE_TIER_EVENTS` 1000, `ALERT_NOTIFICATION_INTERVAL` 60, `TASK_DEBOUNCE_DELAY` 30, `PROXY_ENV` (`False`), `GLITCHTIP_MALLOC_TRIM_INTERVAL` 3600.

**Registro de usuarios** (`:1267-1273`, `apps/users/utils.py`): `ENABLE_USER_REGISTRATION` (`True`); `ENABLE_SOCIAL_APPS_USER_REGISTRATION` (= la anterior); `ENABLE_ORGANIZATION_CREATION` (`False`; el alias `ENABLE_OPEN_USER_REGISTRATION` **tiene prioridad**). Con el registro cerrado, **el primer usuario siempre puede registrarse** (`ENABLE_USER_REGISTRATION or not User.objects.exists()`). Login solo por correo; `ACCOUNT_EMAIL_VERIFICATION` = `optional` con correo, `none` sin él; MFA `totp`, `webauthn`, `recovery_codes`; passkeys activadas.

**Correo** (`:838-872`, `:1169-1223`): `EMAIL_URL` (pisa los `EMAIL_*`), o `EMAIL_HOST`, `EMAIL_PORT`, `EMAIL_HOST_USER`, `EMAIL_HOST_PASSWORD`, `EMAIL_USE_TLS`, `EMAIL_USE_SSL`, `EMAIL_TIMEOUT`, `EMAIL_FILE_PATH`; `EMAIL_BACKEND` (SMTP); `DEFAULT_FROM_EMAIL` (`webmaster@localhost`); Anymail con las llaves de Mailgun, SendGrid, Postmark, Mandrill, Sendinblue, Mailjet, Postal, SparkPost y Scaleway (más `EMAIL_BACKEND=anymail.backends.…`). `EMAIL_ENABLED` se autodetecta: verdadero si hay cualquier variable de transporte, Anymail o un backend no default; si no, **el correo queda desactivado en silencio** y `/api/settings/` no anuncia la función `email`. Invitaciones: `EMAIL_THROTTLE_COUNT` 50 por `EMAIL_THROTTLE_INTERVAL` 300 s por usuario; `EMAIL_INVITE_REQUIRE_VERIFICATION` (`False`); `ACCOUNT_EMAIL_SUBJECT_PREFIX` (`""`).

**Ficheros** (`:1128-1161`): `DEFAULT_FILE_STORAGE` (sistema de ficheros de Django; `MEDIA_ROOT` `""`). Si hay `AWS_S3_ENDPOINT_URL` fuerza `S3Boto3Storage`. Variables `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, `AWS_STORAGE_BUCKET_NAME`, `AWS_LOCATION`, `AWS_S3_USE_SSL`, `AWS_S3_VERIFY`; Azure (`AZURE_*`) y GCS (`GS_*`) vía django-storages. El Dockerfile da permisos sobre `/code/uploads`.

**Base de datos**: `DATABASE_URL` (o `DATABASE_HOST/NAME/USER/PASSWORD/PORT`), `READ_ONLY_DATABASE_URL`, `MAINTENANCE_DATABASE_URL` (migraciones y mantenimiento), pool `DATABASE_POOL_MIN_SIZE` 2, `MAX_SIZE` 20, `TIMEOUT` 30, `DATABASE_POOL_MAX_LIFETIME`; cursores de servidor desactivados (PgBouncer).

**Proxy** — `TRUSTED_PROXIES` se lee del entorno en `glitchtip/asgi.py:312-322`, no en settings: default `*`; una lista separada por comas de IP/CIDR lo restringe. Se aplica con `granian.utils.proxies.wrap_asgi_with_proxy_headers` (`X-Forwarded-For`, `X-Forwarded-Proto`). Con `*` cualquier cliente elige su IP.

**Autotelemetría**: `SENTRY_DSN`, `SENTRY_FRONTEND_DSN`, `SENTRY_SAMPLE_RATE` 1.0, `SENTRY_TRACES_SAMPLE_RATE` 0.01, `SENTRY_ENABLE_LOGS`, `SENTRY_SERVICE_NAME`; si el DSN apunta a la propia instancia usa `InternalTransport` (sin HTTP). `LOG_LEVEL` (`WARNING` en settings; `bin/run-web.sh` y `bin/run-worker.sh` exportan `INFO`), `DJANGO_LOGGING_HANDLER_CLASS`.

**Otros**: `STRIPE_*` (activan `BILLING_ENABLED`), `GLITCHTIP_LICENSE_KEY` / `I_PAID_FOR_GLITCHTIP` (oculta el banner de apoyo), `PLAUSIBLE_*`, `CHATWOOT_*`, `SOCIALACCOUNT_PROVIDERS_*`, `SOCIAL_AUTH_BLOCK_PRIVATE_IPS`.

### 7.2 Particiones (`glitchtip/management/commands/maintain_partitions.py`) [V]

| Tabla | Clave | Intervalo | Se crean | Se borran |
|---|---|---|---|---|
| `issue_events_issueevent` | UUIDv7 | día | hoy + 7 días | a la retención de eventos (si no hay frío) |
| `logs_logevent` | UUIDv7 | día | hoy + 7 días | lo hace el mantenimiento de logs |
| `performance_spanstaging` | UUIDv7 | día | hoy + 7 días | 3 días |
| `uptime_monitorcheck` | UUIDv7 | **semana** | 3 semanas | retención de uptime, semana completa |
| agregados y estadísticas horarias | timestamp | semana | 4 semanas | su retención, semana completa |

Cada rango lleva `PARTITION_HASH_BUCKETS` sub-particiones por `organization_id`. Nombres `tabla_YYYYMMDD`. Regla del proyecto: **nunca particiones DEFAULT** (`AGENTS.upstream.txt`): si falta la partición, la inserción falla con ruido. `UUID7Helper` (`glitchtip/partition_manager.py:25-170`): 48 bits de ms + versión 7 + 12 bits aleatorios + variante + 62 bits aleatorios; límites deterministas con los bits aleatorios a cero.

### 7.3 Servidor y arranque [V]

- Imagen `python:3.14-slim`, usuario `app` (uid 5000), puerto 8000, `CMD ./bin/start.sh`; extensiones de DuckDB (`httpfs`, `aws`) preinstaladas en `/opt/duckdb/extensions` (`Dockerfile`).
- `bin/start.sh`: `SERVER_ROLE` ∈ `web` (default) | `worker` | `worker_with_beat` | `all_in_one`; `web` + `GLITCHTIP_EMBED_WORKER=true` ⇒ `all_in_one`. Soporte de dynos de Heroku.
- `bin/run-granian.sh`: `granian --interface asginl|asgi glitchtip.asgi:application --host 0.0.0.0 --port 8000 --workers N --no-ws`; `N` = `GRANIAN_WORKERS` ← `WEB_CONCURRENCY` ← 1; `asgi` (con lifespan) solo si MCP está activo; `GRANIAN_WORKERS_KILL_TIMEOUT` 60 s; estáticos por `GRANIAN_STATIC_PATH_MOUNT=static` si existe el directorio (y entonces se quita WhiteNoise).
- `bin/run-all-in-one.sh`: salvo `SKIP_INIT`, corre `migrate`, `maintain_partitions`, `bootstrap_dev` opcional y `createcachetable`; exporta `GLITCHTIP_EMBED_WORKER=true`; fija `GRANIAN_WORKERS_MAX_RSS` al 50 % del límite del cgroup (mínimo 1024 MiB; 2048 sin límite); interfaz `asgi`.
- `bin/run-migrate.sh`: `migrate`, `createcachetable`, `maintain_partitions`.
- `bin/tune-malloc.sh`: `MALLOC_ARENA_MAX` = 2 × CPU del cgroup, `MALLOC_MMAP_THRESHOLD_` y `MALLOC_TRIM_THRESHOLD_` = 65536. Comentario: RSS base de 483 MB a 223 MB sin perder rendimiento.
- `bin/run-uwsgi.sh` sigue existiendo (WSGI, obsoleto).
- Cadena ASGI (`glitchtip/asgi.py`): Django → `IngestDispatcher` (rutas de ingesta con middleware mínimo, o manejador Rust) → worker embebido → despachador MCP → cabeceras de proxy → `PeriodicMemoryTrim` (cada ~3600 s ±50 %).
- Estado de salud: `GET /_health/` → `200 ok` (texto, **sin tocar BD ni caché**); `GET /api/0/internal/health/` → `{"healthy": {}, "problems": []}` (`glitchtip/views.py`). `healthcheck.py` consulta `http://localhost:8000/_health/` con 5 s.
- `/api/settings/` expone las funciones activas (`logs`, `uptime`, `mcp`, `email`), banderas de registro y versión.

### 7.4 Métricas Prometheus (`apps/observability`) [V]

- `ENABLE_OBSERVABILITY_API=true` añade el middleware de `django-prometheus` y la ruta **`GET /metrics`** (sin barra final y **sin autenticación**, `glitchtip/urls.py:80-83`).
- Métricas propias: `glitchtip_organizations` y `glitchtip_projects_total` (Gauge, cacheadas 1 h). El resto son las de django-prometheus y las de proceso (`process_cpu_seconds_total`, `process_resident_memory_bytes`).
- Con varios workers usa `PROMETHEUS_MULTIPROC_DIR` (`/tmp/prometheus_multiproc`).
- `monitoring/prometheus/prometheus.yml` apunta a `/api/0/observability/django/` con token: ruta que **no existe** en este árbol (configuración obsoleta). `django.rules` son reglas de grabación genéricas.

### 7.5 Benchmarks y huella de memoria (línea base) [V, `benchmarks/README.md`, `benchmarks/INGEST_AB_FINDINGS.md`]

**A/B de ingesta Python vs Rust** (`bench_ingest_ab.py`): dos servidores de la misma imagen arrancados con `bin/run-all-in-one.sh` (1 worker granian, worker embebido), cada uno con su Postgres y su Valkey; segmentos intercalados con cargas idénticas byte a byte; un segmento termina cuando el worker drena (CPU ociosa en `/metrics`). Se desactivan el despacho de uptime de 1 s y el recorte de memoria horario. Cargas: `prodmix` (55 % errores, 20 % transacciones, 10 % logs, 15 % items ignorados; tamaños log-normales, mediana 25 KB, cola de 2 MiB, gzip), `junk`, `burst`, `oversized` (6 MiB → 413), `header_dsn`.

Línea base del 15-jul-2026 (glitchtip-rust 0.6.0; Intel Core Ultra 7 258V; 2 CPU y 2 GB para el servidor; 6 segmentos, 2000 peticiones, concurrencia 100):

| Carga | Métrica | Python | Rust |
|---|---|---:|---:|
| prodmix | s de CPU por 10k eventos aceptados | 46.9 | 26.3 (−44 %) |
| prodmix | RSS asentado, primero → último (MB) | 290 → 320 | 213 → 243 |
| prodmix | peticiones por segundo | 295 | 447 (+52 %) |
| junk | s de CPU por 10k peticiones | 24.4 | 10.0 |
| oversized | s de CPU por 10k peticiones | 237 | 167 |
| oversized | RSS asentado (MB) | 659–1259 | 258–284 |
| burst | RSS pico / asentado (MB) | 492 / 448 | 241 / 238 |

Lectura: ≈ 4.7 ms de CPU por evento en Python y ≈ 2.6 ms en Rust, **incluyendo** el procesamiento del worker (que es el mismo Python en ambos brazos). Ambos crecen ~30 MB en 12 000 envelopes.

**Crecimiento de memoria** (`bench_ingest_memory.py`): pila propia con `tc netem` (100 ms ± 10 ms hacia Postgres y Valkey), oleadas de 2000 peticiones a concurrencia 500, muestreo de `memory.current` cada 0.5 s, límite de 1 GB. Motivo declarado: "en producción el proceso web crece de ~300 MB a ~3 GB en varios días". El README no publica resultados numéricos de esta prueba.

Otras cifras de referencia: README del backend, "runs with as little as 512MB of ram"; CHANGELOG 7.0.0, en una instalación ocupada el mínimo horario de RSS se mantuvo en ~500 MB durante 17 h y, al quitar el reciclado por memoria, el p95 pasó de ~1.1 GB a ~2.7 GB con pico de 3.4 GB (ráfagas, no fuga). Objetivo de escala declarado: 10 000 organizaciones y 100 millones de eventos (`AGENTS.upstream.txt`).

---

## 8. Otros módulos

### 8.1 `apps/importer` [V]

- `POST /api/0/import/` (`org:admin`; cuerpo `url, authToken, organizationSlug`) y comando `./manage.py import <url> <auth_token> <organization_slug>` (este crea usuarios; la web no).
- `GlitchTipImporter` (`importer.py`): comprueba el token con `GET {url}/api/0/` (espera `user` no vacío) y descarga de la instancia remota: organización, miembros, proyectos, llaves de cada proyecto, equipos y miembros de equipo; los carga con recursos de `django-import-export`. Asume JSON hostil y vuelve a acotar todo a la organización destino. Peticiones con la sesión segura anti-SSRF (`GLITCHTIP_ALLOW_PRIVATE_IPS`).
- **No importa issues, eventos, releases, alertas ni monitores**, ni sigue la paginación (una sola página por recurso; corregido en 7.0.0). Conserva ids y llaves de proyecto, así que los DSN siguen valiendo.
- `./manage.py import_legacy_events` es otra cosa: migra eventos de la tabla V1 interna a la particionada.

### 8.2 `apps/wizard` (sentry-wizard) [V]

- `GET /api/0/wizard/` (sin autenticación): genera un hash de 64 caracteres `[a-z0-9]` y guarda `"empty"` en caché 10 min.
- `POST /api/0/wizard-set-token/` (autenticado, `{hash}`): guarda en esa clave hasta 50 proyectos del usuario con sus llaves y un token de API con scope `project:releases` (lo crea si falta).
- `GET /api/0/wizard/{hash}/`: devuelve `{apiKeys, projects}`; 400 si sigue vacío, 404 si expiró. `DELETE /api/0/wizard/{hash}/` lo borra.
- Depende de la caché (Valkey o tabla).

### 8.3 `apps/stripe` (resumen) [V superficial]

Facturación del SaaS: modelos espejo `StripeProduct` (con `events` = cuota), `StripePrice`, `StripeSubscription` (con ciclos mensuales virtuales para planes anuales y contadores de excedente) y `SupportLicense`; API bajo `/api/0/stripe/` (productos, suscripción, checkout, portal, conteos de uso, excedentes medidos); webhooks en `/stripe/webhook/`; correo "support license". Se activa solo con `STRIPE_PUBLIC_KEY` y `STRIPE_SECRET_KEY`. Lo único que toca el resto del sistema es `event_throttle_rate` (§2.7) y la cancelación al borrar una organización.

### 8.4 `apps/users`, invitaciones, equipos [V]

- `User` (`apps/users/models.py:76-128`): `email` único sin distinguir mayúsculas, `name`, `is_staff`, `is_active`, `analytics` JSON, `created`, `subscribe_by_default`, `options` JSON. Sin nombre de usuario.
- Autenticación y registro: django-allauth en modo *headless* (`/_allauth/…`), proveedores sociales (GitHub, GitLab, Google, Microsoft, Gitea, Nextcloud, DigitalOcean, Okta, OIDC) y SSO OIDC por organización: entrar por el proveedor de una organización añade al usuario a ella (`apps/users/signals.py`).
- API: `/api/0/users/`, `/users/{id|me}/` (borrar la propia cuenta solo si no es owner), `/users/me/emails/`, `/users/me/emails/confirm/`, `/users/me/notifications/`, `/generate-recovery-codes/`.
- Invitaciones (`organizations_ext/api.py:196-262`, `invitation_backend.py`): `POST organizations/{org}/members/` exige rol manager; con el registro cerrado solo se puede invitar a usuarios ya existentes; límite de 50 cada 5 min; crea un `OrganizationUser` con `email` y sin usuario. Token tipo restablecimiento de contraseña con hash `pk + timestamp`, válido 15 días. Enlace `{GLITCHTIP_URL}/accept/{org_user_id}/{token}/`. Correo "You are invited to GlitchTip" (plantillas `invite-user-drip.*`).
- Roles de organización: Member 0, Admin 1, Manager 2, Owner 3.
- `Team` (`apps/teams/models.py`): `slug` único por organización, M2M `members` (a `OrganizationUser`) y `projects`. **Los equipos deciden quién recibe correos de alerta** (§2.5). API en `apps/teams/api.py` (CRUD, miembros, vínculo equipo-proyecto).
- Correos de cuenta (plantillas `templates/account/email/`): confirmación ("Please Confirm Your Email Address", "Verify Your GlitchTip Account Email") y restablecimiento ("Password Reset For Your GlitchTip Account").

---

## 9. Licencias y obligaciones

| Componente | Licencia | Dónde |
|---|---|---|
| Backend GlitchTip | MIT, © 2019 GlitchTip | `LICENSE` |
| Frontend GlitchTip | MIT, © 2020 GlitchTip | `glitchtip-frontend/LICENSE` |
| Repo meta | MIT, © 2023 David Burke | `meta/LICENSE` |
| Directorio `sentry/` (culprit, eventtypes, stacktraces, utils) | BSD 3 cláusulas, © 2019 Sentry | `sentry/LICENSE`, `NOTICE.md` |
| `bitfield/` | copia de django-bitfield 2.2.0 **sin fichero de licencia** en el árbol | `bitfield/__init__.py` |
| Docs del frontend | parte basada en sentry-docs cuando era Apache 2.0 | `glitchtip-frontend/NOTICE.md` |

- **MIT** (código, plantillas de correo, HTML de la página de estado, traducciones `messages.{fr,nb,ru}.xlf` del frontend): se puede copiar, modificar, cerrar y vender. Única obligación: conservar el aviso de copyright y el texto de la licencia "en todas las copias o partes sustanciales". En un producto cerrado basta un fichero de avisos de terceros. Reimplementar el **comportamiento** leyendo el código no crea obra derivada; copiar plantillas, textos, SQL o traducciones sí obliga a la atribución.
- **BSD-3** (`sentry/`): conservar copyright y condiciones en fuente y en la documentación de los binarios, y no usar el nombre de Sentry para promocionar. Solo aplica si se porta ese código (normalización de stacktraces, culprit).
- **bitfield**: upstream (disqus/django-bitfield) se distribuye bajo Apache 2.0 [I: no está en el árbol; confirmar antes de copiar nada]. Para un clon en Rust no hace falta: basta reimplementar la máscara de bits de scopes.
- **Marca**: MIT no concede derechos sobre el nombre ni el logo. Las plantillas llevan `images/logo.png`, "Powered by GlitchTip", `X-Mailer: GlitchTip` y textos "GlitchTip Alert": hay que sustituirlos por marca propia.
- **`AI_POLICY.md`**: es una norma para **contribuir a GlitchTip** (resumen humano, declarar uso de IA, sala limpia respecto al código y la documentación de servidor de Sentry, que son BSL/FSL). No es una condición de licencia y no obliga a un proyecto independiente. Sí conviene imitar la disciplina de sala limpia: para formatos de cable, leer solo los SDK de Sentry (MIT), nunca `getsentry/sentry` ni `docs.sentry.io`.
- Dependencias que no se heredan al reescribir pero conviene conocer: DuckDB (MIT), arro3, granian, django-vtasks y django-vcache (del mismo autor), `glitchtip-rust` (rueda en PyPI; su licencia no está en estos repos).

Esto es una lectura técnica de las licencias, no asesoría legal.

---

## 10. Diferencias de master (7.0.0 / 7.0.1 sin publicar) en estas áreas

Fuente: `master:CHANGELOG` líneas 1-87 y diffs de directorio. [V]

**Proceso y operación**
- **Proceso único**: desaparece la separación web/worker; cada réplica sirve HTTP, worker y scheduler. `bin/run-worker.sh` solo imprime un error; se eliminan `run-celery*.sh`, `run-beat.sh` y `run-uwsgi.sh`. `IS_WORKER`, `GLITCHTIP_EMBED_WORKER` y `SERVER_ROLE` dejan de tener efecto.
- Se elimina WSGI (uWSGI). PostgreSQL 15 mínimo (Django 6.1). Actualizar a 7.0 exige estar en ≥ 6.0.9.
- **Se retiran los alias heredados de variables** (`GLITCHTIP_MAX_EVENT_LIFE_DAYS` → `GLITCHTIP_RETENTION_DAYS`, etc.): el nombre viejo se ignora con un aviso y la retención vuelve al default, **borrando datos** en el siguiente mantenimiento. `ENABLE_OPEN_USER_REGISTRATION` → `ENABLE_ORGANIZATION_CREATION`. Siguen valiendo `GLITCHTIP_DOMAIN`, `FORCE_SCRIPT_NAME` y `REDIS_*`.
- **`TRUSTED_PROXIES` pasa de `*` a `private`** (`master:glitchtip/proxy_headers.py`): `X-Forwarded-For` se lee desde la derecha saltando proxies de confianza; admite direcciones, redes y `private`, `loopback`, `cloudflare`. En 7.0.1 la IP del usuario en los eventos sale de ahí y se elimina django-ipware.
- Se quita el reciclado de workers por memoria (`GRANIAN_WORKERS_MAX_RSS`); recomiendan `GRANIAN_WORKERS_LIFETIME`.
- Estáticos comprimidos (brotli/gzip) servidos por una app ASGI propia; respuestas de la API comprimidas.
- La ingesta Rust es obligatoria (`GLITCHTIP_RUST_INGEST` desaparece). Simbolicación desde `gt_rust.symbolic`.
- Nuevas variables: `DATABASE_IAM_AUTH`, `DATABASE_PREPARE_THRESHOLD`, `DATABASE_SSLMODE`, `DATABASE_SSLROOTCERT`. Desaparecen de settings `PLAUSIBLE_*` y `USE_ASYNC_SERVER`; `DATABASE_CONN_MAX_AGE` queda retirada (se ignora con aviso, `master:glitchtip/startup.py:164-168`).
- django-vtasks 3.2.0: el scheduler ya no se detiene para siempre ante un error transitorio del broker (que **apagaba en silencio todas las alertas**), y los reintentos usan espera exponencial.

**Alertas**
- Nuevo tipo `slack` (Block Kit: `header`, `section` mrkdwn con `:rotating_light: *<url|título>*`, contexto con proyecto y etiquetas), para issues y uptime. El tipo `webhook` se renombra a "Generic webhook (Mattermost, Rocket.Chat, and more)".
- `ProjectAlert.environments` (array, máximo 100): filtra por entorno eventos y monitores.
- Evaluación reescrita (7.0.1): la ventana termina en el `last_seen` de la issue, no en la hora de ejecución; tope de retraso de 1 h; solo issues sin resolver o resueltas (las ignoradas no alertan); la ingesta encola la issue después de escribir los eventos.
- Color para issues de nivel warning.

**Uptime**
- Motivo detallado del fallo en `MonitorCheck.data["failure"]` (`status`, `error` ≤ 200 caracteres, `blocked`, `redirects`) y nuevo `apps/uptime/reasons.py` que arma la frase al leer.
- Tope de monitores por organización en instalaciones con facturación (default 100).
- Ordenación de monitores; las páginas de estado se filtran por organización; uptime llega a Feishu.

**Performance y logs**
- **Ingesta de items `span` (span v2)** y sentry-sdk 3 (último merge de master): un span de segmento cuenta como una transacción; el resto va a staging.
- Promoción de spans paginada por clave (`PROMOTE_PAGE_ROWS = 5_000`); rollup con `quantile_disc`.
- Logs: un timestamp malformado ya no tumba el lote; reescala epoch en ms/µs/ns; elimina bytes NUL.
- Lecturas y escrituras frías sobre S3 firman con región explícita.

**API y permisos**
- Rutas por organización aceptan id numérico además del slug; los slugs no pueden ser solo dígitos.
- Permisos más estrictos y errores 403 que nombran el rol requerido.
- `stats_v2` corregido (§5): cambian los números que ve Grafana.
- Importador: sigue la paginación; proyectos y equipos se emparejan por slug y **reciben ids y llaves nuevos** (los DSN cambian tras importar por web).

---

## Trampas para una reimplementación

1. **No clonar Celery ni `CELERY_*`**: el contrato real son seis tareas periódicas con elección de un único scheduler, más colas `default` e `ingest` (lotes de 25, 2 s).
2. **Tick de uptime ≠ segundo de reloj**: `(tick + id) % interval`. Si se reimplementa con reloj real cambia la fase de cada monitor; decidirlo de forma explícita y documentarlo.
3. **"Ping" es un HEAD y cualquier status cuenta como arriba**, incluso 500. GET/POST comparan el status exacto (default 200) tras seguir redirecciones. POST no envía cuerpo ni cabeceras propias.
4. **El tipo `SSL` existe en la API pero no hace nada** (siempre caído, `reason` nulo). Hay que aceptarlo en el esquema; implementarlo de verdad es una mejora, no compatibilidad.
5. **Primer chequeo notifica**: de `None` a `True` también es cambio de estado ("is back up" en un monitor nuevo).
6. **Uptime no cae a correo**: sin destinatario explícito en una alerta con `uptime=true`, y sin proyecto en el monitor, no se avisa a nadie. Las alertas de issues sí caen a correo si no hay destinatarios.
7. **Una issue alerta una sola vez por regla, para siempre.** No hay re-alerta por regresión. Las `Notification` nunca se limpian.
8. **El umbral es por issue**, no por proyecto: 100 issues con un evento cada una no disparan una regla de "10 eventos en 5 minutos".
9. **Entrega de webhooks a ciegas**: sin reintentos, sin mirar el status, `is_sent=True` siempre y el endpoint de prueba responde `sent` aunque falle. Es una oportunidad clara de mejora, pero no romper el formato.
10. **Erratas que son contrato**: `mrkdown_in` en el webhook genérico; `color: null` en Discord para niveles sin color; el título de Google Chat nunca lleva el recuento.
11. **Correo con todos los destinatarios en `To:`**; solo los proveedores con envío por lotes los ocultan.
12. **Solo los miembros de equipos del proyecto reciben correos**; un owner sin equipo no recibe nada.
13. **Sin DuckDB no hay spans**: la instalación por defecto solo tiene agregados por transacción. Los percentiles son históricos acumulados (sin ventana), con error de una cubeta y saturación a ~54 s.
14. **El "N+1" es un promedio de repeticiones por transacción**, no un análisis de la traza.
15. **Spans tardíos se pierden** al sellarse la hora (20 min de gracia) y la promoción no tiene candado propio: una ejecución concurrente duplica filas en Parquet.
16. **El id del log lleva la hora del cliente**; un reloj desviado más de 1 día descarta el log, y uno que apunte fuera de las particiones creadas (hoy + 7 días) tumba el lote. Las estadísticas de logs usan hora de cliente y las de eventos hora de servidor.
17. **Búsqueda de logs = `ILIKE` sin índice**, y el recuento `hits` está topado en 1000.
18. **Retención de logs sin frío = 90 días**, no 7: "hot days" solo aplica cuando hay almacenamiento frío.
19. **Retención por particiones enteras**: semanales para uptime y estadísticas (hasta 7 días de más), y las issues se borran con 7 días de margen. Sin partición DEFAULT: una partición ausente es un error visible.
20. **`stats_v2` de 6.2.6 está mal** (1d, 1m e intervalos que desaparecen). Grafana se construyó contra ese comportamiento; decidir si se replica 6.2.6 o 7.0.1.
21. **`VALKEY_URL` tiene default** (`redis://redis:6379/0`): "sin Valkey" exige cadena vacía. Sin él, las alertas evalúan todas las reglas cada minuto y el tick de uptime escribe en BD cada segundo.
22. **`GLITCHTIP_MAX_EVENT_LIFE_DAYS` del despliegue actual vale en 6.2.6 pero se ignora en 7.0**, con borrado de datos al volver al default. Un clon debería aceptar ambos nombres.
23. **`/metrics` y `/_health/` sin autenticación**, y la salud no comprueba dependencias. El `prometheus.yml` de ejemplo apunta a una ruta inexistente.
24. **`TRUSTED_PROXIES=*` por defecto** en 6.2.6: la IP del cliente es falsificable; en 7.0 el default es `private`.
25. **Correo desactivado en silencio** si no hay ninguna variable de transporte: las tareas corren y no envían nada.
26. **La API de alertas devuelve la `api_key` de Zulip** y los endpoints de uptime no comprueban scopes de token.
27. **Páginas de estado incompletas**: sin API para asociar monitores, editar o borrar; solo desde el admin.
28. **El importador no trae issues ni eventos**: migrar el histórico desde el GlitchTip actual exige un camino propio (leer Postgres y los Parquet directamente).
29. **Throttling solo con Stripe**: sin facturación no hay cuota automática. Si rabbit-tracer quiere cuotas, la rampa 10/50/100 % y los pesos 1 / 1 / 0.1 / 0.1 son el modelo, pero el disparador hay que diseñarlo.
30. **La línea base de rendimiento incluye Rust**: ≈ 2.6 ms de CPU por evento y ~240 MB de RSS asentado en el brazo Rust con un worker; superar eso exige ganar sobre todo en el procesamiento posterior (hoy Python).
