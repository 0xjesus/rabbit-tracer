//! Ejecución de una carga: envío con concurrencia o a ritmo fijo, muestreo de contenedores y resumen.

use crate::load::{Kind, Req};
use crate::stats::percentile;
use serde::Serialize;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Cómo se reparten los envíos en el tiempo.
#[derive(Clone, Debug)]
pub enum Pace {
    /// Tan rápido como se pueda con `n` peticiones en vuelo.
    Concurrent(usize),
    /// Cada petición sale en su instante (segundos desde el inicio), con hasta `max_in_flight` en vuelo.
    Schedule { at: Vec<f64>, max_in_flight: usize },
}

/// Resultado de una petición.
#[derive(Clone, Debug)]
pub struct Outcome {
    pub kind: Kind,
    /// `None` si falló la conexión.
    pub status: Option<u16>,
    pub latency_us: u64,
}

/// Resumen de los envíos.
#[derive(Clone, Debug, Default, Serialize)]
pub struct SendSummary {
    pub requests: usize,
    pub send_seconds: f64,
    pub rps: f64,
    /// Estado HTTP (o "error") → cuántas.
    pub statuses: BTreeMap<String, usize>,
    /// Eventos (error, transacción, log) con respuesta 2xx.
    pub accepted_events: usize,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub p99_ms: f64,
    pub max_ms: f64,
}

/// Resume los resultados de un envío que duró `send_seconds`.
pub fn summarize(outcomes: &[Outcome], send_seconds: f64) -> SendSummary {
    let mut statuses = BTreeMap::new();
    for o in outcomes {
        let key = o.status.map_or_else(|| "error".to_string(), |s| s.to_string());
        *statuses.entry(key).or_insert(0) += 1;
    }
    let accepted_events = outcomes
        .iter()
        .filter(|o| o.kind.is_event() && o.status.is_some_and(|s| (200..300).contains(&s)))
        .count();
    let mut lat: Vec<u64> = outcomes.iter().map(|o| o.latency_us).collect();
    lat.sort_unstable();
    let ms = |p: f64| percentile(&lat, p).unwrap_or(0) as f64 / 1000.0;
    SendSummary {
        requests: outcomes.len(),
        send_seconds,
        rps: if send_seconds > 0.0 {
            outcomes.len() as f64 / send_seconds
        } else {
            0.0
        },
        statuses,
        accepted_events,
        p50_ms: ms(50.0),
        p95_ms: ms(95.0),
        p99_ms: ms(99.0),
        max_ms: ms(100.0),
    }
}

/// ¿Quedó ocioso el servidor? `cpu_usec` son lecturas acumuladas de CPU tomadas cada `poll`; ocioso es
/// que las últimas `quiet_polls` diferencias estén por debajo de `idle_usec`.
pub fn is_drained(cpu_usec: &[u64], idle_usec: u64, quiet_polls: usize) -> bool {
    if cpu_usec.len() < quiet_polls + 1 {
        return false;
    }
    cpu_usec[cpu_usec.len() - quiet_polls - 1..]
        .windows(2)
        .all(|w| w[1].saturating_sub(w[0]) < idle_usec)
}

/// Manda las peticiones a `base` (por ejemplo `http://127.0.0.1:7289`) y devuelve cada resultado.
pub async fn send_all(base: &str, reqs: Arc<Vec<Req>>, pace: Pace) -> (Vec<Outcome>, f64) {
    let in_flight = match &pace {
        Pace::Concurrent(n) => *n,
        Pace::Schedule { max_in_flight, .. } => *max_in_flight,
    };
    let client = crate::http_client()
        .pool_max_idle_per_host(in_flight)
        .timeout(Duration::from_secs(60))
        .build()
        .expect("cliente http");
    let sem = Arc::new(tokio::sync::Semaphore::new(in_flight));
    let base: Arc<str> = Arc::from(base);
    let started = Instant::now();
    let mut tasks = tokio::task::JoinSet::new();
    for i in 0..reqs.len() {
        if let Pace::Schedule { at, .. } = &pace {
            let due = started + Duration::from_secs_f64(at[i]);
            tokio::time::sleep_until(due.into()).await;
        }
        let permit = sem.clone().acquire_owned().await.expect("semáforo");
        let (client, base, reqs) = (client.clone(), base.clone(), reqs.clone());
        tasks.spawn(async move {
            let r = &reqs[i];
            let mut rb = client.post(format!("{base}{}", r.path)).body(r.body.clone());
            for (k, v) in &r.headers {
                rb = rb.header(k, v);
            }
            let t0 = Instant::now();
            let status = match rb.send().await {
                Ok(resp) => {
                    let s = resp.status().as_u16();
                    let _ = resp.bytes().await;
                    Some(s)
                }
                Err(_) => None,
            };
            drop(permit);
            Outcome {
                kind: r.kind,
                status,
                latency_us: t0.elapsed().as_micros() as u64,
            }
        });
    }
    let mut out = Vec::with_capacity(reqs.len());
    while let Some(o) = tasks.join_next().await {
        out.push(o.expect("tarea de envío"));
    }
    (out, started.elapsed().as_secs_f64())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::load::Kind;

    fn o(kind: Kind, status: Option<u16>, ms: u64) -> Outcome {
        Outcome {
            kind,
            status,
            latency_us: ms * 1000,
        }
    }

    #[test]
    fn summary_counts_statuses_and_accepted_events() {
        let out = vec![
            o(Kind::Error, Some(200), 1),
            o(Kind::Log, Some(200), 2),
            o(Kind::Ignored, Some(200), 3),
            o(Kind::Error, Some(429), 4),
            o(Kind::Junk, Some(403), 5),
            o(Kind::Error, None, 6),
        ];
        let s = summarize(&out, 2.0);
        assert_eq!(s.requests, 6);
        assert_eq!(s.rps, 3.0);
        assert_eq!(s.accepted_events, 2);
        assert_eq!(s.statuses.get("200"), Some(&3));
        assert_eq!(s.statuses.get("429"), Some(&1));
        assert_eq!(s.statuses.get("error"), Some(&1));
        assert_eq!(s.p50_ms, 3.0);
        assert_eq!(s.max_ms, 6.0);
    }

    #[test]
    fn drained_after_quiet_polls() {
        // Diferencias: 500k, 400k, 10k, 10k, 10k.
        let busy_then_quiet = [0, 500_000, 900_000, 910_000, 920_000, 930_000];
        assert!(is_drained(&busy_then_quiet, 50_000, 3));
        assert!(!is_drained(&busy_then_quiet[..5], 50_000, 3));
        assert!(!is_drained(&[0, 10_000], 50_000, 3));
    }

    async fn test_server() -> String {
        use axum::{Router, http::StatusCode, routing::post};
        let app = Router::new()
            .route("/ok", post(|| async { (StatusCode::OK, "{}") }))
            .route("/deny", post(|| async { (StatusCode::FORBIDDEN, "{}") }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{addr}")
    }

    fn req(path: &str) -> Req {
        Req {
            kind: Kind::Error,
            path: path.into(),
            headers: vec![],
            body: b"{}".to_vec(),
        }
    }

    #[tokio::test]
    async fn sends_everything_concurrently() {
        let base = test_server().await;
        let reqs: Vec<Req> = (0..50).map(|i| req(if i % 5 == 0 { "/deny" } else { "/ok" })).collect();
        let (out, secs) = send_all(&base, Arc::new(reqs), Pace::Concurrent(8)).await;
        assert_eq!(out.len(), 50);
        assert_eq!(out.iter().filter(|o| o.status == Some(200)).count(), 40);
        assert_eq!(out.iter().filter(|o| o.status == Some(403)).count(), 10);
        assert!(secs > 0.0);
    }

    #[tokio::test]
    async fn schedule_respects_arrival_times() {
        let base = test_server().await;
        let reqs: Vec<Req> = (0..3).map(|_| req("/ok")).collect();
        let started = Instant::now();
        let (out, _) = send_all(
            &base,
            Arc::new(reqs),
            Pace::Schedule {
                at: vec![0.0, 0.2, 0.4],
                max_in_flight: 4,
            },
        )
        .await;
        assert_eq!(out.len(), 3);
        assert!(started.elapsed() >= Duration::from_millis(400));
    }
}
