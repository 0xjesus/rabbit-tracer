//! Servidor de rabbit-tracer: ingesta compatible con los SDK de Sentry y GlitchTip 6.2.6.

mod alerts;
mod api;
mod dedup;
pub mod doctor;
mod email;
mod http;
mod http_client;
mod limits;
mod mcp;
mod metrics;
mod mirror;
mod oauth;
mod outcomes;
pub mod process;
mod queue;
mod web;
mod worker;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use axum::Router;
use rt_store::{KeyInfo, Store};
use tokio::sync::mpsc::Receiver;
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::dedup::Dedup;
use crate::outcomes::Outcomes;
use crate::process::Incoming;
use crate::queue::Queue;

#[derive(Debug, Clone)]
pub struct Config {
    /// Tope del cuerpo crudo (comprimido): `max(15 MiB, descomprimido + 1 MiB)`, como GlitchTip.
    pub max_raw_body: usize,
    /// Tope del cuerpo descomprimido (`GLITCHTIP_MAX_UNZIPPED_PAYLOAD_SIZE`).
    pub max_unzipped: u64,
    pub queue_items: usize,
    pub queue_bytes: usize,
    pub batch_size: usize,
    pub batch_wait: Duration,
    pub key_refresh: Duration,
    pub spool_dir: PathBuf,
    /// Solo para pruebas: no arrancar el procesador hasta el apagado.
    pub start_worker: bool,
    /// Una línea por petición en stderr: método, ruta (sin query), status, bytes recibidos y milisegundos.
    pub access_log: bool,
    /// URL pública del servidor (sin barra final), para los metadatos de OAuth y el `WWW-Authenticate` del MCP.
    pub public_url: String,
    /// Token para leer `/metrics` a través del proxy. Sin él, `/metrics` solo responde a peticiones locales directas.
    pub metrics_token: Option<String>,
    /// Cada cuánto se reintentan los lotes del spool.
    pub spool_retry: Duration,
    /// Modo espejo: URL base del servidor al que se reenvía cada petición de ingesta (`RT_MIRROR_UPSTREAM`).
    pub mirror_upstream: Option<String>,
    /// Cada cuánto se buscan alertas por mandar.
    pub alerts_poll: Duration,
    /// Permite webhooks a direcciones privadas (solo pruebas o redes de confianza).
    pub alerts_allow_private: bool,
    /// Servidor de correo para las alertas (`smtp://`, `smtps://` o `smtp://…?tls=required`) y remitente.
    pub smtp_url: Option<String>,
    pub email_from: String,
    /// Días que se guardan los eventos (`RT_RETENTION_DAYS`, 90 como GlitchTip); 0 los guarda para siempre.
    pub retention_days: u32,
    /// Memoria que pueden ocupar a la vez los cuerpos de ingesta en lectura y descompresión (`RT_INGEST_MEMORY_MB`).
    /// Una petición que no cabe espera `ingest_wait` y luego recibe 429 con Retry-After.
    pub ingest_memory: usize,
    pub ingest_wait: Duration,
    /// Una conexión a Postgres sin uso durante este tiempo se cierra (`RT_DB_IDLE_S`, 300 s); cero las deja abiertas.
    pub db_idle: Duration,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            max_raw_body: 15 << 20,
            max_unzipped: rt_protocol::envelope::DEFAULT_MAX_UNZIPPED,
            queue_items: 10_000,
            queue_bytes: 64 << 20,
            batch_size: 200,
            batch_wait: Duration::from_millis(250),
            key_refresh: Duration::from_secs(30),
            spool_dir: PathBuf::from("data/spool"),
            start_worker: true,
            access_log: false,
            public_url: "http://127.0.0.1:7286".into(),
            metrics_token: None,
            spool_retry: Duration::from_secs(15),
            mirror_upstream: None,
            alerts_poll: Duration::from_secs(5),
            alerts_allow_private: false,
            smtp_url: None,
            email_from: "rabbit-tracer <alertas@localhost>".into(),
            retention_days: 90,
            ingest_memory: 64 << 20,
            ingest_wait: Duration::from_secs(5),
            db_idle: Duration::from_secs(300),
        }
    }
}

pub(crate) struct App {
    pub store: Store,
    pub config: Config,
    pub keys: RwLock<HashMap<Uuid, KeyInfo>>,
    pub queue: Queue,
    pub outcomes: Outcomes,
    pub dedup: Dedup,
    /// Ventanas por llave: (índice de ventana, peticiones).
    pub windows: Mutex<HashMap<Uuid, (u64, u32)>>,
    /// Intentos de contraseña por correo y de segundo factor por usuario (ventanas de 15 minutos, memoria acotada).
    pub login_failures: limits::Attempts,
    pub totp_failures: limits::Attempts,
    /// Cálculos de contraseña a la vez (PBKDF2 de 1.2 millones de vueltas, fuera de los hilos de la ingesta).
    pub password_slots: tokio::sync::Semaphore,
    /// Presupuesto de memoria de la ingesta, en KiB (ver `Config::ingest_memory`).
    pub ingest_budget: tokio::sync::Semaphore,
    pub metrics: metrics::Metrics,
    pub mirror: Option<mirror::Mirror>,
    /// Cuándo terminó la última recarga de llaves (para recargar al ver una llave desconocida, como mucho una vez
    /// por `KEY_MISS_RELOAD`).
    key_reloaded: tokio::sync::Mutex<Option<std::time::Instant>>,
}

/// Espera mínima entre recargas provocadas por llaves desconocidas: una llave recién creada sirve en su primer
/// evento, y llaves inventadas no pueden hacer más de una consulta por segundo.
const KEY_MISS_RELOAD: Duration = Duration::from_secs(1);

impl App {
    async fn refresh_keys(&self) -> Result<(), rt_store::Error> {
        let keys = self.store.project_keys().await?;
        let map = keys.into_iter().map(|k| (k.public_key, k)).collect();
        *self.keys.write().unwrap_or_else(|e| e.into_inner()) = map;
        metrics::inc(&self.metrics.key_reloads);
        Ok(())
    }

    /// Llamado al ver una llave que no está en memoria. Devuelve `true` si las llaves se recargaron después de
    /// `asked` (aquí o en otra petición que esperaba lo mismo) y vale la pena buscar otra vez.
    pub(crate) async fn reload_keys_after_miss(&self, asked: std::time::Instant) -> bool {
        let mut last = self.key_reloaded.lock().await;
        match *last {
            Some(t) if t >= asked => return true,
            Some(t) if t.elapsed() < KEY_MISS_RELOAD => return false,
            _ => {}
        }
        let ok = self.refresh_keys().await.is_ok();
        *last = Some(std::time::Instant::now());
        ok
    }
}

/// Servidor en marcha: rutas, procesador y tareas periódicas.
pub struct Running {
    app: Arc<App>,
    rx: Mutex<Option<Receiver<Incoming>>>,
    worker: Mutex<Option<JoinHandle<()>>>,
    tasks: Vec<JoinHandle<()>>,
}

/// Carga las llaves, arranca el procesador por lotes y las tareas periódicas.
pub async fn start(store: Store, config: Config) -> Result<Running, rt_store::Error> {
    let (queue, rx) = Queue::new(config.queue_items, config.queue_bytes);
    let app = Arc::new(App {
        store,
        queue,
        outcomes: Outcomes::default(),
        dedup: Dedup::new(Duration::from_secs(300)),
        keys: RwLock::new(HashMap::new()),
        windows: Mutex::new(HashMap::new()),
        login_failures: limits::Attempts::new(oauth::LOGIN_FAILURES, oauth::LOGIN_WINDOW_SECONDS, oauth::LOGIN_TRACKED),
        totp_failures: limits::Attempts::new(oauth::LOGIN_FAILURES, oauth::LOGIN_WINDOW_SECONDS, oauth::LOGIN_TRACKED),
        password_slots: tokio::sync::Semaphore::new(2),
        ingest_budget: tokio::sync::Semaphore::new((config.ingest_memory >> 10).max(1)),
        metrics: metrics::Metrics::default(),
        mirror: config.mirror_upstream.as_deref().map(mirror::Mirror::start),
        key_reloaded: tokio::sync::Mutex::new(None),
        config,
    });
    app.metrics.start();
    app.refresh_keys().await?;
    let mut tasks = Vec::new();
    let refresher = app.clone();
    tasks.push(tokio::spawn(async move {
        // A medio periodo de las alertas: si las dos tareas coinciden piden dos conexiones, y en reposo basta una.
        let (every, offset) = (refresher.config.key_refresh, refresher.config.alerts_poll / 2);
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + every + offset, every);
        loop {
            tick.tick().await;
            if let Err(e) = refresher.refresh_keys().await {
                eprintln!("rabbit-tracer: no pude refrescar las llaves: {e}");
            }
        }
    }));
    let maintainer = app.clone();
    tasks.push(tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(3600));
        loop {
            tick.tick().await;
            if let Err(e) = maintainer.store.ensure_partitions(chrono::Utc::now(), 4).await {
                eprintln!("rabbit-tracer: no pude crear particiones: {e}");
            }
            let days = maintainer.config.retention_days;
            if days > 0 {
                let cutoff = chrono::Utc::now() - chrono::TimeDelta::days(i64::from(days));
                match maintainer.store.drop_partitions_before(cutoff).await {
                    Ok(dropped) if !dropped.is_empty() => {
                        eprintln!("rabbit-tracer: retención de {days} días: borré {}", dropped.join(", "))
                    }
                    Ok(_) => {}
                    Err(e) => eprintln!("rabbit-tracer: no pude aplicar la retención: {e}"),
                }
            }
        }
    }));
    tasks.push(tokio::spawn(alerts::run(app.clone())));
    if !app.config.db_idle.is_zero() {
        // Tras un pico, las conexiones que sobran se cierran: cada una es un proceso de Postgres con su memoria.
        let closer = app.clone();
        tasks.push(tokio::spawn(async move {
            let idle = closer.config.db_idle;
            let mut tick = tokio::time::interval(idle.min(Duration::from_secs(60)));
            loop {
                tick.tick().await;
                closer.store.close_idle(idle);
            }
        }));
    }
    let replayer = app.clone();
    tasks.push(tokio::spawn(async move {
        let mut tick = tokio::time::interval(replayer.config.spool_retry);
        loop {
            tick.tick().await;
            worker::replay_spool(&replayer).await;
        }
    }));
    let running = Running {
        app,
        rx: Mutex::new(Some(rx)),
        worker: Mutex::new(None),
        tasks,
    };
    if running.app.config.start_worker {
        running.spawn_worker();
    }
    Ok(running)
}

impl Running {
    pub fn router(&self) -> Router {
        http::router(self.app.clone())
    }

    pub async fn refresh_keys(&self) -> Result<(), rt_store::Error> {
        self.app.refresh_keys().await
    }

    fn spawn_worker(&self) {
        let rx = self.rx.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(rx) = rx {
            let handle = tokio::spawn(worker::run(self.app.clone(), rx));
            *self.worker.lock().unwrap_or_else(|e| e.into_inner()) = Some(handle);
        }
    }

    /// Apagado ordenado: deja de aceptar ítems, procesa todo lo encolado y espera a que quede guardado.
    pub async fn shutdown(self) {
        self.spawn_worker();
        self.app.queue.close();
        let handle = self.worker.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(h) = handle {
            let _ = h.await;
        }
        for t in &self.tasks {
            t.abort();
        }
    }
}

/// Valor de sí/no de una variable de entorno: `1`, `true`, `yes` u `on` (sin importar mayúsculas) es sí.
pub fn env_flag(value: Option<&str>) -> bool {
    value.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
}

#[cfg(test)]
mod flag_tests {
    #[test]
    fn env_flags_accept_the_usual_spellings() {
        for yes in ["1", "true", "TRUE", "yes", "on", " True "] {
            assert!(super::env_flag(Some(yes)), "{yes}");
        }
        for no in ["0", "false", "no", "off", "", "2"] {
            assert!(!super::env_flag(Some(no)), "{no}");
        }
        assert!(!super::env_flag(None));
    }
}
