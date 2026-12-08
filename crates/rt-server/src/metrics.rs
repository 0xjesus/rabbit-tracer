//! Contadores del proceso en formato de texto de Prometheus (`/metrics`).

use std::collections::BTreeMap;
use std::fmt::Write;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

#[derive(Default)]
pub struct Metrics {
    /// Eventos guardados en Postgres (por lote o desde el spool).
    pub saved: AtomicU64,
    /// Lotes que no se pudieron guardar tras los reintentos.
    pub batches_failed: AtomicU64,
    /// Lotes escritos al spool y lotes del spool ya guardados.
    pub spool_written: AtomicU64,
    pub spool_replayed: AtomicU64,
    /// Lotes perdidos: ni Postgres ni el disco los aceptaron.
    pub lost: AtomicU64,
    /// Entregas de alertas: hechas, fallidas (se reintentan) y abandonadas.
    pub alerts_delivered: AtomicU64,
    pub alerts_failed: AtomicU64,
    pub alerts_abandoned: AtomicU64,
    /// Recargas de las llaves de los DSN (periódicas y por llave desconocida).
    pub key_reloads: AtomicU64,
    /// Respuestas de ingesta con error, por status.
    rejected: Mutex<BTreeMap<u16, u64>>,
    started: std::sync::OnceLock<std::time::Instant>,
}

pub fn inc(c: &AtomicU64) {
    c.fetch_add(1, Relaxed);
}

pub fn add(c: &AtomicU64, n: u64) {
    c.fetch_add(n, Relaxed);
}

/// Lo que se lee de otras partes al momento de pedir `/metrics`.
pub struct Gauges {
    /// Eventos (y reportes CSP) que entraron a la cola: los que se respondieron con 200.
    pub accepted: u64,
    pub queue_items: usize,
    pub queue_bytes: usize,
    pub spool_files: usize,
    /// Peticiones del espejo reenviadas, fallidas (error o status ≥ 500) y descartadas por cola llena.
    pub mirror: (u64, u64, u64),
}

impl Metrics {
    pub fn start(&self) {
        let _ = self.started.set(std::time::Instant::now());
    }

    pub fn rejected(&self, status: u16) {
        *self
            .rejected
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(status)
            .or_default() += 1;
    }

    pub fn render(&self, g: &Gauges) -> String {
        let mut out = String::new();
        let mut counter = |name: &str, help: &str, v: u64| {
            let _ = writeln!(out, "# HELP {name} {help}\n# TYPE {name} counter\n{name} {v}");
        };
        counter("rt_events_accepted_total", "Eventos aceptados en la cola.", g.accepted);
        counter(
            "rt_events_saved_total",
            "Eventos guardados en Postgres.",
            self.saved.load(Relaxed),
        );
        counter(
            "rt_batches_failed_total",
            "Lotes que Postgres no aceptó tras los reintentos.",
            self.batches_failed.load(Relaxed),
        );
        counter(
            "rt_spool_written_total",
            "Lotes escritos al spool.",
            self.spool_written.load(Relaxed),
        );
        counter(
            "rt_spool_replayed_total",
            "Lotes del spool ya guardados.",
            self.spool_replayed.load(Relaxed),
        );
        counter(
            "rt_batches_lost_total",
            "Lotes que no se pudieron guardar ni en Postgres ni en disco.",
            self.lost.load(Relaxed),
        );
        counter("rt_mirror_sent_total", "Peticiones reenviadas al espejo.", g.mirror.0);
        counter(
            "rt_mirror_failed_total",
            "Peticiones al espejo con error o status 5xx.",
            g.mirror.1,
        );
        counter(
            "rt_mirror_dropped_total",
            "Peticiones al espejo descartadas por cola llena.",
            g.mirror.2,
        );
        counter(
            "rt_alerts_delivered_total",
            "Alertas entregadas.",
            self.alerts_delivered.load(Relaxed),
        );
        counter(
            "rt_alerts_failed_total",
            "Intentos de entrega de alertas fallidos.",
            self.alerts_failed.load(Relaxed),
        );
        counter(
            "rt_alerts_abandoned_total",
            "Alertas abandonadas tras agotar los reintentos.",
            self.alerts_abandoned.load(Relaxed),
        );
        counter(
            "rt_key_reloads_total",
            "Recargas de las llaves de los DSN.",
            self.key_reloads.load(Relaxed),
        );
        let _ = writeln!(
            out,
            "# HELP rt_requests_rejected_total Respuestas de ingesta con error, por status.\n# TYPE rt_requests_rejected_total counter"
        );
        for (status, n) in self.rejected.lock().unwrap_or_else(|e| e.into_inner()).iter() {
            let _ = writeln!(out, "rt_requests_rejected_total{{status=\"{status}\"}} {n}");
        }
        let mut gauge = |name: &str, help: &str, v: u64| {
            let _ = writeln!(out, "# HELP {name} {help}\n# TYPE {name} gauge\n{name} {v}");
        };
        gauge("rt_queue_items", "Ítems en la cola de ingesta.", g.queue_items as u64);
        gauge("rt_queue_bytes", "Bytes en la cola de ingesta.", g.queue_bytes as u64);
        gauge("rt_spool_files", "Lotes esperando en el spool.", g.spool_files as u64);
        gauge(
            "rt_process_resident_bytes",
            "Memoria residente del proceso.",
            resident_bytes(),
        );
        gauge(
            "rt_uptime_seconds",
            "Segundos desde el arranque.",
            self.started.get().map(|s| s.elapsed().as_secs()).unwrap_or(0),
        );
        out
    }
}

/// RSS en bytes, de `/proc/self/statm` (0 fuera de Linux).
pub fn resident_bytes() -> u64 {
    std::fs::read_to_string("/proc/self/statm")
        .ok()
        .and_then(|s| s.split_whitespace().nth(1).and_then(|p| p.parse::<u64>().ok()))
        .map(|pages| pages * 4096)
        .unwrap_or(0)
}
