# Operación de rabbit-tracer

Cómo instalarlo, configurarlo, vigilarlo, respaldarlo y actualizarlo. Cómo pasar los datos desde GlitchTip está en
`docs/MIGRACION.md`.

## Instalar

**Con Docker (lo recomendado):** `deploy/docker/compose.yml` levanta dos contenedores en la red de la
máquina, escuchando solo en `127.0.0.1`: `rabbit-tracer` (puerto `RT_PORT`, 8770) y `rabbit-pg` (Postgres 18 afinado
para poca memoria, puerto `RT_PG_PORT`, 8771). La imagen pesa 12 MB (binario estático, sin sistema operativo).

```bash
docker build --build-arg JOBS=4 -t rabbit-tracer:$(git rev-parse --short HEAD) .
cp deploy/docker/.env.example deploy/docker/.env    # llenar RT_PG_PASSWORD (openssl rand -hex 24), RT_PUBLIC_URL, RT_IMAGE
docker compose -p rabbit -f deploy/docker/compose.yml --env-file deploy/docker/.env up -d --wait
docker exec rabbit-rabbit-tracer-1 /rabbit-tracer doctor
```

El servidor aplica las migraciones al arrancar y crea las particiones semanales de eventos. El contenedor corre como
usuario 65532, con raíz de solo lectura, sin capacidades y con tope de memoria (256 MB; Postgres 192 MB).

Usa la red de la máquina para llegar a un GlitchTip que escuche solo en `127.0.0.1` durante el espejo. Después
de migrar se puede pasar a una red de Docker y publicar solo `127.0.0.1:8770`, para que un fallo en rabbit-tracer no
alcance los demás servicios locales.

**Sin Docker:** `deploy/rabbit-tracer.service` (systemd, endurecida) con un Postgres aparte. Instrucciones en el
encabezado del archivo.

## Primer uso

```bash
R="docker exec -i rabbit-rabbit-tracer-1 /rabbit-tracer"
$R org create acme Acme
$R project create acme web Web node                 # imprime el id del proyecto
$R key create <id>                                   # imprime la llave; DSN: https://<llave>@<host>/<id>
RT_PASSWORD='…' $R user create ana@example.com Ana --superuser    # o importar de GlitchTip: import-glitchtip
$R member add acme ana@example.com owner
```

Una llave nueva sirve desde el primer evento: si llega una llave desconocida, el servidor recarga las llaves (como
mucho una vez por segundo).

## Variables de entorno

| Variable | Por defecto | Qué hace |
|---|---|---|
| `RT_DATABASE_URL` | (obligatoria) | Postgres de rabbit-tracer |
| `RT_LISTEN` | `127.0.0.1:7286` | Dirección de escucha (con el compose, `127.0.0.1:$RT_PORT`) |
| `RT_PUBLIC_URL` | `http://127.0.0.1:7286` | URL pública: DSN, ligas de las alertas, OAuth del MCP |
| `RT_THREADS` / `RT_DB_POOL` | 2 / 8 | Hilos del servidor y conexiones a Postgres (como mucho) |
| `RT_DB_IDLE_S` | 300 | Segundos sin uso tras los que una conexión a Postgres se cierra (0 = no cerrarlas) |
| `RT_DATA_DIR` | `./data` | Spool de lotes pendientes (`/data` en la imagen) |
| `RT_QUEUE_ITEMS` / `RT_QUEUE_BYTES` | 10,000 / 64 MB | Cola en memoria; llena, la ingesta responde 429 |
| `RT_INGEST_MEMORY_MB` | 64 | Memoria para cuerpos de ingesta a la vez; lo que no cabe espera 5 s y recibe 429 |
| `RT_MAX_UNZIPPED` | 5 MB | Tope de un cuerpo descomprimido |
| `RT_RETENTION_DAYS` | 90 | Días de eventos; las semanas más viejas se borran enteras (0 = sin límite) |
| `RT_METRICS_TOKEN` | (vacío) | Token Bearer para leer `/metrics` y `/readyz` a través del proxy |
| `RT_MIRROR_UPSTREAM` | (vacío) | Espejo: cada petición de ingesta se reenvía también a esa URL |
| `RT_SMTP_URL` / `RT_EMAIL_FROM` | (vacío) | Correo de las alertas (`smtps://usuario:clave@host:465`) |
| `RT_ALERTS_ALLOW_PRIVATE` | no | `true`/`1`: deja mandar webhooks a direcciones privadas (solo pruebas) |
| `RT_ACCESS_LOG` | no | `true`/`1`: una línea por petición en stderr (sin query) |

## nginx

```nginx
location / {
    proxy_pass http://127.0.0.1:8770;
    proxy_set_header Host $host;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;   # sin esto /metrics y /readyz quedan públicos
    proxy_set_header X-Forwarded-Proto $scheme;
    client_max_body_size 20m;
}
location ~ ^/(metrics|readyz)$ { return 404; }   # se leen desde la máquina o con RT_METRICS_TOKEN
```

## Vigilar

| Ruta | Quién la ve | Qué dice |
|---|---|---|
| `/healthz` | todos | `ok` si el proceso responde (lo usa el healthcheck de Docker) |
| `/readyz` | la máquina o con token | JSON con el estado de Postgres, la cola y el spool; 503 si Postgres no responde |
| `/metrics` | la máquina o con token | Prometheus: `rt_events_accepted_total`, `rt_events_saved_total`, `rt_spool_*`, `rt_batches_lost_total`, `rt_mirror_*`, `rt_alerts_*`, `rt_requests_rejected_total{status}`, `rt_key_reloads_total`, `rt_queue_*`, `rt_process_resident_bytes` |

Qué mirar: `rt_batches_lost_total` debe quedarse en 0; `rt_spool_files` en 0 (si sube, Postgres no está aceptando);
`rt_alerts_abandoned_total` en 0; `rt_requests_rejected_total{status="429"}` alto indica cola o memoria llenas.

`rabbit-tracer doctor` revisa la base, el esquema, las particiones, el spool, la URL pública, las alertas, el correo y
el espejo, y sale con código 1 si algo falla.

## Si Postgres se cae

La ingesta sigue respondiendo 200. Los lotes que no se pueden guardar van al spool en disco (`RT_DATA_DIR/spool`) y se
reintentan solos cada 15 s. Medido: 60 s sin Postgres bajo carga, 18,000 eventos aceptados y 18,000 guardados.

## Alertas

```bash
$R alert create acme/web new_issue "Web: nuevas"
$R alert create acme/web regression "Web: regresiones"
$R alert create acme/web spike "Web: picos" 20 5          # 20 eventos de una issue en 5 minutos, una vez por ventana
$R alert recipient <regla> webhook https://hooks.slack.com/…   # o: email ana@example.com
$R alert test <regla>
$R alert list
```

Webhook con la forma de Slack (la de GlitchTip) más un objeto `rabbit_tracer`. No se mandan a direcciones privadas ni
siguen redirecciones. Si fallan, se reintentan a los 30 s, 2 min, 10 min, 30 min, 1 h y 6 h, y luego se abandonan.

## Respaldo y restauración

```bash
docker exec rabbit-rabbit-tracer-1 /rabbit-tracer backup /data/respaldo-$(date +%F).gz    # instantánea consistente, permisos 600
docker cp rabbit-rabbit-tracer-1:/data/respaldo-$(date +%F).gz .
# Restaurar: en una base vacía y con la misma versión del binario
RT_DATABASE_URL=…/nueva rabbit-tracer restore respaldo.gz
rabbit-tracer huella      # filas y md5 por tabla, para comparar dos bases
```

Medido: 9.3 MB y 1.2 s con los datos del GlitchTip local más las pruebas. La restauración es todo o nada.

## Actualizar

Construir la imagen nueva, cambiar `RT_IMAGE` en `.env` y `docker compose up -d`. El apagado es ordenado: deja de
aceptar, guarda lo encolado y sale (medido: 5,798 aceptados y 5,798 guardados con un reinicio a mitad de una carga de
200 peticiones por segundo). Un `kill -9` pierde lo que estaba en la cola en memoria (medido: 33 de 5,501).
Para volver atrás: la imagen anterior, siempre que no haya migraciones nuevas de por medio (ver `doctor`).
