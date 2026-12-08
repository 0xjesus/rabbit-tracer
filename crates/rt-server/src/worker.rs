//! Procesador por lotes: saca de la cola hasta `batch_size` ítems o espera `batch_wait`, los prepara y los guarda en
//! una transacción. Si Postgres no responde, el lote va a `spool_dir` y se reintenta después.

use std::sync::Arc;
use std::time::Duration;

use chrono::DateTime;
use serde_json::{Value, json};
use tokio::sync::mpsc::Receiver;
use uuid::Uuid;

use crate::App;
use crate::process::{Incoming, Kind, prepare};

pub async fn run(app: Arc<App>, mut rx: Receiver<Incoming>) {
    let size = app.config.batch_size.max(1);
    let mut buf = Vec::with_capacity(size);
    loop {
        if rx.recv_many(&mut buf, size).await == 0 {
            break;
        }
        let deadline = tokio::time::Instant::now() + app.config.batch_wait;
        while buf.len() < size {
            let room = size - buf.len();
            tokio::select! {
                n = rx.recv_many(&mut buf, room) => if n == 0 { break },
                _ = tokio::time::sleep_until(deadline) => break,
            }
        }
        app.queue.release(buf.iter().map(|i| i.payload.len()).sum());
        let batch = std::mem::replace(&mut buf, Vec::with_capacity(size));
        process(&app, batch).await;
    }
    // Lo que quede de contadores sin lote.
    process(&app, Vec::new()).await;
}

async fn process(app: &App, batch: Vec<Incoming>) {
    let mut events = Vec::with_capacity(batch.len());
    let mut reports = Vec::new();
    for item in &batch {
        if item.kind == Kind::UserReport {
            match crate::process::prepare_user_report(item) {
                Some(r) => reports.push(r),
                None => app.outcomes.add(item.project_id, "user_report", "invalid", "event_id"),
            }
            continue;
        }
        match prepare(item) {
            Ok(e) => events.push(e),
            Err(r) => app.outcomes.add(item.project_id, "error", "invalid", r.0),
        }
    }
    let outcomes = app.outcomes.take();
    if events.is_empty() && outcomes.is_empty() && reports.is_empty() {
        return;
    }
    for attempt in 0..3u64 {
        let saved = match app.store.write_batch(&events, &outcomes).await {
            // Los reportes van después de los eventos, para ligarse a la issue de un evento del mismo lote.
            Ok(_) => app.store.save_user_reports(&reports).await.map(|_| ()),
            Err(e) => Err(e),
        };
        match saved {
            Ok(()) => {
                crate::metrics::add(&app.metrics.saved, events.len() as u64);
                return;
            }
            Err(e) => {
                eprintln!(
                    "rabbit-tracer: no pude guardar un lote de {} eventos (intento {}): {e}",
                    events.len(),
                    attempt + 1
                );
                tokio::time::sleep(Duration::from_millis(500 * (attempt + 1))).await;
            }
        }
    }
    app.outcomes.restore(outcomes);
    crate::metrics::inc(&app.metrics.batches_failed);
    if let Err(e) = spool(app, &batch).await {
        crate::metrics::inc(&app.metrics.lost);
        eprintln!(
            "rabbit-tracer: PERDÍ un lote de {} eventos: no pude guardarlo en el spool: {e}",
            batch.len()
        );
    }
}

fn to_json(i: &Incoming) -> Value {
    json!({
        "kind": match i.kind {
            Kind::Csp => "csp",
            Kind::UserReport => "user_report",
            Kind::Event => "event",
        },
        "project_id": i.project_id,
        "organization_id": i.organization_id,
        "received": i.received.timestamp_micros(),
        "event_id": i.event_id.simple().to_string(),
        "client_ip": i.client_ip,
        "payload": String::from_utf8_lossy(&i.payload),
    })
}

fn from_json(v: &Value) -> Option<Incoming> {
    Some(Incoming {
        kind: match v["kind"].as_str()? {
            "csp" => Kind::Csp,
            "user_report" => Kind::UserReport,
            _ => Kind::Event,
        },
        project_id: v["project_id"].as_i64()?,
        organization_id: v["organization_id"].as_i64()?,
        received: DateTime::from_timestamp_micros(v["received"].as_i64()?)?,
        event_id: Uuid::parse_str(v["event_id"].as_str()?).ok()?,
        client_ip: v["client_ip"].as_str().map(str::to_owned),
        payload: v["payload"].as_str()?.as_bytes().to_vec(),
    })
}

async fn spool(app: &App, batch: &[Incoming]) -> std::io::Result<()> {
    if batch.is_empty() {
        return Ok(());
    }
    tokio::fs::create_dir_all(&app.config.spool_dir).await?;
    let lines: Vec<String> = batch.iter().map(|i| to_json(i).to_string()).collect();
    let name = format!("{}.jsonl", Uuid::now_v7().simple());
    let tmp = app.config.spool_dir.join(format!(".{name}"));
    tokio::fs::write(&tmp, lines.join("\n")).await?;
    tokio::fs::rename(&tmp, app.config.spool_dir.join(name)).await?;
    crate::metrics::inc(&app.metrics.spool_written);
    Ok(())
}

/// Lotes esperando en el spool.
pub fn spool_files(app: &App) -> usize {
    std::fs::read_dir(&app.config.spool_dir)
        .map(|d| {
            d.filter_map(Result::ok)
                .filter(|e| {
                    let n = e.file_name();
                    let n = n.to_string_lossy();
                    n.ends_with(".jsonl") && !n.starts_with('.')
                })
                .count()
        })
        .unwrap_or(0)
}

/// Reprocesa los lotes que quedaron en el spool. Un archivo se borra solo si su lote quedó guardado.
pub async fn replay_spool(app: &App) {
    let Ok(mut dir) = tokio::fs::read_dir(&app.config.spool_dir).await else {
        return;
    };
    let mut files = Vec::new();
    while let Ok(Some(entry)) = dir.next_entry().await {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.ends_with(".jsonl") && !name.starts_with('.') {
            files.push(entry.path());
        }
    }
    files.sort();
    for path in files {
        let Ok(text) = tokio::fs::read_to_string(&path).await else {
            continue;
        };
        let batch: Vec<Incoming> = text
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .filter_map(|v| from_json(&v))
            .collect();
        let events: Vec<_> = batch.iter().filter_map(|i| prepare(i).ok()).collect();
        let reports: Vec<_> = batch
            .iter()
            .filter(|i| i.kind == Kind::UserReport)
            .filter_map(crate::process::prepare_user_report)
            .collect();
        let saved = match app.store.write_batch(&events, &[]).await {
            Ok(_) => app.store.save_user_reports(&reports).await.map(|_| ()),
            Err(e) => Err(e),
        };
        match saved {
            Ok(()) => {
                let _ = tokio::fs::remove_file(&path).await;
                crate::metrics::add(&app.metrics.saved, events.len() as u64);
                crate::metrics::inc(&app.metrics.spool_replayed);
            }
            Err(e) => {
                eprintln!("rabbit-tracer: el spool sigue pendiente ({e})");
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spool_round_trip() {
        let i = Incoming {
            kind: Kind::Csp,
            project_id: 3,
            organization_id: 2,
            received: DateTime::from_timestamp_micros(1_796_605_323_123_456).unwrap(),
            payload: "{\"a\":\"ñ\"}".as_bytes().to_vec(),
            event_id: Uuid::from_u128(9),
            client_ip: Some("8.8.8.0".into()),
        };
        let back = from_json(&serde_json::from_str(&to_json(&i).to_string()).unwrap()).unwrap();
        assert_eq!(
            (
                back.kind,
                back.project_id,
                back.organization_id,
                back.received,
                back.event_id,
                back.client_ip,
                back.payload
            ),
            (
                i.kind,
                i.project_id,
                i.organization_id,
                i.received,
                i.event_id,
                i.client_ip,
                i.payload
            )
        );
    }
}
