# A — GlitchTip: ingesta, procesamiento y agrupación (estudio para rabbit-tracer)

Referencia principal: `backend-6.2.6` (tag v6.2.6, lo desplegado). Comparación: `glitchtip-backend` master (7.0.1 sin publicar).
Rutas relativas a `.referencia/glitchtip-backend-6.2.6/` salvo que se indique.
Paquete Rust: clonado en `.referencia/glitchtip-rust-0.9.0` (tag v0.9.0, el que fija 6.2.6 en `uv.lock:1395`) y `.referencia/glitchtip-rust-0.12.0` (v0.12.0, el de master).

Marcas: **[V]** = verificado leyendo el código citado. **[I]** = inferido (comportamiento de una librería que no está en el árbol, o deducción). **[T]** = confirmado por un test del repo.

---

## 0. Lo esencial en diez líneas

1. La agrupación de GlitchTip **no usa el stacktrace**. El hash es `md5(title + culprit + str(type))`, o la concatenación del `fingerprint` del cliente. No hay hashing por frames, ni `context_line`, ni variantes app/system como en Sentry. [V]
2. Todo el trabajo pesado va a cola. La petición HTTP solo autentica, valida, limpia PII, deduplica por `event_id` (caché, 300 s) y encola. [V]
3. El worker procesa **lotes** de hasta 25 mensajes (o 2 s) por tarea, con SQL crudo y `COPY`. [V]
4. En 6.2.6 hay **dos implementaciones** del endpoint envelope: la vista Python (por defecto) y un pipeline Rust (`gt_rust.ingest`) tras `GLITCHTIP_RUST_INGEST` (por defecto `False`, `glitchtip/settings.py:933`). No pude ver el entorno de producción: hay que comprobar esa variable. En 7.0 el brazo Rust es obligatorio. [V]
5. El framing del envelope y la descompresión ya son Rust en ambos brazos (`gt_rust.envelope.parse_envelope`). [V]
6. No hay `X-Sentry-Rate-Limits`. Solo `429` + `Retry-After`. [V]
7. Se descartan en silencio: sesiones, client reports, attachments (salvo minidump), check-ins, perfiles, replays, spans (6.2.6), trace metrics. [V]
8. Un tipo de item desconocido **corta** el procesamiento del resto del envelope, pero la respuesta sigue siendo 200. [V]
9. Sourcemaps con la librería `symbolic` (`SourceMapCache`), DIFs nativos con `symbolic.Archive/SymCache`, ProGuard con `ProguardMapper`. Minidump: soporte mínimo, sin stackwalking. [V]
10. PII scrubbing en servidor, `TRUSTED_PROXIES` e ingesta Rust **ya existen en 6.2.6** (desde 6.2.1); 7.0 cambia sus valores por defecto, no los introduce. [V]

---

## 1. Rutas HTTP de ingesta

### 1.1 Tabla

| Ruta | Método | Dónde se monta | Handler |
|---|---|---|---|
| `/api/<int:project_id>/envelope/` | POST | `glitchtip/urls.py:28` (Django `path`, antes que ninja) | `apps/event_ingest/views.py:83` `event_envelope_view` |
| `/api/<int:project_id>/minidump/` | POST | `glitchtip/urls.py:29` | `views.py:387` `minidump_view` |
| `/v1/logs` y `/v1/logs/` | POST | `glitchtip/urls.py:34` (`re_path r"^v1/logs/?$"`) | `apps/event_ingest/otlp_views.py:52` `otlp_logs_view` |
| `/api/{project_id}/store/` | POST | ninja: `glitchtip/api/api.py:57` `api.add_router("", event_ingest_router)` + `urls.py:43` `path("api/", api.urls)` | `apps/event_ingest/api.py:54` `event_store` |
| `/api/{project_id}/security/` | POST | ídem | `api.py:90` `event_security` |
| `/api/embed/error-page/` | GET, POST | `glitchtip/api/api.py:82` `api.add_router("embed", embed_router)` | `apps/event_ingest/embed_api.py:93` y `:139` |

No existen: `/unreal/`, `/tunnel`, `/csp-report/`, NEL, Expect-CT, HPKP, `/v1/traces`, `/v1/metrics`. Busqué `unreal|tunnel|csp-report|expect-ct|hpkp` en `apps/` y `glitchtip/` sin resultados. El regex de ingesta nombra `v1/(logs|traces|metrics)` pero solo `logs` tiene URL; los otros dos dan 404. [V]

La barra final es obligatoria en `envelope`, `store`, `security` y `minidump`. Solo `/v1/logs` la tolera opcional. [V]

### 1.2 Dispatcher ASGI

`glitchtip/asgi.py:31` envuelve la app Django en `IngestDispatcher` (`glitchtip/ingest_asgi.py`).

```python
# glitchtip/ingest_asgi.py:11-17
_INGEST_PATH_RE = re.compile(
    r"^/(?:"
    r"api/\d+/(?:envelope|store|minidump|security)/"
    r"|v1/(?:logs|traces|metrics)/?$"
    r")"
)
```

Si la ruta casa, la petición va a un `ASGIHandler` con solo tres middlewares (`ingest_asgi.py:59-66`): `django_async_backend.middleware.close_async_connections`, `SecurityMiddleware`, `CorsMiddleware`. Se saltan sesión, CSRF, auth, locale, CSP, WhiteNoise, CommonMiddleware. [V]

Con `GLITCHTIP_RUST_INGEST=true`, `RustEnvelopeHandler.match` (`glitchtip/rust_ingest.py:254-267`) toma solo `POST` a `^/api/(\d+)/envelope/$` con id ≤ `2^63-1`. Lo demás (GET, OPTIONS, ids fuera de rango) cae al handler Django. [V]

Orden de capas en `asgi.py`: `IngestDispatcher` → (opcional) worker embebido vtasks → (opcional) MCP → `wrap_asgi_with_proxy_headers` de granian con `TRUSTED_PROXIES` (por defecto `"*"`, `asgi.py:316`) → `PeriodicMemoryTrim`. [V]

---

## 2. Autenticación, errores, CORS, tamaños y compresión

### 2.1 Extracción de la clave

`apps/event_ingest/authentication.py:56-81` `auth_from_request`, en este orden:

1. Query string: la primera clave que sea `sentry_key` o `glitchtip_key`.
2. `Authorization: Bearer <key>` (comparación sin mayúsculas de los 7 primeros caracteres; pensado para OTLP).
3. `X-Sentry-Auth`, y si no existe, `Authorization` en formato Sentry. Se parsea con `sentry/utils/auth.py:5-11`:

```python
def parse_auth_header(header):
    ...
    try:
        return dict(map(_make_key_value, header.split(" ", 1)[1].split(",")))
    except Exception:
        return {}
```

   Se toma `sentry_key` y si falta `glitchtip_key`. `sentry_secret`, `sentry_version` y `sentry_client` se ignoran.
4. Nada de lo anterior → `AuthenticationError("Unable to find authentication information")`.

La clave se convierte con `UUID(...)` de Python (`authentication.py:155-163`), que acepta 32 hex con o sin guiones, con llaves o con `urn:uuid:`. [V]

**DSN dentro de la cabecera del envelope:** la vista Python de 6.2.6 **no** lo usa para autenticar. `sentry_key_from_envelope_body` existe (`rust_envelope.py:96`) pero nadie la llama. El brazo Rust sí: si no hay credencial en query ni cabeceras, difiere la autenticación y saca la clave del campo `dsn` (`.referencia/glitchtip-rust-0.9.0/src/ingest.rs:729-760`, `:878-895`; `crates/gt-ingest/src/auth.rs` `dsn_public_key`). Es la única divergencia documentada entre brazos (`apps/event_ingest/tests/test_ingest_parity.py:18-22`, golden `header_dsn_only`). [V][T]

### 2.2 Validación del proyecto

`get_project` (`authentication.py:141-241`):

```
project_id = resolver_match.captured_kwargs["project_id"]
si int(project_id) > 2^63-1           -> ValidationError "Invalid project ID"
sentry_key = UUID(clave)               -> si falla: ValidationError "dsn key badly formed hexadecimal UUID string"
block_key     = "event_block" + str(project_id)
dsn_block_key = block_key + ":" + str(sentry_key)      # UUID con guiones
cached = cache.get_many([block_key, dsn_block_key])    # un MGET
si cached[block_key] empieza por "t" y deserializa a (org%, proj%):
    si no acepta(org%) o no acepta(proj%) -> ThrottleException(retry_after(max))
si cached[dsn_block_key] == "v"        -> AuthenticationError("Invalid DSN")
row = SELECT * FROM get_project_auth_info(project_id, sentry_key)   # réplica read_only si existe, con fallback
si no hay fila: cache.set(dsn_block_key, "v", 30); AuthenticationError("Invalid DSN")
```

La función SQL (`apps/projects/migrations/sql/get_project_auth_info_0023.sql`) hace `projects_project JOIN projects_projectkey JOIN organizations_ext_organization` filtrando por `project.id` y `projectkey.public_key`. Devuelve 9 columnas: id, `scrub_ip_addresses`, `event_throttle_rate`, `organization_id`, `is_accepting_events`, `event_throttle_rate` de la org, `scrub_ip_addresses` de la org, `first_event`, `scrub_config`. [V]

**No comprueba** `ProjectKey.is_active`, `Project.is_deleted`, ni `rate_limit_count/rate_limit_window` (esos campos existen en `apps/projects/models.py:143-147` pero la ingesta no los lee). La ruta OTLP sí filtra `is_active=True` (`authentication.py:288-290`). [V]

### 2.3 Respuestas de error exactas

**Envelope y minidump** (vistas Django, `views.py:87-100`, `:400-412`). Cuerpos confirmados por `apps/event_ingest/tests/parity_fixtures/goldens.json`:

| Situación | Status | Content-Type | Cuerpo |
|---|---|---|---|
| Método distinto de POST | 405 | application/json | `{"detail": "Method not allowed"}` |
| Sin credencial | 403 | application/json | `{"detail": "Denied"}` |
| Clave desconocida para ese proyecto (o bloqueo `v` en caché) | 403 | application/json | `{"detail": "Denied"}` |
| Clave que no es UUID | 403 | application/json | `{"detail": "Invalid DSN"}` |
| Throttle | 429 | text/html; charset=utf-8 | `Too Many Requests` + `Retry-After: <segundos>` |
| Cuerpo crudo > `DATA_UPLOAD_MAX_MEMORY_SIZE` | 413 | text/html | `Request body exceeded settings.DATA_UPLOAD_MAX_MEMORY_SIZE.` |
| Descomprimido > tope | 413 | text/html | `decompressed envelope exceeded the configured size limit` |
| Cuerpo vacío, basura, cabecera no JSON, stream comprimido roto, >1000 items, `length` inválido | 400 | application/json | `{"detail": "Invalid envelope header"}` |
| Minidump: falta el fichero | 400 | application/json | `{"detail": "Missing upload_file_minidump"}` |
| Minidump: sin magia `MDMP` | 400 | application/json | `{"detail": "Invalid minidump file"}` |
| Minidump: fallo al parsear | 400 | application/json | `{"detail": "Failed to parse minidump"}` |
| Minidump: cuerpo comprimido inválido | 400 | application/json | `{"detail": "Invalid compressed body"}` |
| Éxito envelope | 200 | application/json | `{"id": "<hex32>"}` si la cabecera trae `event_id`; si no, `{}` |
| Éxito minidump | 200 | application/json | `{"id": "<hex32>"}` (siempre) |

Nótese la rareza: `Invalid DSN` es el texto de la excepción para clave desconocida, pero la vista la traduce a `Denied`; y la clave mal formada, que lanza `ValidationError`, se traduce a `Invalid DSN`. El brazo Rust conserva esa rareza a propósito (`crates/gt-ingest/src/auth.rs:7-11`). Los JSON llevan el espaciado de `json.dumps` de Python (`": "` y `", "`), y Rust lo replica byte a byte (`crates/gt-ingest/src/respond.rs`). [V][T]

`MAINTENANCE_EVENT_FREEZE=true`: `event_auth` lanza `HttpError(503, "Events are not currently being accepted due to maintenance.")` (`authentication.py:354-357`). En `store`/`security` ninja lo convierte en 503 JSON [T: `test_store_api.py:43-45`]. En la vista envelope Python no hay `except HttpError`, así que probablemente acaba en 500 [I]. En el brazo Rust es 503 con `{"detail": "Events are not currently being accepted due to maintenance."}` (`rust_ingest.py:314-321`) [V].

**Store y security** (router ninja con `auth=event_auth`):

| Situación | Status | Cuerpo |
|---|---|---|
| Sin credencial / clave desconocida | 401 [T: `test_store_api.py:61-65`] | `{"detail": "<mensaje>"}` [I: manejador por defecto de ninja 1.6.2] |
| Clave no UUID / project id fuera de rango | 422 [T: `test_store_api.py:55-59`] | `{"detail": [{"message": "..."}]}` [I] |
| Throttle | 429 | `{"message": "Please retry later"}` + `Retry-After` (`glitchtip/api/api.py:102-115`) [V] |
| `event_id` duplicado (solo store) | 422 | `{"detail": [{"message": "Duplicate event id"}]}` (`api.py:64-65`) |
| Cuerpo > límite Django | 413 text/plain | `str(exc)` (`glitchtip/api/api.py:118-120`) |
| Descomprimido > tope | 413 | `{"detail": "Request body too large"}` (`glitchtip/api/parsers.py:26`) |
| Compresión inválida | 400 | `{"detail": "Invalid compressed request body"}` (`parsers.py:28`) |
| Payload no válido | 422 | errores pydantic de ninja [I] |
| Éxito store | 200 | `{"event_id": "<hex32>", "task_id": null}` (`api.py:30-32`, `:87`) |
| Éxito security | 201 | cuerpo vacío (`api.py:120`) |

**OTLP `/v1/logs`** (`otlp_views.py:52-108`): 405 `Method not allowed`; 404 `{"detail": "Logs are not enabled"}` si `GLITCHTIP_ENABLE_LOGS=false`; 401 `{"detail": "Invalid DSN"}` para cualquier fallo de auth; 429 texto + `Retry-After`; 400 `{"detail": "Malformed OTLP logs payload"}`; éxito 200 con `{}` (JSON) o cuerpo vacío `application/x-protobuf`. [V]

### 2.4 CORS

`django-cors-headers` 4.9.0 en el handler de ingesta. `CORS_ORIGIN_ALLOW_ALL=True` por defecto (`settings.py:747`), `CORS_ORIGIN_WHITELIST` vacío, `CORS_ALLOW_HEADERS = default_headers + ["x-sentry-auth", "baggage", "sentry-trace"]` (`settings.py:749-753`). [V]

- Con cabecera `Origin` → `Access-Control-Allow-Origin: *` en todas las respuestas, incluidas las 4xx [T: golden `simple_event`].
- Sin `Origin` → no se añade nada.
- Con lista blanca → eco del origen + `Vary: Origin` (`respond.rs` `apply_cors`).
- El preflight `OPTIONS` lo responde `CorsMiddleware` antes de llegar a la vista [I: comportamiento estándar de la librería]. En el brazo Rust, `OPTIONS` no casa y cae a Django.

### 2.5 Tamaños

| Límite | Valor por defecto | Dónde |
|---|---|---|
| Cuerpo crudo (comprimido) | `max(15 MiB, MAX_UNZIPPED + 1 MiB)` | `settings.py:175-178` `DATA_UPLOAD_MAX_MEMORY_SIZE` |
| Cuerpo descomprimido | 5 MiB | `settings.py:130-133` `GLITCHTIP_MAX_UNZIPPED_PAYLOAD_SIZE` |
| Línea de cabecera (envelope o item) | 1 MiB (`1 << 20`) | `crates/gt-envelope/src/lib.rs` `MAX_HEADER_LINE` |
| Items por envelope | 1000 | `gt-envelope` `DEFAULT_MAX_ITEMS` |
| Variable de frame (`vars`) | 16 KiB por valor; si excede → `"[Truncated: N bytes]"` | `apps/shared/schema/exception.py:10-27` |
| `logentry.formatted` | 8192 caracteres (trunca) | `schema.py:98` |
| Spans por transacción | 1000 | `process_event.py:85` |
| Chunk de subida de artefactos | 32 MiB descomprimido | `apps/files/api.py:26` |
| Zip de artifact bundle expandido | 512 MiB y 10 000 entradas | `settings.py:153-157` |

El tope descomprimido se aplica **durante** la lectura del stream (`LimitReader`), no después. Para zstd además se limita `window_log_max` al tamaño del tope. [V]

### 2.6 Compresión

`rust_envelope.py:59`: `_DECODABLE = {"gzip", "deflate", "br", "zstd"}`. `Content-Encoding` se pasa a minúsculas; cualquier otro valor (ausente, `identity`, desconocido) significa **no descomprimir** y pasar el cuerpo tal cual. [V]

- `deflate`: se olfatean los dos primeros bytes; si parecen cabecera zlib (`(b0 & 0x0f) == 8` y `(b0<<8|b1) % 31 == 0`) se usa zlib, si no DEFLATE crudo. [V]
- No se detecta gzip por magia: sin `Content-Encoding`, un cuerpo gzip se trata como texto y da 400. [V]
- Se aplica en envelope, store, security (parser ninja, `glitchtip/api/parsers.py:13-29`), minidump (`views.py:420-431`) y OTLP.

### 2.7 Content-Type

- Envelope: no se mira. Vale cualquiera o ninguno [T: `test_envelope_api.py:90`, `:200`].
- Store / security: ninja parsea el cuerpo como JSON con orjson sin mirar `Content-Type` [I]. `application/csp-report` funciona por eso.
- Minidump: `multipart/form-data` con campo de fichero `upload_file_minidump` y campo opcional `sentry` (JSON con `release`, `environment`, `tags`).
- OTLP: si `"json"` aparece en el content-type → JSON; si no → protobuf (`otlp.py:138-144`).

---

## 3. Envelope

### 3.1 Framing (Rust, usado por los dos brazos)

`crates/gt-envelope/src/lib.rs`, `EnvelopeReader`:

```
cabecera = leer_linea(tope 1 MiB)
    0 bytes                 -> Malformed("empty request body")      -> 400
    sin '\n' en 1 MiB       -> Malformed("header line exceeds cap") -> 400
    no es JSON              -> Malformed("invalid envelope header") -> 400
    se extraen dsn y event_id (solo si son string no vacía)
bucle items:
    linea = leer_linea(tope 1 MiB)
        EOF limpio                 -> fin
        demasiado larga / no JSON  -> fin (se conservan los items anteriores)
    length = header["length"]
        ausente                    -> payload = hasta el siguiente '\n'
        entero JSON no negativo    -> payload = exactamente n bytes
                                      si llegan menos -> fin (item descartado)
                                      después se consume UN '\n' si lo hay
        cualquier otra cosa        -> Malformed("invalid item length") -> 400
    emitir (type, cabecera cruda, payload crudo)
```

Detalles: `13.0`, `"13"`, `-5` y `null` como `length` son 400. Nunca se reserva memoria por el `length` declarado. Un stream comprimido truncado es `Truncated` → 400. [V]

### 3.2 Cabecera del envelope (vista Python)

`EnvelopeHeaderSchema` (`schema.py:456-471`): `event_id: UUID | None` (cadena vacía → `None`), `dsn: str | None` (ignorado), `sdk: ClientSDKInfo | None`, `sent_at` (parseado y nunca usado). Si falla → 400 `Invalid envelope header` (`views.py:130-139`).

Dos rarezas:
- Un `sdk` de cabecera sin `name` o sin `version` hace fallar la validación → 400 (ambos campos son obligatorios aunque admiten `null`, `schema.py:212-216`). [V]
- Una cabecera JSON que **no** es objeto (`[{}]`, `5`) se acepta: el `Schema` de ninja valida por atributos y trata los campos como ausentes [T: `test_authentication.py:35-39` envía `[{}]` y recibe 200]. El brazo Rust la rechaza con 400 (`pipeline.rs` `validate_envelope_header`). [V]

### 3.3 Tipos de item

`schema.py:474-491`:

```python
SupportedItemType = Literal["transaction", "event", "user_report", "feedback", "log", "otel_log"]
IgnoredItemType = Literal["session", "sessions", "client_report", "attachment", "check_in",
    "profile", "replay_recording", "replay_event", "replay_video", "span",
    "profile_chunk", "trace_metric"]
```

| Tipo | Qué se hace (6.2.6) |
|---|---|
| `event` | Valida con `WebIngestIssueEvent`. Tipo = ERROR si hay `exception`, si no DEFAULT. Inyecta IP. `event_id` = el del item, si no el de la cabecera, si no `uuid4()`. Scrub. Dedup. Encola `ingest_event`. (`views.py:215-249`) |
| `transaction` | Valida con `TransactionEventSchema` (exige `contexts`, `start_timestamp`, `timestamp`, `transaction`). Rechaza si `start_timestamp` es anterior a la retención (90 días) o más de 1 h en el futuro. Scrub. Dedup. Encola `ingest_transaction`. (`views.py:251-266`) |
| `user_report` | `{event_id, name, email, comments}`; `name[:128]`, `email[:254]`. Encola `ingest_user_report`. Sin dedup. |
| `feedback` | Lee `contexts.feedback.{message, name, contact_email, associated_event_id}` y lo convierte al mismo mensaje que `user_report`. |
| `log` | `{"items": [...]}`; si `GLITCHTIP_ENABLE_LOGS=false` se ignora en silencio. Encola `apps.logs.tasks.ingest_logs`. |
| `otel_log` | Un registro OTel por item, convertido con `otel_log_to_log_item`. |
| `attachment` con `attachment_type == "event.minidump"` y magia `MDMP` | Se guarda; si al final no se procesó ningún `event` ni `transaction`, se convierte en evento (`views.py:337-376`). |
| Resto de `attachment`, `session(s)`, `client_report`, `check_in`, `profile`, `profile_chunk`, `replay_*`, `span`, `trace_metric` | Se descartan en silencio. No se guarda nada. |
| Cualquier otro (`statsd`, `metric_buckets`, `nel`, `raw_security`, `unreal_report`, `form_data`, …) | `literal_error` en `type` → se reporta al Sentry del operador con fingerprint `["envelope-unsupported-item-type", <tipo>]` y **`break`**: no se procesa ningún item posterior. La respuesta sigue siendo 200. (`views.py:172-201`) |

Errores por item:
- Cabecera de item no JSON → `break` silencioso (`views.py:161-164`).
- Cabecera JSON pero inválida por otro motivo → captura + `break` (`views.py:204-210`).
- Payload inválido de un tipo soportado → warning + `continue` con el siguiente item (`views.py:314-324`).
- Cualquier otra excepción (por ejemplo al encolar) → error + `continue` (`views.py:325-335`).

El cliente nunca recibe un error por el contenido de un item: siempre 200.

### 3.4 Respuesta

`views.py:381-383`: `{"id": "<event_id de la CABECERA en hex sin guiones>"}` o `{}`. No se devuelve el id del item ni uno generado. [V]

### 3.5 Deduplicación por event_id

```python
# views.py:245-248
if await cache.aadd("uuid" + item.event_id.hex, True):
    await ingest_event.aenqueue(serialize_for_vtasks(asdict(interchange_event)))
```

- Clave `"uuid" + hex32`, `SET NX` con el TTL por defecto de la caché de Django: 300 s (`crates/gt-ingest/src/pipeline.rs` `DEDUPE_TTL = 300`).
- La clave es **global**, no por proyecto: el mismo `event_id` enviado a dos proyectos en 5 minutos se descarta en el segundo. [V]
- Eventos y transacciones comparten espacio de claves. [V]
- Pasados los 5 minutos no hay ninguna protección: la PK de `IssueEvent` es `(id UUIDv7 del servidor, organization_id)` y `event_id` es una columna normal con índice parcial, no única (`apps/issue_events/models.py:365-377`, `:414-418`). Un duplicado tardío crea otra fila y vuelve a contar. [V]
- Envelope: el duplicado se descarta en silencio con 200. Store: 422. Security: no deduplica.

### 3.6 Brazo Rust (resumen de diferencias con la vista Python)

`crates/gt-ingest/src/{pipeline,items,auth}.rs` v0.9.0:

- El payload del evento viaja **crudo** (solo scrub, `event_id`, `type`, `user.ip_address`); la normalización pydantic se hace una sola vez, en el worker. En Python se valida dos veces (web y worker).
- Tipo ERROR si `exception` es lista no vacía u objeto con `values` no vacío (`items.rs` `handle_event`).
- Los encolados se agrupan y se vuelcan con un `LPUSH` cada 256 KiB (`FLUSH_CAP`).
- Minidump → devuelve `fallback` y el cuerpo se reproduce por la vista Python (`rust_ingest.py:363-376`).
- Throttle duro se cachea como `"t:100:100"` (rechaza desde caché, `Retry-After: 797`); Python cachea `"t"`, que se lee como 0 % y no rechaza desde caché.
- Hay un memo en proceso delante de la caché de bloqueo.
- `Uuid::parse_str` es más estricto que `UUID()` de Python para la clave.

---

## 4. Throttling

No hay límite por ventana ni cuotas por clave. Hay un **porcentaje de descarte** por organización y por proyecto.

### 4.1 Datos

- `Project.event_throttle_rate` (0–100, `apps/projects/models.py:45-49`).
- `Organization.event_throttle_rate` y `Organization.is_accepting_events`.

### 4.2 Lógica (6.2.6, `authentication.py:111-120`, `:170-240`)

```python
def is_accepting_events(rate):  return True if rate == 0 else random.randint(0, 100) > rate
def calculate_retry_after(t):   return math.ceil(0.02 * t ** 2.3)     # 10 -> 4, 50 -> 162, 100 -> 797
```

```
1. Caché: si existe "event_block<pid>" = "t:<org>:<proj>" -> tirar dados con ambos porcentajes;
   si alguno rechaza -> 429, Retry-After = retry_after(max(org, proj)).
2. Fila de BD.
3. Si la org no acepta eventos, o org == 100, o proj == 100:
       cache.set("event_block<pid>", "t", 30 s);  429 con Retry-After: 600.
4. Si org > 0 o proj > 0:
       cache.set("event_block<pid>", "t:<org>:<proj>", 30 s)
       tirar dados OTRA VEZ; si rechaza -> 429.
5. Si BILLING_ENABLED y random() < 1/5000 -> encolar check_organization_throttle(org_id).
```

Consecuencias verificables:
- `randint(0, 100)` tiene 101 valores: con tasa 50 se acepta 50/101.
- En 6.2.6 una petición con caché caliente se muestrea **dos veces** (pasos 1 y 4). Una tasa del 50 % descarta ~75 %. Corregido en 7.0 (CHANGELOG master línea 57).
- El valor `"t"` se deserializa como `(0, 0)` (`authentication.py:102-103`), así que el bloqueo duro nunca se sirve desde caché en la vista Python: cada petición paga la consulta. Corregido en 7.0 (línea 58).
- TTL de todas las entradas de bloqueo: `REJECTION_WAIT = 30` s.
- Bloqueo de DSN inválido: `"event_block<pid>:<uuid>" = "v"`, por (proyecto, clave), para que una clave mala no bloquee a las buenas [T: `test_authentication.py:52`].
- OTLP usa una sola clave `"event_blockotlp:<uuid>"`.

### 4.3 Cabeceras

Solo `Retry-After` en segundos. No hay `X-Sentry-Rate-Limits` ni categorías. Los SDK de Sentry aplican el `Retry-After` a todas las categorías. [V]

### 4.4 De dónde sale la tasa de la organización

`apps/organizations_ext/tasks.py:197-253`. Solo si `BILLING_ENABLED` (hay claves de Stripe). Cuenta eventos del ciclo y aplica una rampa (`:71-83`): uso > cuota → 10 %, > 1,5× → 50 %, > 2× → 100 %. Se recalcula por muestreo 1/5000 peticiones y con la tarea periódica `check_all_organizations_throttle` cada 4 h (`settings.py:1325-1328`). En una instalación propia sin Stripe la tasa de org solo cambia si alguien la edita a mano; la de proyecto se edita por API. [V]

### 4.5 Caché

`CACHES["default"]` = `django_vcache.backend.ValkeyCache` sobre el driver Rust (`settings.py:1052-1069`), o `DatabaseCache` en la tabla `django_cache` si `VALKEY_URL=""` (`:1085-1091`). Claves con el prefijo de Django (`make_key("")`, normalmente `":1:"`); valores codificados en msgpack por vcache (`rust_ingest.py:62`, `auth.rs` `msgpack::encode_str`). [V]

---

## 5. Pipeline de `process_event`

### 5.1 Mensaje a la cola

`apps/event_ingest/interfaces.py:14-25`:

```python
@dataclass(frozen=True)
class IngestTaskMessage:
    project_id: int
    organization_id: int
    received: datetime          # timezone.now() en la capa web
    payload: dict               # item.dict() | {"type": 0|1|2}, ya con scrub
    update_first_event: bool    # project.first_event is None en el momento de autenticar
    uuid: str | None = None     # UUIDv7 generado en la web
```

El campo `uuid` viaja pero **no se usa**: el id de `IssueEvent` se vuelve a generar en el worker con `UUID7Helper.from_datetime(received)` (`process_event.py:1091`). [V]

### 5.2 Lo que hace la capa web con un evento (Python)

1. `WebIngestIssueEvent.model_validate_json` (`schema.py:299-394`).
2. IP: `get_ip_address` (`api.py:39-51`) usa `ipware.get_client_ip(request)`. Solo se usa si es enrutable públicamente. Si el proyecto **o** la organización tienen `scrub_ip_addresses` (por defecto `True` en proyecto) se anonimiza con `anonymize_ip` (IPv4 → /24, IPv6 → /64). Si hay IP, **sobrescribe** `user.ip_address` aunque el SDK enviara otra (o `{{auto}}`); si no hay `user`, lo crea [T: `test_envelope_api.py:671-690`]. Si la IP no es pública, se deja lo que mandó el SDK.
   Cabeceras que mira ipware, en orden (portado en `crates/gt-ingest/src/ip.rs:19-28`): `X-Forwarded-For`, `Client-IP`, `X-Real-IP`, `X-Forwarded`, `X-Cluster-Client-IP`, `Forwarded-For`, `Forwarded`, `CF-Connecting-IP`, y al final `REMOTE_ADDR`. IP más a la izquierda; una entrada no parseable invalida la cabecera entera.
3. `scrubber.scrub_event(...)` (§5.9).
4. Dedup y encolado.

### 5.3 Normalizaciones del esquema `WebIngestIssueEvent`

- `event_id: UUID | None`; `timestamp`: datetime, número epoch o ausente (`default_factory=now`); si es inválido se anula, se registra en `errors` y se pone `now()` (`schema.py:303-305`, `:370-372`).
- `level: str | None = "error"`.
- `transaction` acepta el alias `culprit` (`AliasChoices`, `:309-311`).
- `tags`: lista de pares o dict → dict; valores no string se convierten con `str()`; claves `None` se eliminan (`:376-381`).
- `fingerprint`: lista; cada elemento no string se convierte con `str()`; se permiten `None` (`:319-328`).
- `exception` y `breadcrumbs`: una lista directa se envuelve en `{"values": [...]}`; lista vacía → `None` (`:383-394`).
- Excepciones sin `type` ni `value` se eliminan de `values` (`:282-296`).
- Campos envueltos en `report_error_on_fail` (`timestamp`, `exception`, `threads`, `breadcrumbs`, `sdk`, `request`, `contexts`, `user`, `debug_meta`): si fallan no tumban el evento; se ponen a `None` y se añade `{type, name, value}` a `errors` (`apps/shared/schema/utils.py:19-47`, `schema.py:349-374`).
- `request.headers`: `{"K": ["v"]}` (PHP) → `{"K": "v"}`; todo a lista `[[k, v], ...]` ordenada por `(k, v)`. `request.query_string`: cadena → `parse_qs` → lista de pares (`:243-279`).
- Frames: si no hay `abs_path` se copia `filename`; si `filename` es URL (`file:`, `http:`, `https:`, `applewebdata:`) se sustituye por su path; líneas `null` de `pre/post_context` → `""` (`apps/shared/schema/exception.py:111-124`).
- `EventMessage`: si falta `formatted` y hay `message` + `params`, interpola con `%` (lista; los parámetros que son dígitos se convierten a `int`) o `.format(**params)` (dict) (`schema.py:102-120`).
- Contexts: a cada contexto conocido (`device`, `os`, `runtime`, `app`, `browser`, `gpu`, `state`, `culture`, `cloud_resource`, `trace`, `replay`, `response`) sin `type` se le pone `type = clave` (`apps/shared/schema/contexts.py:273-285`).
- `debug_meta.images`: unión discriminada `sourcemap` (`code_file`, `debug_id`), `jvm` (`debug_id`), nativos `macho|elf|pe|pe_dotnet|wasm`; el resto es `OtherDebugImage`.
- Todo el esquema usa `coerce_numbers_to_str=True` (`apps/shared/schema/base.py`).

### 5.4 Tarea y lote

`apps/event_ingest/tasks.py:45-52`: `@task(queue_name="ingest") async def ingest_event(tasks: list)`. vtasks entrega una **lista** de tareas; cada mensaje se valida por separado con `IssueTaskMessage` y los inválidos se descartan sin tumbar el lote (`_validate_batch`, `:24-42`). Usa la réplica `read_only` para lecturas si está configurada.

### 5.5 Pseudocódigo de `process_issue_events` (`process_event.py:747-1253`)

```
entrada: messages (≤ 25)

1. UPDATE projects_project SET first_event = now()
       WHERE id = ANY(proyectos con update_first_event) AND first_event IS NULL

2. release_set     = {(payload.release, project_id, org_id)}
   environment_set = {(payload.environment[:255], project_id, org_id)}
   Una consulta con JOINs trae lo que ya existe + has_difs por proyecto (:119-142).
   Lo que falta se crea:
       INSERT releases_release (version, organization_id, created, data, commit_count, deploy_count)
            VALUES (..., NOW(), '{}', 0, 0) ON CONFLICT (organization_id, version) DO NOTHING
       INSERT releases_release_projects (release_id, project_id) ON CONFLICT DO NOTHING
       INSERT environments_environment (name, organization_id, created) ON CONFLICT (organization_id, name) DO NOTHING
       INSERT environments_environmentproject (project_id, environment_id, is_hidden, created)
            VALUES (..., false, NOW()) ON CONFLICT DO NOTHING

3. DebugSymbolBundle candidatos (una consulta para todo el lote, :817-831):
       org IN orgs del lote AND (
           (release.version IN versiones AND release.projects IN proyectos AND file.name IN basenames de frames)
           OR debug_id IN debug_ids de imágenes sourcemap )
   UPDATE last_used = now() para los que llevan más de 1 día sin usarse.

4. Por cada evento:
   a. hydrate_stacktrace: una excepción sin stacktrace toma el del hilo con id == exception.thread_id,
      o el hilo current (:561-591).
   b. generate_contexts: si request.headers trae "User-Agent" (nombre exacto), se parsea con
      user_agents y se añaden browser {name, version}, os {name, version}, device {family, model, brand}
      SOLO si esa clave no existe ya (:314-354).
   c. generate_tags (:357-387), en este orden (los últimos pisan):
        tags del evento
        browser.name, browser = "<name> <version>"
        os.name
        device = device.model
        user.id, user.email, user.username
        environment, release, server_name
      Se eliminan los valores vacíos o None.
   d. release_id = el de (tags.release, project_id).
   e. Simbolización:
        platform in ("javascript", "node") -> JavascriptEventProcessor.transform()   (§8.3)
        si no, ERROR con exception y el proyecto tiene DIFs -> event_difs_resolve_stacktrace()  (§8.5)
   f. event_data = model_dump(mode="json", exclude_none, exclude_defaults) SOLO de:
        platform, modules, sdk, request, environment, extra, user, exception, threads, breadcrumbs, errors
   g. título / culprit / metadata / hash                                         (§6)
   h. event_data["metadata"] = metadata (si no está vacío)
      event_data["logentry"] = logentry, o {"formatted": message} si message es str
      event_data["message"]  = message (o su .formatted); si no hay message y el título se truncó,
                               el título completo
      event_data["contexts"] = contexts (con los generados)
      event_data["csp"]      = csp (solo CSP, claves en snake_case)
   i. level = LogLevel.from_string(event.level)   # None si la etiqueta no existe

5. hash_dict = buscar (project_id, hash) en issue_events_issuehash                 (§6.5)

6. Por cada evento, en orden:
      si el hash existe -> issue_id; comprobar regresión                           (§6.7)
      si no             -> _create_issue_and_hash()                                (§6.6)
      contadores en memoria: por (hora de received, proyecto) y por (hora, issue)
      construir IssueEvent(id = UUIDv7(received), event_id, issue_id, organization_id, type,
                           level o ERROR, timestamp, title, transaction = culprit,
                           data, hashes = [hash], tags, release_id)

7. update_issues()               -> IssueIndex                                     (§7.1)
8. SADD "alert_issue_ids" <issue_ids>; EXPIRE 3600 (script Lua, solo con Valkey)
9. Reaperturas                                                                     (§6.7)
10. COPY issue_events_issueevent; si hay violación de unicidad -> INSERT ... ON CONFLICT DO NOTHING
11. update_tags()                -> TagKey, TagValue, IssueTag                     (§7.2)
12. update_statistics()          -> projects_issueeventprojecthourlystatistic
13. update_org_statistics()      -> issue_events_issueaggregate
```

No hay una transacción que envuelva el lote: cada sentencia va en autocommit, salvo la creación de issue (§6.6). Si un paso falla a mitad, lo anterior queda escrito. [V]

### 5.6 Niveles

`apps/issue_events/constants.py`: `LogLevel` = 0 `"sample"`, 1 `debug`, 2 `info`, 3 `warning`, 4 `error`, 5 `fatal`. `from_string` compara con la etiqueta exacta (`glitchtip/model_utils.py:6-11`). `"critical"`, `"log"`, `"WARNING"` o cualquier otra cosa → `None` → el evento se guarda como ERROR. El nivel del **issue** se fija al crearlo y no se actualiza con eventos posteriores (`process_event.py:721`; `update_issues` no toca `level`). [V]

### 5.7 Qué columnas y qué JSON

`IssueEvent` (`apps/issue_events/models.py:344-420`): `id` UUIDv7, `event_id`, `timestamp` (del cliente), `issue_id`, `organization_id`, `release_id`, `type`, `level`, `title` varchar(255), `transaction` varchar(200), `data` jsonb, `tags` jsonb, `hashes` text[]. `received` no es columna: se deriva del UUIDv7.

**No se guardan** en `data`: `fingerprint`, `server_name` (solo como tag), `dist`, `logger`, `debug_meta`, `template`, `release` (solo FK y tag), `level`, `timestamp`. [V]

### 5.8 Limpieza y truncados

- `remove_bad_chars` quita `\u0000` de claves y valores, recursivo (`utils.py:67-89`), en título, metadata, culprit, data y tags.
- Título: 100 caracteres (99 + `…`) vía `truncatechars` (`sentry/utils/strings.py:4-6`).
- Culprit: 200 (`MAX_CULPRIT_LENGTH`, `sentry/constants.py:68`).
- `metadata.value`: 1024; `metadata.type`: 128 (`sentry/eventtypes/error.py:41-46`).
- Tags en las tablas de agregados: clave y valor a 255 (`MAX_TAG_LENGTH`), aplicado en `update_tags` (`process_event.py:1459-1465`). El JSON `IssueEvent.tags` se construye antes y conserva el valor sin truncar.
- `environment`: 255.
- El título CSP y el culprit CSP no pasan por `truncatechars` (`:958-961`). [V]

### 5.9 PII scrubbing en servidor (`apps/event_ingest/pii_scrubber.py`)

Desactivado por defecto. Configuración por proyecto en `Project.scrub_config` (JSON); si es nulo, `GLITCHTIP_PII_SCRUB_DEFAULT` (`settings.py:287`, por defecto `{}`).

`ScrubConfig` (`:189-214`): `enabled=False`, `scrub_defaults=True`, `sensitive_keys=()`, `safe_keys=()`, `aggressive_key_match=False`, `scrub_credit_cards=True`, `scrub_private_keys=True`, `scrub_emails=False`, `placeholder="[Filtered]"`.

- Secciones recorridas (`EVENT_SECTIONS`, `:127-140`): `request, extra, user, contexts, breadcrumbs, exception, threads, tags, logentry, message, csp, spans`. Profundidad máxima 48.
- Por clave, sensible a tokens: la clave se parte por `-_.` espacio y límites camelCase. Tokens sensibles (`:69-90`): `password, passwd, passphrase, pwd, pin, secret, auth, bearer, credentials, token, session, cookie, csrf, xsrf, ssn, cvv, cvc`. Claves completas normalizadas (`:97-116`): `apikey, xapikey, authorization, csrftoken, xcsrftoken, sessionid, setcookie, connectsid, aiohttpsession, mysqlpwd, xforwardedfor, privatekey, creditcard, cardnumber, socialsecurity`. `safe_keys` gana siempre.
- Por valor: bloques PEM `-----BEGIN ... PRIVATE KEY-----`; secuencias de 13–19 dígitos con espacios o guiones que pasen Luhn; correos (opcional).
- Listas de pares `[[k, v], ...]` (cabeceras, query): se redacta `v` si `k` es sensible (`:368-390`).
- Los logs se recorren enteros (`scrub_log`).
- Se aplica **antes** de encolar, así que el dato redactado nunca llega a Valkey ni a Postgres.

El brazo Rust tiene un port (`crates/gt-ingest/src/scrub.rs`).

### 5.10 Transacciones (`process_event.py:1601-1807`)

Clave de grupo `(project_id, transaction[:1024], contexts.trace.op, request.method)`. Upsert en `performance_transactiongroup`; actualización de `count`, `error_count`, `avg_duration`, `duration_histogram` (suma elemento a elemento), `last_seen`; después p50/p95 recalculados del histograma. Los spans (máx. 1000) van a `performance_spanstaging` solo si DuckDB está habilitado. Contador horario en `projects_transactioneventprojecthourlystatistic` por hora de `received`. **No se guarda la transacción individual.** [V]

### 5.11 CSP

`SecuritySchema` (`schema.py:561-578`) exige `csp-report` con `blocked-uri`, `disposition` (`enforce`|`report`), `document-uri`, `effective-directive`, `original-policy` y `status-code` (presentes, pueden ser null); `script-sample` opcional. Si falta alguno → 422. [V]

---

## 6. Agrupación

### 6.1 El algoritmo completo

`apps/event_ingest/utils.py:12-31`:

```python
def default_hash_input(title: str, culprit: str, type: "IssueEventType") -> str:
    return title + culprit + str(type)

def generate_hash(title, culprit, type, extra: list[str] | None = None) -> str:
    """Generate insecure hash used for grouping issues"""
    if extra:
        hash_input = "".join(
            [
                default_hash_input(title, culprit, type)
                if part == "{{ default }}"
                else (part or "")
                for part in extra
            ]
        )
    else:
        hash_input = default_hash_input(title, culprit, type)
    return hashlib.md5(hash_input.encode()).hexdigest()
```

Llamada: `issue_hash = generate_hash(title, culprit, event.type, event.fingerprint)` (`process_event.py:963`).

- `str(type)` es `"0"` (default), `"1"` (error) o `"2"` (csp) [I: `IntegerChoices.__str__` devuelve el valor].
- El MD5 en hex se guarda como `UUID` en `IssueHash.value`.
- **Ningún frame entra directamente en el hash.** El tipo y el valor de la excepción entran a través del título; un único frame entra a través del culprit. `context_line`, `lineno`, `colno` y `abs_path` no participan.

### 6.2 Título, metadata y culprit por tipo

`process_event.py:938-962`:

```python
if event.type in [IssueEventType.ERROR, IssueEventType.DEFAULT]:
    sentry_event = ErrorEvent()
    metadata = sentry_event.get_metadata(event.dict())
    if event.type == IssueEventType.ERROR and metadata:
        full_title = sentry_event.get_title(metadata)
    else:
        message = event.message if event.message else event.logentry
        full_title = transform_parameterized_message(message) if message else "<untitled>"
        culprit = ...                                   # se calcula y se pisa en la línea siguiente
    title = truncatechars(full_title)
    culprit = sentry_event.get_location(event.dict())
elif event.type == IssueEventType.CSP:
    humanized_directive = event.csp.effective_directive.replace("-src", "")
    uri = urlparse(event.csp.blocked_uri).netloc
    full_title = title = f"Blocked '{humanized_directive}' from '{uri}'"
    culprit = event.csp.effective_directive
```

**ERROR** (`sentry/eventtypes/error.py:27-78`):

```
exc = exception.values[-1]                       # la ÚLTIMA excepción
si no hay exc -> metadata = {}  -> se trata como DEFAULT para el título
metadata.value = truncar(exc.value o "", 1024)
si no exc.mechanism.synthetic:
    metadata.type = truncar(exc.type o "Error", 128)
frame de crash = get_crash_frame_from_event_data(...)   # ver abajo
si hay: metadata.filename = frame.filename o frame.abs_path
        metadata.function = nombre de función (recortado solo en plataformas nativas)

título:
    sin type (sintética)  -> metadata.function o "<unknown>"
    value vacío           -> type
    si no                 -> f"{type}: {truncar(primera línea de value, 100)}"
título final = truncar(título, 100)
```

Frame de crash (`sentry/stacktraces/processing.py:4-26`): frames de `exception.values[-1].stacktrace`; si no hay y existe exactamente un hilo, los de ese hilo. Se recorren **del último al primero**, saltando los que no tienen `function` o la tienen `<redacted>`/`<unknown>`. Devuelve el primero con `in_app` verdadero; si ninguno, el primero visitado (el más interno).

**DEFAULT**: título = mensaje interpolado completo (multilínea incluido), truncado a 100; sin mensaje → `"<untitled>"`. `metadata = {}`.

**Culprit, para ERROR y DEFAULT** (`error.py:71-78`): `transaction` del evento si existe; si no `generate_culprit(data)`; truncado a 200. `data.get("culprit")` nunca existe porque el esquema lo renombra a `transaction`.

`generate_culprit` (`sentry/culprit.py:15-74`):

```
si hay excepciones:
    si la última es sintética -> ""
    stacktraces = los de las excepciones que tienen frames
si no -> ninguno
culprit = del ÚLTIMO stacktrace:
    recorrer frames del último al primero:
        frame in_app -> c = frame_culprit(frame); si c no vacío -> devolver c
        si no, y aún no hay default -> default = frame_culprit(frame)
    devolver default
si no hay culprit y hay request -> request.url
truncar a 200

frame_culprit(frame):
    plataforma = frame.platform o event.platform
    objc / cocoa / native -> frame.function o "?"
    fileloc = frame.module o frame.filename;  si no hay -> ""
    javascript / node     -> f"{function o '?'}({fileloc})"
    resto                 -> f"{fileloc} in {function o '?'}"
```

**CSP**: título `Blocked '<directiva sin "-src">' from '<host de blocked-uri>'`; culprit = `effective_directive` [T: `test_security_api.py:34-41`].

### 6.3 Consecuencias prácticas

- Dos errores con el mismo `Type: mensaje` en la misma `transaction` son un issue, aunque los stacktraces difieran.
- El mismo error en dos endpoints (`transaction` distinta) son dos issues.
- Un mensaje con datos variables en sus primeros 100 caracteres crea un issue por variante.
- Un evento DEFAULT sin `transaction` usa `request.url` como culprit, así que la URL parte los issues.
- Desplegar un sourcemap cambia el culprit (función y módulo remapeados) y por tanto el hash: los issues se parten antes/después.
- La simbolización ocurre **antes** del cálculo, así que el hash se hace sobre frames ya remapeados.

### 6.4 `fingerprint` del cliente

- Lista vacía o ausente → hash por defecto.
- Las partes se concatenan **sin separador**: `["ab", "c"]` y `["a", "bc"]` colisionan.
- `None` cuenta como `""` [T: `test_process_issue_event.py:195-212`].
- Solo se sustituye el literal exacto `"{{ default }}"` con un espacio a cada lado. `"{{default}}"` se usa como texto literal. No existen `{{ transaction }}`, `{{ type }}`, `{{ function }}`, etc.
- Un evento con `["{{ default }}"]` da el mismo hash que uno sin fingerprint.
- No hay reglas de fingerprint ni de agrupación en servidor.

### 6.5 `IssueHash` y la búsqueda

`apps/issue_events/models.py:297-310`: `issue` FK, `project` FK, `value` UUID, único `(project, value)`. Un issue puede tener varios hashes (se acumulan al fusionar issues).

```sql
-- process_event.py:601-610
SELECT ih.project_id, ih.value, ih.issue_id,
       si.status AS issue__status,
       i.resolved_in_release_id AS issue__resolved_in_release_id
FROM unnest(%s::bigint[], %s::uuid[]) AS k(project_id, value)
JOIN issue_events_issuehash ih ON ih.project_id = k.project_id AND ih.value = k.value
JOIN issue_events_issue i ON i.id = ih.issue_id
JOIN issue_events_issueindex si ON si.issue_id = ih.issue_id
```

Primero en la réplica; los pares que falten se reintentan en el primario para no chocar por retraso de replicación (`:1017-1027`). El `JOIN` con `issueindex` implica que un issue sin fila índice se trata como "no encontrado" y se resuelve por la vía de conflicto.

### 6.6 Crear issue y carreras (`_create_issue_and_hash`, `process_event.py:626-744`)

```
-- fuera de la transacción, autocommit:
INSERT INTO projects_projectcounter (project_id, value) VALUES (%s, 1)
ON CONFLICT (project_id) DO UPDATE SET value = projects_projectcounter.value + 1
RETURNING value                                              -- short_id

BEGIN
  INSERT INTO issue_events_issue (project_id, type, title, metadata, first_seen, first_release_id,
                                  short_id, is_public, is_deleted, culprit)
       VALUES (..., false, false, NULL) RETURNING id
  INSERT INTO issue_events_issuehash (issue_id, project_id, value) VALUES (%s, %s, %s::uuid)
  INSERT INTO issue_events_issueindex (issue_id, organization_id, last_release_id, last_seen,
                                       count, status, level, fts_document)
       VALUES (%s, %s, %s, %s, 1, 0, <level o 4>, to_tsvector('english', %s))
COMMIT
-> (issue_id, created=True)

si IntegrityError (otro worker ganó (project_id, value)):
    ROLLBACK
    SELECT issue_id FROM issue_events_issuehash WHERE project_id = %s AND value = %s::uuid
    -> (issue_id, created=False)
```

- La resolución de la carrera es **optimista**: índice único + reintento por lectura. No hay locks, ni `SELECT FOR UPDATE`, ni advisory locks.
- El contador se consume aunque se pierda la carrera, así que `short_id` tiene huecos.
- `Issue.culprit` se inserta siempre `NULL`; el culprit vive en `IssueEvent.transaction`.
- Dentro del lote, `check_set_issue_id` (`:390-408`) asigna el issue recién creado a los demás eventos con el mismo `(project, hash)`.
- Todo corre en una sola llamada `sync_to_async` para que la transacción no cruce un `await`.
- `title`, `metadata`, `type`, `first_seen` y `first_release` son del **primer** evento y no cambian.

### 6.7 Regresión y `resolved_in_release` (`process_event.py:1053-1066`, `:1126-1164`)

```python
if hash_obj["issue__status"] == EventStatus.RESOLVED:
    resolved_in = hash_obj.get("issue__resolved_in_release_id")
    event_release = processing_event.release_id
    if resolved_in is None or (
        event_release is not None and resolved_in != event_release
    ):
        issues_to_reopen.append((hash_obj["issue_id"], processing_event.organization_id))
```

| Estado del issue | Evento | Resultado |
|---|---|---|
| RESOLVED sin release | cualquiera | Reabre |
| RESOLVED en release X | release X | Sigue resuelto |
| RESOLVED en release X | sin release | Sigue resuelto |
| RESOLVED en release X | release Y ≠ X | Reabre (sin comparar versiones: una Y más antigua también reabre) |
| IGNORED | cualquiera | No cambia |

Al reabrir:
```sql
UPDATE issue_events_issueindex si SET status = 0 FROM unnest(ids, orgs) v
 WHERE si.issue_id = v.issue_id AND si.organization_id = v.org_id;
UPDATE issue_events_issue SET resolved_in_release_id = NULL WHERE id = ANY(ids);
-- y se borran alerts_notification_issues + alerts_notification de esos issues
```
Borrar las notificaciones hace que las alertas puedan volver a dispararse. El evento se cuenta en cualquier caso. [T: `test_process_issue_event.py:187`, `:304-352`]

---

## 7. Agregados que se actualizan en la ingesta

### 7.1 `IssueIndex`: contador, `last_seen`, último release y búsqueda

`update_issues` (`process_event.py:231-311`) solo para eventos que **no** crearon el issue. Agrupa en memoria por issue (`added_count`, `last_seen` máximo, `last_release_id`, textos concatenados) y ejecuta una sola sentencia, ordenada por `issue_id`:

```sql
WITH v AS (
  SELECT * FROM unnest(%s::bigint[], %s::int[], %s::int[], %s::timestamptz[], %s::bigint[], %s::text[])
    AS t(id, org_id, added_count, last_seen, last_release_id, new_text)
), upd AS (
  UPDATE issue_events_issueindex t SET
    count = t.count + v.added_count,
    last_seen = GREATEST(t.last_seen, v.last_seen),
    last_release_id = COALESCE(v.last_release_id, t.last_release_id),
    fts_document = append_and_limit_tsvector(t.fts_document, v.new_text, 3800, 'english'::regconfig)
  FROM v WHERE t.issue_id = v.id AND t.organization_id = v.org_id
  RETURNING t.issue_id
)
INSERT INTO issue_events_issueindex (issue_id, organization_id, count, last_seen, last_release_id, fts_document)
SELECT v.id, v.org_id, v.added_count, v.last_seen, v.last_release_id, to_tsvector('english'::regconfig, v.new_text)
FROM v WHERE NOT EXISTS (SELECT 1 FROM upd WHERE upd.issue_id = v.id)
ON CONFLICT (issue_id, organization_id) DO NOTHING
```

La tabla `Issue` no se toca por evento. `IssueIndex` (`models.py:212-278`) está particionada por HASH de `organization_id`, PK `(issue_id, organization_id)`.

Texto de búsqueda (`get_search_vector`, `:151-228`): conjunto de {título[:250], culprit[:250], `scheme://host` + path[:250] de `request.url`, hasta 5 basenames de fichero (los 3 frames más internos de hasta 2 stacktraces, cada uno a 100 caracteres)}, ordenado, unido por espacios, cortado a 2048 en un espacio.

`append_and_limit_tsvector` (`apps/issue_events/migrations/sql/append_and_limit_tsvector.sql`): corta el texto nuevo a 250 000 caracteres; si el vector existente pesa más de 1 040 000 bytes lo devuelve sin tocar; concatena, hace `strip()` de posiciones y elimina los lexemas a partir del 3801 (`SEARCH_MAX_LEXEMES = 3800`, `settings.py:246`).

### 7.2 Tags (`update_tags`, `process_event.py:1457-1556`)

```sql
INSERT INTO issue_events_tagkey (key)     SELECT * FROM UNNEST(%s::varchar[]) ON CONFLICT DO NOTHING;
INSERT INTO issue_events_tagvalue (value) SELECT * FROM UNNEST(%s::varchar[]) ON CONFLICT DO NOTHING;
SELECT id, key   FROM issue_events_tagkey   WHERE key   = ANY(%s);
SELECT id, value FROM issue_events_tagvalue WHERE value = ANY(%s);
INSERT INTO issue_events_issuetag (date, issue_id, organization_id, tag_key_id, tag_value_id, count)
SELECT * FROM unnest(...)
ON CONFLICT (issue_id, organization_id, tag_key_id, tag_value_id, date)
DO UPDATE SET count = issue_events_issuetag.count + EXCLUDED.count;
```

`TagKey` y `TagValue` son diccionarios **globales** (sin organización ni proyecto), únicos por texto. `IssueTag.date` es el **día** de `received` (00:00:00). Filas ordenadas por la clave completa para reducir interbloqueos.

### 7.3 Estadísticas

- `projects_issueeventprojecthourlystatistic (date, project_id, organization_id, count)`: upsert sumando, `date` = hora de `received` (`:1256-1289`).
- `issue_events_issueaggregate (date, organization_id, issue_id, count)`: igual, por issue y hora (`:1292-1327`).
- `projects_transactioneventprojecthourlystatistic`: transacciones.

Las tres con `ON CONFLICT (<id>, organization_id, date) DO UPDATE SET count = tabla.count + EXCLUDED.count`. Se bucketiza por hora de **recepción**, no por el reloj del cliente.

### 7.4 `short_id` / `ProjectCounter`

`apps/projects/models.py:127-136`. Una fila por proyecto, incrementada con el upsert de §6.6. Único `(project, short_id)` en `Issue`. Se muestra como `SLUG_EN_MAYÚSCULAS-<base32>` con dígitos `0-9A-V` (`apps/issue_events/utils.py:10-47`, `models.py:201-209`).

### 7.5 Otros efectos

- `projects_project.first_event` (una vez).
- `sourcecode_debugsymbolbundle.last_used`.
- Conjunto Valkey `alert_issue_ids` (`apps/alerts/constants.py:4`), que `process_event_alerts` vacía cada 60 s con `SMEMBERS` + `DEL`.

---

## 8. Sourcemaps y simbolización

### 8.1 Subida (lo que usa `sentry-cli`)

| Paso | Ruta (bajo `/api/0/`) | Código |
|---|---|---|
| 1. Capacidades | `GET organizations/{org}/chunk-upload/` | `apps/files/api.py:108-127` |
| 2. Subir chunk | `POST organizations/{org}/chunk-upload/` | `apps/files/api.py:130-176` |
| 3a. Ensamblar bundle de release | `POST organizations/{org}/releases/{version}/assemble/` | `apps/releases/api.py:523-558` |
| 3b. Ensamblar artifact bundle (debug IDs) | `POST organizations/{org}/artifactbundle/assemble/` | `apps/sourcecode/api.py:66-96` |
| 3c. Ensamblar DIF | `POST projects/{org}/{project}/files/difs/assemble/` | `apps/difs/api.py:37-98` |
| ProGuard en zip | `POST projects/{org}/{project}/files/dsyms/` | `apps/difs/api.py:227-276` |
| Listar DIFs | `GET projects/{org}/{project}/files/dsyms/` | `apps/difs/api.py:202-224` |
| Reprocessing (vacío, para contentar a sentry-cli) | `POST projects/{org}/{project}/reprocessing/` | `apps/difs/api.py:101-115` |
| Listar / borrar ficheros de release | `GET|DELETE .../releases/{version}/files/[{id}/]` | `apps/releases/api.py:216-426` |

Casi todas aceptan la ruta con y sin barra final (`glitchtip/api/decorators.py` `optional_slash`). Autenticación por token de API con permisos `project:write | project:admin | project:releases`. **No existe** la subida clásica fichero a fichero `POST .../releases/{version}/files/`.

Respuesta de capacidades (`files/api.py:117-127`):
```json
{"url": "<GLITCHTIP_URL>/api/0/organizations/<org>/chunk-upload/", "chunkSize": 33554432,
 "chunksPerRequest": 1, "maxFileSize": 2147483648, "maxRequestSize": 33554432,
 "concurrency": 1, "hashAlgorithm": "sha1", "compression": ["gzip"],
 "accept": ["debug_files", "release_files", "pdbs", "sources", "artifact_bundles", "proguard"]}
```

Chunk: multipart con campo `file_gzip`; el nombre del fichero es el SHA-1 del contenido descomprimido. Se descomprime en streaming con tope de 32 MiB y se **verifica** el SHA-1 contra el nombre (`decompress_chunk`, `files/api.py:64-102`); si no coincide → 400 `Chunk checksum mismatch`. Se guarda como `FileBlob` con `get_or_create(checksum)`.

Ensamblado: cuerpo `{"checksum", "chunks": [...], "projects": [...], "version"?}`. Si faltan chunks → `{"state": "not_found", "missingChunks": [...]}`. Si están todos → encola `assemble_artifacts_task` y responde `{"state": "created", "missingChunks": []}` **siempre**, también en sondeos posteriores (no lee el estado). `sentry-cli --wait` no llega a ver `ok` ni `error`. Corregido en 7.0.1.

### 8.2 Almacenamiento

- `FileBlob` (`apps/files/models.py:24-74`): `blob` FileField en `uploads/file_blobs`, `size`, `checksum` SHA-1 **único global**. Deduplica entre organizaciones.
- `File` (`:77-159`): `name`, `type`, `headers` JSON, `blob` FK, `size`, `checksum`. Un `File` apunta a un solo blob; los ficheros multi-chunk se concatenan en un blob combinado.
- `DebugSymbolBundle` (`apps/sourcecode/models.py:39-74`): `organization`, `debug_id` UUID nulo, `release` nulo, `file` (el minificado), `sourcemap_file` nulo, `data` JSON, `last_used`. Únicos `(organization, debug_id)` y `(release, file)`; check `debug_id IS NOT NULL OR release IS NOT NULL`.
- `DebugInformationFile` (`apps/difs/models.py`): `project`, `name`, `file`, `data` JSON `{arch, debug_id, code_id, kind, features, symbol_type}`.

`assemble_artifacts` (`apps/files/assemble.py:91-350`):

```
1. Concatenar chunks en orden, verificar SHA-1 total -> File "release-artifacts.zip" (type "release.bundle").
2. safe_extract_zip a un directorio temporal (topes 512 MiB / 10 000 entradas).
3. Leer manifest.json. Exigir manifest.org == slug de la organización y manifest.release == version.
4. Si hay release: Release.get_or_create(organization, version).
5. Por cada entrada de manifest.files: File(name = basename de la url, type, headers) + putfile().
6. debug_id = headers["debug-id"] parseado a UUID canónico (inválido -> ausente).
7. Por cada File:
     sin debug_id y sin release -> descartado (no se podría resolver nunca)
     si type == "minified_source": sourcemap_file = primer File type "source_map" cuyo nombre sea
         headers["sourcemap"] / headers["Sourcemap"], o que comparta debug_id
     crear DebugSymbolBundle(organization, debug_id, release, file, sourcemap_file)
     por debug_id se conserva un solo bundle, prefiriendo el que tiene sourcemap_file
8. Bundles con sourcemap_file: bulk_create con upsert por (organization, debug_id)
   Bundles sin sourcemap_file: bulk_create ignore_conflicts
9. Borrar File huérfanos. Estado en caché 600 s (clave "assemble-status:<sha1>").
```

Nota: los ficheros `source_map` también generan su propio `DebugSymbolBundle` (con `file` = el mapa), salvo que compartan debug_id con el minificado.

### 8.3 Aplicación a frames JS (`apps/event_ingest/javascript_event_processor.py`)

Librería: `symbolic` 13.9.0 (PyPI, bindings cffi a los crates Rust de Sentry), `SourceMapCache.from_bytes(minificado, mapa)`. Necesita **los dos ficheros**: sin el minificado no hay remapeo.

```
solo si platform in ("javascript", "node"), hay excepciones con stacktrace y hay bundles

bundles del evento = los del lote de su organización con bundle.release_id == release_id del evento
                     (ojo: None == None también casa, así que un evento sin release ve todos los
                     bundles sin release cargados para el lote),
                     o con data["code_file"] puesto porque el debug_id coincide con una imagen
                     sourcemap de ESTE evento o de uno ANTERIOR del mismo lote (process_event.py:866-892)
debug_id_map = {basename(image.code_file): debug_id} para imágenes type == "sourcemap"

por cada excepción, por cada frame con lineno:
    minified = basename(frame.abs_path)
    bundle = primer bundle que cumpla:
        debug_id_map[minified] == bundle.debug_id
        o minified == bundle.file.name
        o minified == basename(bundle.data["code_file"])
    si no hay bundle o no tiene sourcemap_file -> saltar
    exigir abs_path, lineno y colno
    token = cache.lookup(frame.lineno, frame.colno - 1, 5)      # 5 líneas de contexto
    si hay token:
        guardar copia del stacktrace original (una vez por excepción)
        frame.lineno = token.line; frame.colno = token.col
        frame.function = token.function_name (si existe)
        frame.filename = token.src
        abs_path "webpack:" -> filename sin "webpack:///"; "~/..." o node_modules o no "./" => in_app False;
                               "./" => in_app True; module = generate_module(filename)
        abs_path con "/node_modules/" -> in_app False
        abs_path "app:" -> in_app True salvo node_modules
        si no hay module y abs_path empieza por http:, https:, webpack:, app: -> module = generate_module(abs_path)
        context_line, pre_context, post_context del token (sin '\n' final)
exception.raw_stacktrace = copia original (solo si algún frame se remapeó)
```

`generate_module` (`:36-58`): path de la URL sin extensión ni `.min`; si algún segmento es un SHA de 32 o 40 hex, se queda con lo que va después; si no, quita prefijos típicos (`js/`, `static/`, `build/`, `node_modules/`, versiones, hashes cortos).

No se descargan sourcemaps de internet ni se lee `sourceMappingURL` de ficheros remotos. El `SourceMapCache` se construye por evento (memoizado por par de ficheros), sin caché entre eventos.

**Bug en 6.2.6** (`:165`): `frame["module"] = generate_module(filename)` hace asignación por índice sobre un modelo pydantic y lanza `TypeError`. Ocurre cuando un frame con `abs_path` `webpack:` se remapea con éxito. No hay `try/except` alrededor de `transform()`, así que falla la tarea del lote entero. Corregido en 7.0 (CHANGELOG master línea 73). [V]

### 8.4 DIFs nativos y ProGuard: subida

`difs_assemble` (`apps/difs/tasks.py:40-56`): reconstruye el `File` y abre con `symbolic.Archive.open`. Crea un `DebugInformationFile` con `{arch, file_format, code_id, debug_id, kind, features, symbol_type: "native"}`. Formatos: los que entienda `symbolic` (Mach-O/dSYM, ELF, PE/PDB, Breakpad, WASM, source bundles). Como `difs_create_difs` hace `continue` si ya hay una fila para `(project, file)`, de un binario universal solo se registra el **primer** objeto (`:297-327`). Los errores se registran en el log y no se informan al cliente.

ProGuard: solo por `POST .../files/dsyms/` con un zip cuyas entradas se llamen `proguard/<uuid>.txt` (`difs/api.py:118-122`, `:259-274`). La subida por chunks de `sentry-cli upload-proguard` 3.x se rechaza como formato no soportado (corregido en 7.0).

### 8.5 Aplicación (`event_difs_resolve_stacktrace`, `apps/difs/tasks.py:107-189`)

Solo si el evento es ERROR, tiene excepción, no es JS/node y el proyecto tiene algún DIF.

```
is_android    = contexts.os.name == "Android"
native_frames = algún frame con instruction_addr
difs = DIFs del proyecto excluyendo data.kind in ("src", "sources")
si is_android y no native_frames -> solo symbol_type == "proguard"
si no -> excluir proguard; si el evento trae debug_ids nativos, filtrar por ellos
ordenar por -created; saltar DIFs de 32 bits si hay direcciones > 0xFFFFFFFF

por cada DIF: volcar el blob a un fichero temporal y resolver SOLO exception.values[0]
elegir el mejor resultado por (frames con contexto completo, score, frames con filename)
reemplazar los frames de values[0]
después: contexto de fuente JVM desde source bundles si hay imágenes "jvm"
```

- Nativo (`apps/difs/stacktrace_processor.py:275-370`): `SymCache.from_object`, `addr = instruction_addr - image_addr`, `sym_cache.lookup(addr)`, primer resultado → `filename`, `lineno`, `function` (demangle con `cxxfilt`). Si ningún frame trae `image_addr`, se estima la base probando offsets de página hasta 0x500000 (`_estimate_image_base`). Contexto ±5 líneas desde un source bundle con el mismo debug_id.
- ProGuard (`:237-273`): `ProguardMapper.remap_frame(module, function, lineno)`. Escribe la línea remapeada en la clave `lineNo` (camelCase), que no es un campo del esquema, así que el número de línea real se pierde. Corregido en 7.0.
- La consulta `.exclude(data__kind__in=[...])` descarta las filas sin `kind`, que son todos los mapeos ProGuard. Según el CHANGELOG de master (línea 65), **ProGuard no se aplica desde 6.0.8**. [I: no lo ejecuté; lo afirma el changelog y el código es coherente]
- Limitaciones de 6.2.6: solo la primera excepción; cada evento vuelve a leer y parsear los DIFs candidatos; se pierde la edad del PDB en el debug id (Windows no casa); sin ajuste de dirección de retorno.

### 8.6 Minidumps: qué soporta de verdad

`apps/event_ingest/minidump_event.py:188-321`, con el paquete Python `minidump`:

- Lee sistema (SO, arquitectura), el primer registro de excepción, la lista de hilos y la de módulos.
- Excepción: `type` = nombre del código (`SIGSEGV`, `EXCEPTION_ACCESS_VIOLATION`, …), `value` = `"Crash with signal <nombre> at address 0x…"`, `mechanism {type: "minidump", handled: false}`.
- Stack del hilo que falla: **un solo frame** con `instruction_addr` = dirección de la excepción, `in_app: true`, `package`, `image_addr`.
- Resto de hilos: un frame con el IP del contexto de CPU.
- `debug_meta.images` desde los módulos, con debug id del registro CodeView RSDS.
- Evento `platform: "native"`, `level: "fatal"`, contexts `os` y `device.arch`; `release`, `environment`, `tags` del campo `sentry`.

No hay stackwalking, ni CFI, ni registros, ni se guarda el minidump. Como el título incluye la dirección del fallo y el culprit es `"?"`, cada dirección distinta crea un issue.

---

## 9. Colas y tareas

### 9.1 Síncrono en la petición

Autenticación (1 MGET + 1 consulta SQL), descompresión, framing, validación pydantic (brazo Python), resolución de IP, scrub de PII, `SET NX` de dedup, serialización y encolado. El minidump se parsea en la petición (en un hilo). **Ninguna escritura a tablas de eventos.**

### 9.2 Cola

`django-vtasks` 3.1.0 (backend de Django Tasks). Con Valkey: `ValkeyTaskBackend`, un `LPUSH` por mensaje en la lista `{prefijo}q:<cola>`; JSON de la tarea, comprimido con zstd nivel 3 y prefijo `zstd:` si pasa de 1024 bytes (`crates/gt-ingest/src/vtasks.rs`). Sin Valkey: tabla `db_queuedtask` de Postgres.

Forma del mensaje (`vtasks.rs` `build_message`):
```json
{"func": "apps.event_ingest.tasks.ingest_event", "args": [<mensaje>], "kwargs": {}, "queue": "ingest",
 "priority": 0, "ts": <epoch float>, "retries": 0, "unique": false, "unique_key": null, "ttl": null,
 "remove_unique_on_complete": true, "max_rescues": 0, "_rescue_count": 0, "id": "<32 alfanuméricos>"}
```

Colas (`settings.py:1011-1027`): `default` e `ingest`. La cola `ingest` tiene `worker_concurrency = 12` (`VTASKS_INGEST_CONCURRENCY`) y `batch = {count: 25, timeout: 2.0}` (`VTASKS_INGEST_BATCH_COUNT`).

Ese lote **es** el buffer: no hay otro buffer de eventos en Redis. Los contadores se agregan en memoria por lote y se escriben con un upsert.

Tareas en `ingest`: `ingest_event`, `ingest_transaction`, `ingest_user_report`, `apps.logs.tasks.ingest_logs`.
Tareas en `default` relacionadas: `assemble_artifacts_task`, `difs_assemble`, `check_organization_throttle`.

`"retries": 0` y `"max_rescues": 0` sugieren que una tarea de lote que falla no se reintenta y sus eventos se pierden [I: no leí el código de vtasks].

### 9.3 Tareas periódicas (`settings.py:973-1000`, `:1325`)

| Tarea | Frecuencia | Relación con la ingesta |
|---|---|---|
| `apps.alerts.tasks.process_event_alerts` | cada 60 s (`ALERT_NOTIFICATION_INTERVAL`) | Consume `alert_issue_ids` |
| `glitchtip.tasks.perform_maintenance` | diaria 05:00 | Crea y elimina particiones; limpia eventos, issues, ficheros, bundles (por `last_used`), releases y logs antiguos (`glitchtip/tasks.py:30-58`) |
| `check_all_organizations_throttle` | cada 4 h, solo con billing | Recalcula tasas |
| `promote_spans`, `compact_span_chunks` | 5 min / 15 min, solo con DuckDB | Spans a almacenamiento frío |

`IssueEvent` está particionada por RANGE del `id` UUIDv7 y sub-particionada por HASH de `organization_id` (`PARTITION_HASH_BUCKETS = 2`). Si falta la partición del día, el `COPY` falla y con él el lote.

### 9.4 Proceso

En 6.2.6 web y worker pueden ir separados o juntos (`GLITCHTIP_EMBED_WORKER=true`, `asgi.py:33-37`). Servidor: granian (ASGI).

---

## 10. Diferencias de master 7.0.x respecto a 6.2.6

Fuente: `glitchtip-backend/CHANGELOG` líneas 1–86 y diffs de código.

**Ingesta**
1. El pipeline Rust sirve **todos** los `POST /envelope/`; `GLITCHTIP_RUST_INGEST` se ignora. La vista Django queda solo para envelopes con minidump (CHANGELOG línea 31).
2. Como consecuencia, un envelope cuya única credencial es el `dsn` de la cabecera se acepta (antes 403).
3. `POST /store/` ya no devuelve `task_id`.
4. Nuevo item soportado: `span` (span v2, `application/vnd.sentry.items.span.v2+json`), que sale de la lista de ignorados. Contenedor `{"version": 2, "items": [...]}`, máx. 1000 spans; un span con `is_segment: true` equivale a una transacción. Solo se conservan 6 atributos: `sentry.op`, `sentry.segment.id`, `sentry.segment.name`, `sentry.release`, `sentry.environment`, `http.request.method`. Tarea nueva `ingest_spans` (`glitchtip-backend/apps/event_ingest/schema.py`, `.referencia/glitchtip-rust-0.12.0/crates/gt-ingest/src/spans.rs`).
5. Proceso único: web, worker y scheduler en el mismo granian. Se elimina WSGI/uWSGI.
6. Nueva cola `symbolication`.

**IP y proxies**
7. 7.0.0: `TRUSTED_PROXIES` pasa de `*` a `private`; `X-Forwarded-For` se lee desde la derecha saltando proxies de confianza (línea 29).
8. 7.0.1: la IP del evento es la dirección resuelta con `TRUSTED_PROXIES`; ya no se leen `X-Real-IP`, `CF-Connecting-IP`, etc. Se elimina django-ipware (línea 3; `glitchtip-backend/apps/event_ingest/api.py` `get_ip_address`).

**Throttle**
9. Una sola tirada de dados por petición (línea 57).
10. El bloqueo duro se cachea como `t:100:100` y se rechaza desde caché; `Retry-After` unificado a 600 (línea 58).
11. El `project_id` se normaliza a entero antes de usarlo como clave de caché; id no numérico → 400.

**Simbolización**
12. `symbolic` y `cxxfilt` se sustituyen por `gt_rust.symbolic` (mismos crates) (línea 32).
13. Cachés de simbolización persistentes en `uploads/symbolcache/` y modelo `SymbolicationCache` (`glitchtip-backend/apps/symbolication/`). Se construyen una vez por contenido. Mientras se construye, los primeros eventos se guardan **sin simbolizar** y pueden abrir un issue distinto (línea 33).
14. Sourcemaps: el emparejamiento es debug id → URL de subida → nombre de fichero; el `debug_meta` de un evento ya no contamina a otros del mismo lote; se quita el `\r` de fuentes CRLF (líneas 10 y 74).
15. Las rutas de ensamblado devuelven el estado real (`ok` / `error`) (línea 9).
16. ProGuard vuelve a funcionar, se acepta por chunks, se respeta la imagen `proguard` del evento y se devuelven frames inline (líneas 63–66).
17. Nativo: se simbolizan todas las excepciones encadenadas, todas las arquitecturas de un binario universal, se conserva la edad del PDB, se ajusta la dirección de retorno y se usa la base de `debug_meta` (líneas 67–75).
18. El `TypeError` de frames `webpack:` está corregido (línea 73).
19. Los fallos de simbolización ya no tumban el lote (`try/except` alrededor).

**Otros**
20. La lista de issues para alertas se escribe **después** del `COPY` de eventos (línea 12).
21. La búsqueda de `IssueHash` usa `JOIN LATERAL` con `organization_id` para podar particiones. El algoritmo de hash **no cambia**.
22. El embed de feedback busca por `event_id` del cliente y no por el id interno, que nunca coincidía (línea 42).
23. Parseo de minidump acotado contra ficheros maliciosos (línea 45).
24. Requiere PostgreSQL 15 y Django 6.1; `glitchtip-rust` ≥ 0.12.

**Ya presente en 6.2.6** (no es novedad de 7.0): PII scrubbing en servidor (6.2.1), brazo Rust opcional (6.2.1), descompresión y framing en Rust (6.2.0), OTLP logs (6.2.0), `IssueIndex` (6.2.0).

---

## 11. Trampas para una reimplementación

### Protocolo y respuestas
1. Envelope: la respuesta es `{"id": <event_id de la CABECERA>}` o `{}`. Nunca el id del item.
2. Los cuerpos JSON llevan espacio tras `:` (`{"detail": "Denied"}`). Los 429 y 413 son `text/html`, no JSON.
3. Clave desconocida → `Denied`; clave mal formada → `Invalid DSN`. Ambos 403 en envelope/minidump, pero 401/422 en store/security.
4. No emitir `X-Sentry-Rate-Limits`; solo `Retry-After` en segundos.
5. Aceptar `sentry_key` y `glitchtip_key`, en query y en `X-Sentry-Auth`, y `Authorization: Bearer`.
6. El DSN de seguridad que genera GlitchTip usa `?glitchtip_key=` (`apps/projects/models.py:188-198`).
7. `Content-Encoding` desconocido → no descomprimir. `deflate` puede ser zlib o crudo.
8. Barra final obligatoria.
9. CORS `*` también en respuestas de error; añadir `x-sentry-auth`, `baggage`, `sentry-trace` a las cabeceras permitidas.
10. Security responde 201 sin cuerpo; store responde 200 con `event_id`.

### Framing
11. `length` debe ser entero JSON no negativo; `13.0` o `"13"` es 400.
12. Tras un payload con `length` se consume como mucho un `\n`.
13. Un item truncado o una cabecera de item no JSON detiene el framing y conserva lo anterior, con 200. Un stream comprimido truncado es 400.
14. Más de 1000 items → 400.
15. Tipo de item desconocido → se dejan de procesar los siguientes, pero 200.
16. Items ignorados con `length` deben saltarse bien (pueden ser binarios con saltos de línea).

### Deduplicación
17. Clave global `uuid<hex>`, 5 minutos, compartida entre proyectos y entre eventos/transacciones.
18. Pasada la ventana, el duplicado se guarda otra vez. Si rabbit-tracer hace `event_id` único, cambia el comportamiento observable.
19. Envelope descarta el duplicado con 200; store responde 422.

### Agrupación
20. Hash = `md5(title + culprit + str(type_int))`, sin separadores.
21. `{{ default }}` solo con espacios exactos. Sin otras variables.
22. Partes del fingerprint concatenadas sin separador; `null` = cadena vacía.
23. El título usa la **última** excepción de `values`; la primera línea de `value`; 100 caracteres con `…` (U+2026) como carácter 100.
24. `type` nulo → `"Error"`. Excepción sintética → título = función o `<unknown>`, y culprit vacío.
25. Culprit = `transaction` si existe. Si no, último frame `in_app` del último stacktrace: `module in function` (o `function(module)` en JS; solo `function` en nativo).
26. Evento DEFAULT sin `transaction` → culprit = `request.url`.
27. El campo `culprit` del cliente es alias de `transaction`.
28. Para reproducir los mismos hashes hay que reproducir las normalizaciones previas (`filename` URL → path, `abs_path` ← `filename`, hidratación desde hilos, remapeo de sourcemaps).
29. `IssueHash` único por `(project, value)`; la carrera se resuelve insertando y leyendo tras el conflicto.
30. `short_id` consume el contador aunque se pierda la carrera.
31. Título, metadata y nivel del issue son los del primer evento.

### Regresiones
32. Solo RESOLVED se reabre. IGNORED no.
33. Resuelto en release X: un evento sin release no reabre; cualquier release distinto reabre.
34. Reabrir borra las notificaciones de alerta del issue.

### Datos
35. Niveles: solo `fatal, error, warning, info, debug` (y `sample`). `critical` acaba como error.
36. El User-Agent se busca con el nombre exacto `User-Agent`. No se pisan contexts existentes.
37. Tags automáticos: `browser.name`, `browser`, `os.name`, `device`, `user.id`, `user.email`, `user.username`, `environment`, `release`, `server_name`. Pisan a los del cliente.
38. `TagKey` y `TagValue` son globales a la instancia.
39. `IssueTag` se agrega por día; estadísticas por hora de recepción.
40. La IP del servidor sobrescribe `user.ip_address` si es pública; por defecto anonimizada a /24 o /64.
41. El filtro de la cabecera `Cookie` en `request.headers` (`schema.py:274-276`) solo elimina el par exacto `["Cookie", ""]`: las cookies con valor se conservan.
42. `server_name`, `fingerprint`, `dist`, `logger`, `debug_meta` no se guardan en `data`.
43. Bytes NUL eliminados de todo antes de escribir.
44. Las transacciones individuales no se guardan: solo agregados por grupo y, opcionalmente, spans.
45. `get_project_auth_info` no mira `is_active` ni `is_deleted`: una clave desactivada sigue ingiriendo por envelope/store, no por OTLP.

### Throttle
46. `randint(0, 100) > rate` (101 valores). En 6.2.6 se muestrea dos veces con caché caliente.
47. `Retry-After = ceil(0.02 * rate^2.3)`; bloqueo total = 600.
48. Bloqueos en caché con TTL de 30 s.

### Sourcemaps
49. Hacen falta el minificado **y** el mapa en el bundle.
50. `colno - 1` al consultar el mapa; 5 líneas de contexto.
51. El nombre del chunk es el SHA-1 del contenido descomprimido y se verifica.
52. `manifest.org` debe ser el slug y `manifest.release` la versión de la URL o del cuerpo.
53. `assemble` responde `created` siempre en 6.2.6; sentry-cli lo tolera.
54. Anunciar `chunksPerRequest: 1`, `concurrency: 1`, `compression: ["gzip"]`.
55. `raw_stacktrace` solo aparece si algún frame se remapeó.

### Errores de 6.2.6 que no conviene copiar
56. `TypeError` en frames `webpack:` remapeados, que tumba el lote.
57. ProGuard inoperante por el filtro de `kind`.
58. Doble muestreo del throttle y bloqueo duro que no se sirve desde caché.
59. Embed de feedback que nunca enlaza el issue.
60. Solo la primera excepción y la primera arquitectura en nativo.

---

## 12. Lo que no verifiqué

- Qué brazo (Python o Rust) usa la instalación de producción: depende de `GLITCHTIP_RUST_INGEST` en su entorno.
- Los cuerpos exactos de los 401/422 de ninja en store/security (los status sí están en tests).
- La semántica de reintentos de django-vtasks y el prefijo real de las claves de cola.
- El comportamiento exacto del preflight de `django-cors-headers` (asumido estándar).
- La respuesta de la vista envelope Python con `MAINTENANCE_EVENT_FREEZE` (probable 500).
- No ejecuté nada: todo es lectura de código y tests.
