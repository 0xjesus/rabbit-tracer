//! `rabbit-tracer`: servidor y comandos de administración.
//!
//! Configuración por variables de entorno:
//! - `RT_DATABASE_URL` (obligatoria), `RT_DB_POOL` (8), `RT_DB_IDLE_S` (300; 0 = no cerrar conexiones sin uso)
//! - `RT_LISTEN` (127.0.0.1:7286), `RT_THREADS` (2), `RT_DATA_DIR` (./data)
//! - `RT_QUEUE_ITEMS` (10000), `RT_QUEUE_BYTES` (67108864), `RT_BATCH_SIZE` (200), `RT_BATCH_WAIT_MS` (250)
//! - `RT_METRICS_TOKEN` (sin valor: `/metrics` solo responde a peticiones locales directas), `RT_SPOOL_RETRY_S` (15)
//! - `RT_MIRROR_UPSTREAM` (sin valor: sin espejo; con `http://host:puerto`, cada petición de ingesta se reenvía ahí)
//! - Alertas: `RT_SMTP_URL` (`smtps://usuario:clave@host:465` o `smtp://…:587?tls=required`), `RT_EMAIL_FROM`,
//!   `RT_ALERTS_ALLOW_PRIVATE` (0; con 1/true, deja mandar webhooks a direcciones privadas)
//! - `RT_RETENTION_DAYS` (90; 0 = sin límite): las semanas de eventos más viejas se borran enteras
//! - `RT_INGEST_MEMORY_MB` (64): memoria para cuerpos de ingesta a la vez; lo que no cabe espera 5 s y recibe 429
//! - `RT_MAX_UNZIPPED` (5242880), `RT_ACCESS_LOG` (0; con 1, una línea por petición en stderr: hora en ms, método, ruta, status, bytes, duración)

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use rt_server::Config;
use rt_store::Store;
use uuid::Uuid;

const USAGE: &str = "uso:
  rabbit-tracer [serve]                                   arranca el servidor
  rabbit-tracer migrate                                   aplica migraciones y crea particiones
  rabbit-tracer org create <slug> <nombre>
  rabbit-tracer project create <org-slug> <slug> <nombre> [plataforma]
  rabbit-tracer key create <project-id> [llave-pública]
  rabbit-tracer user create <correo> [nombre] [--superuser]   (contraseña en RT_PASSWORD; sin ella, inutilizable)
  rabbit-tracer member add <org-slug> <correo> [member|admin|manager|owner]
  rabbit-tracer token create <correo> <etiqueta> [scopes separados por coma | all] [token fijo de 64 hex]
  rabbit-tracer import-glitchtip --source <url de postgres>   copia o pone al día desde GlitchTip 6.2.x (solo lee)
  rabbit-tracer compare-glitchtip --source <url de postgres> [--muestra 1000]   verifica la copia
  rabbit-tracer backup <archivo.gz>                       respaldo de toda la base en una instantánea (gzip)
  rabbit-tracer restore <archivo.gz>                      restaura en una base vacía de la misma versión
  rabbit-tracer huella                                    filas y md5 de cada tabla, para comparar dos bases
  rabbit-tracer doctor                                    revisa la instalación sin cambiar nada
  rabbit-tracer healthcheck                               0 si /healthz responde (para Docker)
  rabbit-tracer alert create <org>/<proyecto> <new_issue|regression|spike> <nombre> [umbral minutos]   (en issue nueva y regresión: tope de avisos por ventana)
  rabbit-tracer alert recipient <id-regla> <webhook|email> <url o correo>
  rabbit-tracer alert test <id-regla>                     manda una alerta de prueba a sus destinatarios
  rabbit-tracer alert list";

fn env_or<T: std::str::FromStr>(name: &str, default: T) -> T {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

fn config() -> Config {
    let data = PathBuf::from(std::env::var("RT_DATA_DIR").unwrap_or_else(|_| "data".into()));
    let d = Config::default();
    let max_unzipped = env_or("RT_MAX_UNZIPPED", d.max_unzipped);
    Config {
        max_unzipped,
        max_raw_body: d.max_raw_body.max(max_unzipped as usize + (1 << 20)),
        queue_items: env_or("RT_QUEUE_ITEMS", d.queue_items),
        queue_bytes: env_or("RT_QUEUE_BYTES", d.queue_bytes),
        ingest_memory: env_or("RT_INGEST_MEMORY_MB", d.ingest_memory >> 20) << 20,
        batch_size: env_or("RT_BATCH_SIZE", d.batch_size),
        batch_wait: Duration::from_millis(env_or("RT_BATCH_WAIT_MS", 250)),
        spool_dir: data.join("spool"),
        spool_retry: Duration::from_secs(env_or("RT_SPOOL_RETRY_S", 15u64).max(1)),
        retention_days: env_or("RT_RETENTION_DAYS", d.retention_days),
        db_idle: Duration::from_secs(env_or("RT_DB_IDLE_S", d.db_idle.as_secs())),
        smtp_url: std::env::var("RT_SMTP_URL").ok().filter(|u| !u.is_empty()),
        email_from: std::env::var("RT_EMAIL_FROM").unwrap_or(d.email_from.clone()),
        alerts_allow_private: rt_server::env_flag(std::env::var("RT_ALERTS_ALLOW_PRIVATE").ok().as_deref()),
        mirror_upstream: std::env::var("RT_MIRROR_UPSTREAM").ok().filter(|u| !u.is_empty()),
        metrics_token: std::env::var("RT_METRICS_TOKEN").ok().filter(|t| !t.is_empty()),
        access_log: rt_server::env_flag(std::env::var("RT_ACCESS_LOG").ok().as_deref()),
        public_url: std::env::var("RT_PUBLIC_URL").unwrap_or_else(|_| {
            format!(
                "http://{}",
                std::env::var("RT_LISTEN").unwrap_or_else(|_| "127.0.0.1:7286".into())
            )
        }),
        ..d
    }
}

fn fail(msg: impl std::fmt::Display) -> ! {
    eprintln!("rabbit-tracer: {msg}");
    std::process::exit(1)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let threads = env_or("RT_THREADS", 2usize).max(1);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(threads)
        .enable_all()
        .build()
        .unwrap_or_else(|e| fail(e));
    rt.block_on(run(args));
}

async fn connect() -> Store {
    let url = std::env::var("RT_DATABASE_URL").unwrap_or_else(|_| fail("falta RT_DATABASE_URL"));
    Store::connect(&url, env_or("RT_DB_POOL", 8))
        .await
        .unwrap_or_else(|e| fail(e))
}

async fn run(args: Vec<String>) {
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    match a.as_slice() {
        [] | ["serve"] => serve().await,
        ["import-glitchtip", "--source", url] => {
            let store = connect().await;
            store.migrate().await.unwrap_or_else(|e| fail(e));
            let source = rt_migrate::Source::connect(url).await.unwrap_or_else(|e| fail(e));
            let started = Instant::now();
            let report = rt_migrate::import(&source, &store).await.unwrap_or_else(|e| fail(e));
            println!("{report}");
            println!("duración: {:.1} s", started.elapsed().as_secs_f64());
        }
        ["compare-glitchtip", "--source", url, rest @ ..] => {
            let sample = match rest {
                [] => 1000,
                ["--muestra", n] => n.parse().unwrap_or_else(|_| fail("--muestra debe ser un número")),
                _ => fail(USAGE),
            };
            let store = connect().await;
            let source = rt_migrate::Source::connect(url).await.unwrap_or_else(|e| fail(e));
            let report = rt_migrate::compare(&source, &store, sample)
                .await
                .unwrap_or_else(|e| fail(e));
            println!("{report}");
            if report.differences > 0 {
                std::process::exit(1);
            }
        }
        ["backup", path] => {
            let store = connect().await;
            let tmp = format!("{path}.parcial");
            // Solo el dueño lo lee: trae hashes de contraseñas, secretos TOTP y todos los eventos.
            let file = {
                use std::os::unix::fs::OpenOptionsExt;
                std::fs::OpenOptions::new()
                    .write(true)
                    .create(true)
                    .truncate(true)
                    .mode(0o600)
                    .open(&tmp)
                    .unwrap_or_else(|e| fail(format!("{tmp}: {e}")))
            };
            let mut gz = flate2::write::GzEncoder::new(std::io::BufWriter::new(file), flate2::Compression::fast());
            let started = Instant::now();
            let report = store.backup(&mut gz).await.unwrap_or_else(|e| fail(e));
            gz.finish()
                .and_then(|mut w| std::io::Write::flush(&mut w))
                .unwrap_or_else(|e| fail(e));
            std::fs::rename(&tmp, path).unwrap_or_else(|e| fail(e));
            println!("{report}");
            let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
            println!(
                "respaldo en {path}: {:.1} MB, {:.1} s",
                size as f64 / 1e6,
                started.elapsed().as_secs_f64()
            );
        }
        ["restore", path] => {
            let store = connect().await;
            let file = std::fs::File::open(path).unwrap_or_else(|e| fail(format!("{path}: {e}")));
            let mut input = std::io::BufReader::new(flate2::read::GzDecoder::new(file));
            let started = Instant::now();
            let report = store.restore(&mut input).await.unwrap_or_else(|e| fail(e));
            println!("{report}");
            println!("restaurado en {:.1} s", started.elapsed().as_secs_f64());
        }
        ["healthcheck"] => {
            // Sin curl en la imagen: un GET a mano sobre TCP a la dirección de RT_LISTEN.
            use std::io::{Read, Write};
            let listen = std::env::var("RT_LISTEN").unwrap_or_else(|_| "127.0.0.1:7286".into());
            let addr = listen.replace("0.0.0.0", "127.0.0.1").replace("[::]", "[::1]");
            let ok = std::net::TcpStream::connect(&addr)
                .and_then(|mut s| {
                    s.set_read_timeout(Some(Duration::from_secs(3)))?;
                    s.write_all(b"GET /healthz HTTP/1.0\r\nHost: localhost\r\n\r\n")?;
                    let mut buf = String::new();
                    s.read_to_string(&mut buf)?;
                    Ok(buf.starts_with("HTTP/1.0 200") || buf.starts_with("HTTP/1.1 200"))
                })
                .unwrap_or(false);
            std::process::exit(if ok { 0 } else { 1 });
        }
        ["huella"] => {
            for (t, n, md5) in connect().await.table_fingerprints().await.unwrap_or_else(|e| fail(e)) {
                println!("{t} {n} {md5}");
            }
        }
        ["doctor"] => {
            let listen = std::env::var("RT_LISTEN").unwrap_or_else(|_| "127.0.0.1:7286".into());
            let store = connect().await;
            let findings = rt_server::doctor::run(&store, &config(), &listen).await;
            let mut failed = false;
            for (level, msg) in findings {
                let tag = match level {
                    rt_server::doctor::Level::Ok => "ok",
                    rt_server::doctor::Level::Warning => "aviso",
                    rt_server::doctor::Level::Failure => {
                        failed = true;
                        "FALLA"
                    }
                };
                println!("{tag}: {msg}");
            }
            if failed {
                std::process::exit(1);
            }
        }
        ["alert", "create", target, kind, name, rest @ ..] => {
            if !rt_store::alerts::KINDS.contains(kind) {
                fail(format!(
                    "tipo de alerta desconocido: {kind} (new_issue, regression, spike)"
                ));
            }
            let (threshold, window) = match (kind, rest) {
                // En un pico: eventos en la ventana. En issue nueva y regresión: tope de avisos por ventana.
                (_, [t, w]) => (
                    t.parse().unwrap_or_else(|_| fail("el umbral debe ser un número")),
                    w.parse().unwrap_or_else(|_| fail("los minutos deben ser un número")),
                ),
                (&"spike", _) => {
                    fail("un pico necesita umbral y minutos: alert create org/proyecto spike nombre 50 10")
                }
                (_, []) => (0, 0),
                _ => fail("umbral y minutos van juntos: alert create org/proyecto new_issue nombre 10 60"),
            };
            let store = connect().await;
            let project = project_id(&store, target).await;
            let id = store
                .create_alert_rule(project, name, kind, threshold, window)
                .await
                .unwrap_or_else(|e| fail(e));
            println!("{id}");
        }
        ["alert", "recipient", rule, kind, target] => {
            if !rt_store::alerts::RECIPIENTS.contains(kind) {
                fail(format!("destinatario desconocido: {kind} (webhook, email)"));
            }
            let rule: i64 = rule.parse().unwrap_or_else(|_| fail("id-regla debe ser un número"));
            let id = connect()
                .await
                .add_alert_recipient(rule, kind, target)
                .await
                .unwrap_or_else(|e| fail(e));
            println!("{id}");
        }
        ["alert", "test", rule] => {
            let rule: i64 = rule.parse().unwrap_or_else(|_| fail("id-regla debe ser un número"));
            let n = connect().await.test_alert_rule(rule).await.unwrap_or_else(|e| fail(e));
            println!("{n} entregas de prueba en cola; el servidor las manda en segundos");
        }
        ["alert", "list"] => {
            let store = connect().await;
            let c = store.pool().get().await.unwrap_or_else(|e| fail(e));
            for r in c
                .query(
                    "SELECT r.id, o.slug || '/' || p.slug, r.kind, r.name, r.threshold, r.window_minutes, r.is_active,
                            coalesce(string_agg(rc.kind || ' ' || rc.target, ', ' ORDER BY rc.id), '')
                     FROM alert_rules r JOIN projects p ON p.id = r.project_id JOIN organizations o ON o.id = p.organization_id
                     LEFT JOIN alert_recipients rc ON rc.rule_id = r.id
                     GROUP BY r.id, o.slug, p.slug ORDER BY r.id",
                    &[],
                )
                .await
                .unwrap_or_else(|e| fail(e))
            {
                let spike = if r.get::<_, String>(2) == "spike" {
                    format!(" ({} en {} min)", r.get::<_, i32>(4), r.get::<_, i32>(5))
                } else {
                    String::new()
                };
                println!(
                    "{} {} {}{} «{}»{} → {}",
                    r.get::<_, i64>(0),
                    r.get::<_, String>(1),
                    r.get::<_, String>(2),
                    spike,
                    r.get::<_, String>(3),
                    if r.get::<_, bool>(6) { "" } else { " (apagada)" },
                    r.get::<_, String>(7)
                );
            }
        }
        ["migrate"] => {
            let store = connect().await;
            store.migrate().await.unwrap_or_else(|e| fail(e));
            let created = store
                .ensure_partitions(chrono::Utc::now(), 4)
                .await
                .unwrap_or_else(|e| fail(e));
            println!("migraciones al día; particiones nuevas: {}", created.len());
        }
        ["org", "create", slug, name] => {
            let id = connect()
                .await
                .create_organization(slug, name)
                .await
                .unwrap_or_else(|e| fail(e));
            println!("{id}");
        }
        ["project", "create", org, slug, name, rest @ ..] => {
            let store = connect().await;
            let c = store.pool().get().await.unwrap_or_else(|e| fail(e));
            let org_id: i64 = c
                .query_opt("SELECT id FROM organizations WHERE slug = $1", &[org])
                .await
                .unwrap_or_else(|e| fail(e))
                .unwrap_or_else(|| fail(format!("no existe la organización {org}")))
                .get(0);
            let id = store
                .create_project(org_id, slug, name, rest.first().copied())
                .await
                .unwrap_or_else(|e| fail(e));
            println!("{id}");
        }
        ["key", "create", project, rest @ ..] => {
            let project: i64 = project
                .parse()
                .unwrap_or_else(|_| fail("project-id debe ser un número"));
            let key = match rest.first() {
                Some(k) => Uuid::parse_str(k).unwrap_or_else(|_| fail("la llave debe ser un UUID")),
                None => Uuid::new_v4(),
            };
            connect()
                .await
                .create_key(project, key)
                .await
                .unwrap_or_else(|e| fail(e));
            println!("{}", key.simple());
        }
        ["user", "create", email, rest @ ..] => {
            let superuser = rest.contains(&"--superuser");
            let name = rest.iter().find(|r| !r.starts_with("--")).copied().unwrap_or("");
            let password = std::env::var("RT_PASSWORD").ok().filter(|p| !p.is_empty());
            let id = connect()
                .await
                .create_user(email, name, password.as_deref(), superuser)
                .await
                .unwrap_or_else(|e| fail(e));
            println!("{id}");
        }
        ["member", "add", org, email, rest @ ..] => {
            let role = match rest.first().copied().unwrap_or("member") {
                "member" => 0,
                "admin" => 1,
                "manager" => 2,
                "owner" => 3,
                r => fail(format!("rol desconocido: {r}")),
            };
            let store = connect().await;
            let user = store
                .user_by_email(email)
                .await
                .unwrap_or_else(|e| fail(e))
                .unwrap_or_else(|| fail(format!("no existe el usuario {email}")));
            let c = store.pool().get().await.unwrap_or_else(|e| fail(e));
            let org_id: i64 = c
                .query_opt("SELECT id FROM organizations WHERE slug = $1", &[org])
                .await
                .unwrap_or_else(|e| fail(e))
                .unwrap_or_else(|| fail(format!("no existe la organización {org}")))
                .get(0);
            let id = store.add_member(org_id, user, role).await.unwrap_or_else(|e| fail(e));
            println!("{id}");
        }
        ["token", "create", email, label, rest @ ..] => {
            let scopes = match rest.first().copied() {
                None | Some("all") => rt_store::Scopes::ALL,
                Some(list) => rt_store::Scopes::from_names(list.split(',').map(str::trim))
                    .unwrap_or_else(|s| fail(format!("scope desconocido: {s}"))),
            };
            let fixed = rest.get(1).copied();
            if let Some(t) = fixed
                && (t.len() != 64 || !t.chars().all(|c| c.is_ascii_hexdigit()))
            {
                fail("el token fijo debe tener 64 caracteres hexadecimales");
            }
            let store = connect().await;
            let user = store
                .user_by_email(email)
                .await
                .unwrap_or_else(|e| fail(e))
                .unwrap_or_else(|| fail(format!("no existe el usuario {email}")));
            let token = store
                .create_token(user, label, scopes, fixed)
                .await
                .unwrap_or_else(|e| fail(e));
            println!("{token}");
        }
        _ => fail(USAGE),
    }
}

/// Id del proyecto `org/proyecto`.
async fn project_id(store: &Store, target: &str) -> i64 {
    let (org, project) = target
        .split_once('/')
        .unwrap_or_else(|| fail("el proyecto va como organización/proyecto"));
    let c = store.pool().get().await.unwrap_or_else(|e| fail(e));
    c.query_opt(
        "SELECT p.id FROM projects p JOIN organizations o ON o.id = p.organization_id WHERE o.slug = $1 AND p.slug = $2",
        &[&org, &project],
    )
    .await
    .unwrap_or_else(|e| fail(e))
    .unwrap_or_else(|| fail(format!("no existe el proyecto {target}")))
    .get(0)
}

async fn serve() {
    let started = Instant::now();
    // Al arrancar junto con Postgres (compose, reinicio del servidor) se le espera hasta 60 s.
    let url = std::env::var("RT_DATABASE_URL").unwrap_or_else(|_| fail("falta RT_DATABASE_URL"));
    let mut tries = 0;
    let store = loop {
        match Store::connect(&url, env_or("RT_DB_POOL", 8)).await {
            Ok(s) => break s,
            Err(e) if tries < 60 => {
                if tries == 0 {
                    eprintln!("rabbit-tracer: espero a Postgres ({e})");
                }
                tries += 1;
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            Err(e) => fail(e),
        }
    };
    store.migrate().await.unwrap_or_else(|e| fail(e));
    store
        .ensure_partitions(chrono::Utc::now(), 4)
        .await
        .unwrap_or_else(|e| fail(e));
    let listen: SocketAddr = std::env::var("RT_LISTEN")
        .unwrap_or_else(|_| "127.0.0.1:7286".into())
        .parse()
        .unwrap_or_else(|e| fail(e));
    let running = rt_server::start(store, config()).await.unwrap_or_else(|e| fail(e));
    let listener = tokio::net::TcpListener::bind(listen).await.unwrap_or_else(|e| fail(e));
    eprintln!(
        "rabbit-tracer: escuchando en {listen} (listo en {} ms)",
        started.elapsed().as_millis()
    );
    let app = running.router().into_make_service_with_connect_info::<SocketAddr>();
    axum::serve(listener, app)
        .with_graceful_shutdown(signal())
        .await
        .unwrap_or_else(|e| fail(e));
    let stopping = Instant::now();
    eprintln!("rabbit-tracer: apagando; guardo lo que queda en la cola");
    running.shutdown().await;
    eprintln!("rabbit-tracer: apagado en {} ms", stopping.elapsed().as_millis());
}

async fn signal() {
    let mut term =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).unwrap_or_else(|e| fail(e));
    tokio::select! {
        _ = term.recv() => {},
        _ = tokio::signal::ctrl_c() => {},
    }
}
