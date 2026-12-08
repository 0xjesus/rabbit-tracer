//! Modo espejo (`RT_MIRROR_UPSTREAM`, etapa E2 del corte): cada petición de ingesta se reenvía tal cual a otro servidor
//! (el GlitchTip de siempre) en segundo plano. La respuesta al SDK nunca espera al espejo; si la cola del espejo se llena
//! se descarta y se cuenta.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use axum::body::Bytes;
use axum::http::{HeaderMap, Method};
use tokio::sync::{Semaphore, mpsc};

/// Cabeceras que se copian: las que usan los SDK y GlitchTip para autenticar y leer el cuerpo.
const FORWARD: &[&str] = &[
    "content-type",
    "content-encoding",
    "x-sentry-auth",
    "authorization",
    "user-agent",
    "x-forwarded-for",
    "x-real-ip",
];
const MAX_ITEMS: usize = 10_000;
const MAX_BYTES: usize = 64 << 20;
const IN_FLIGHT: usize = 16;
const TIMEOUT: Duration = Duration::from_secs(10);

struct Job {
    method: Method,
    path: String,
    headers: Vec<(String, Vec<u8>)>,
    body: Bytes,
}

#[derive(Default)]
pub struct Counters {
    pub sent: AtomicU64,
    pub failed: AtomicU64,
    pub dropped: AtomicU64,
}

pub struct Mirror {
    tx: mpsc::Sender<Job>,
    bytes: Arc<AtomicUsize>,
    pub counters: Arc<Counters>,
}

impl Mirror {
    /// Arranca el despachador. `upstream` es la URL base, sin barra final (`http://127.0.0.1:8000`).
    pub fn start(upstream: &str) -> Mirror {
        let client = crate::http_client::client(TIMEOUT);
        let upstream = upstream.trim_end_matches('/').to_string();
        let (tx, mut rx) = mpsc::channel::<Job>(MAX_ITEMS);
        let bytes = Arc::new(AtomicUsize::new(0));
        let counters = Arc::new(Counters::default());
        let (b, c) = (bytes.clone(), counters.clone());
        tokio::spawn(async move {
            let slots = Arc::new(Semaphore::new(IN_FLIGHT));
            while let Some(job) = rx.recv().await {
                let Ok(permit) = slots.clone().acquire_owned().await else {
                    break;
                };
                let (client, url, b, c) = (client.clone(), format!("{upstream}{}", job.path), b.clone(), c.clone());
                tokio::spawn(async move {
                    let size = job.body.len();
                    let mut req = client.request(job.method, url).body(job.body);
                    for (k, v) in &job.headers {
                        req = req.header(k.as_str(), v.as_slice());
                    }
                    let ok = matches!(req.send().await, Ok(r) if !r.status().is_server_error());
                    c.sent.fetch_add(1, Ordering::Relaxed);
                    if !ok {
                        c.failed.fetch_add(1, Ordering::Relaxed);
                    }
                    b.fetch_sub(size, Ordering::AcqRel);
                    drop(permit);
                });
            }
        });
        Mirror { tx, bytes, counters }
    }

    /// Encola una copia de la petición. Nunca bloquea.
    pub fn send(&self, method: &Method, path: &str, headers: &HeaderMap, peer: Option<std::net::IpAddr>, body: Bytes) {
        let size = body.len();
        if self.bytes.fetch_add(size, Ordering::AcqRel) + size > MAX_BYTES {
            self.bytes.fetch_sub(size, Ordering::AcqRel);
            self.counters.dropped.fetch_add(1, Ordering::Relaxed);
            return;
        }
        let mut copied: Vec<(String, Vec<u8>)> = FORWARD
            .iter()
            .filter_map(|k| headers.get(*k).map(|v| (k.to_string(), v.as_bytes().to_vec())))
            .collect();
        if !headers.contains_key("x-forwarded-for")
            && let Some(ip) = peer
        {
            copied.push(("x-forwarded-for".into(), ip.to_string().into_bytes()));
        }
        let job = Job {
            method: method.clone(),
            path: path.to_string(),
            headers: copied,
            body,
        };
        if self.tx.try_send(job).is_err() {
            self.bytes.fetch_sub(size, Ordering::AcqRel);
            self.counters.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
}
