//! Operación (PLAN fase 5): `/healthz`, `/readyz`, `/metrics` y el spool que se reintenta solo.

mod common;

use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::{Server, eid, ev_env, event};
use rt_server::Config;

const Q: &str = "?sentry_key=0123456789abcdef0123456789abcdef&sentry_version=7";

async fn get(s: &Server, uri: &str, headers: &[(&str, &str)]) -> common::Resp {
    let mut b = Request::builder().uri(uri);
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    s.send(b.body(Body::empty()).unwrap()).await
}

#[tokio::test]
async fn health_and_readiness() {
    let s = Server::start(Config::default()).await;
    let r = get(&s, "/healthz", &[]).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body, "ok");
    let r = get(&s, "/readyz", &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(r.body.contains("\"database\": \"ok\""), "{}", r.body);
    s.finish().await;
}

#[tokio::test]
async fn metrics_count_ingestion_and_are_private_behind_a_proxy() {
    let mut s = Server::start(Config {
        metrics_token: Some("secreto-de-metricas".into()),
        ..Config::default()
    })
    .await;
    for n in 1..=3 {
        let r = s.post(&format!("/api/1/envelope/{Q}"), &[], ev_env(n)).await;
        assert_eq!(r.status, StatusCode::OK);
    }
    let r = s
        .post(
            "/api/1/envelope/?sentry_key=ffffffffffffffffffffffffffffffff",
            &[],
            ev_env(9),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    s.drain().await;
    // Detrás de nginx (con X-Forwarded-For) hace falta el token.
    let r = get(&s, "/metrics", &[("x-forwarded-for", "203.0.113.9")]).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    let r = get(
        &s,
        "/metrics",
        &[("x-forwarded-for", "203.0.113.9"), ("authorization", "Bearer otro")],
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = get(
        &s,
        "/metrics",
        &[
            ("x-forwarded-for", "203.0.113.9"),
            ("authorization", "Bearer secreto-de-metricas"),
        ],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(
        r.headers["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/plain; version=0.0.4")
    );
    for line in [
        "rt_events_accepted_total 3",
        "rt_events_saved_total 3",
        "rt_requests_rejected_total{status=\"403\"} 1",
        "rt_spool_files 0",
        "rt_queue_items 0",
    ] {
        assert!(r.body.lines().any(|l| l == line), "falta «{line}» en:\n{}", r.body);
    }
    assert!(r.body.contains("\nrt_process_resident_bytes "), "{}", r.body);
    s.finish().await;
}

#[tokio::test]
async fn metrics_without_token_only_answer_direct_local_requests() {
    let s = Server::start(Config::default()).await;
    // Sin token configurado: una petición sin cabeceras de proxy (local, como la de un `curl` en el servidor) sirve.
    assert_eq!(get(&s, "/metrics", &[]).await.status, StatusCode::OK);
    assert_eq!(
        get(&s, "/metrics", &[("x-real-ip", "203.0.113.9")]).await.status,
        StatusCode::NOT_FOUND
    );
    s.finish().await;
}

#[tokio::test]
async fn spooled_batches_are_replayed_soon() {
    let dir = std::env::temp_dir().join(format!("rt-spool-{}", uuid::Uuid::now_v7().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    // Un lote que quedó en disco mientras Postgres no estaba (el formato que escribe el procesador).
    let line = serde_json::json!({
        "kind": "event", "project_id": 1, "organization_id": 1, "received": chrono::Utc::now().timestamp_micros(),
        "event_id": eid(77), "client_ip": null, "payload": event(77),
    });
    std::fs::write(dir.join("0001.jsonl"), line.to_string()).unwrap();
    let s = Server::start(Config {
        spool_dir: dir.clone(),
        spool_retry: Duration::from_millis(200),
        ..Config::default()
    })
    .await;
    let mut saved = 0;
    for _ in 0..50 {
        saved = s.scalar("SELECT count(*) FROM events").await;
        if saved == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(saved, 1, "el lote del spool no se guardó");
    assert_eq!(
        std::fs::read_dir(&dir).unwrap().count(),
        0,
        "el archivo del spool sigue ahí"
    );
    s.finish().await;
    let _ = std::fs::remove_dir_all(dir);
}

/// Base vacía aparte (sin el semáforo del arnés: la prueba ya tiene el suyo).
async fn empty_store() -> (rt_store::Store, String) {
    let db = format!("t_{}", uuid::Uuid::now_v7().simple());
    let (client, conn) = tokio_postgres::connect(&common::admin_url(), tokio_postgres::NoTls)
        .await
        .unwrap();
    tokio::spawn(conn);
    client.batch_execute(&format!("CREATE DATABASE {db}")).await.unwrap();
    let url = format!("{}/{db}", common::admin_url().rsplit_once('/').unwrap().0);
    (rt_store::Store::connect(&url, 2).await.unwrap(), db)
}

async fn drop_db(db: &str) {
    let (client, conn) = tokio_postgres::connect(&common::admin_url(), tokio_postgres::NoTls)
        .await
        .unwrap();
    tokio::spawn(conn);
    client
        .batch_execute(&format!("DROP DATABASE IF EXISTS {db} WITH (FORCE)"))
        .await
        .unwrap();
}

#[tokio::test]
async fn backup_restores_into_an_empty_database_identically() {
    let mut s = Server::start(Config::default()).await;
    for n in 1..=20 {
        let r = s.post(&format!("/api/1/envelope/{Q}"), &[], ev_env(n)).await;
        assert_eq!(r.status, StatusCode::OK);
    }
    s.drain().await;
    let user = s
        .store
        .create_user("a@x.mx", "A", Some("clave-larga-1"), false)
        .await
        .unwrap();
    s.store.enable_totp(user, "JBSWY3DPEHPK3PXP", 1).await.unwrap();
    let rule = s.store.create_alert_rule(1, "nuevas", "new_issue", 0, 0).await.unwrap();
    s.store
        .add_alert_recipient(rule, "webhook", "https://hooks.example.com/h")
        .await
        .unwrap();
    // Texto con saltos de línea, tabuladores y barras: lo que el formato de COPY tiene que escapar.
    s.store
        .exec_text("UPDATE issues SET title = $1 WHERE id = 1", &["a\\b\n\\.\nc\td".into()])
        .await
        .unwrap();
    let mut file = Vec::new();
    let made = s.store.backup(&mut file).await.unwrap();
    assert!(made.tables.iter().any(|(t, n)| t == "events" && *n == 20), "{made}");

    let (target, db) = empty_store().await;
    let restored = target.restore(&mut file.as_slice()).await.unwrap();
    assert_eq!(made.tables, restored.tables);
    assert_eq!(
        s.store.table_fingerprints().await.unwrap(),
        target.table_fingerprints().await.unwrap()
    );
    // Las secuencias siguen después de lo restaurado: un alta nueva no choca.
    target.create_organization("nueva", "Nueva").await.unwrap();
    // Una segunda restauración sobre una base con datos se rechaza.
    let e = target.restore(&mut file.as_slice()).await.unwrap_err().to_string();
    assert!(e.contains("no está vacía"), "{e}");
    drop(target);
    drop_db(&db).await;
    s.finish().await;
}

fn metric(text: &str, name: &str) -> u64 {
    text.lines()
        .find_map(|l| l.strip_prefix(name).and_then(|v| v.trim().parse().ok()))
        .unwrap_or(0)
}

#[tokio::test]
async fn a_key_created_while_running_works_on_the_first_event() {
    let s = Server::start(Config {
        key_refresh: Duration::from_secs(3600),
        ..Config::default()
    })
    .await;
    let key = uuid::Uuid::new_v4();
    s.store.create_key(1, key).await.unwrap();
    let r = s
        .post(
            &format!("/api/1/store/?sentry_key={}&sentry_version=7", key.simple()),
            &[],
            event(1),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    s.finish().await;
}

#[tokio::test]
async fn unknown_keys_do_not_reload_the_keys_on_every_request() {
    let s = Server::start(Config {
        key_refresh: Duration::from_secs(3600),
        ..Config::default()
    })
    .await;
    for n in 0..50 {
        let r = s
            .post(
                &format!(
                    "/api/1/store/?sentry_key={}&sentry_version=7",
                    uuid::Uuid::new_v4().simple()
                ),
                &[],
                event(n),
            )
            .await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    }
    let m = get(&s, "/metrics", &[]).await.body;
    let reloads = metric(&m, "rt_key_reloads_total");
    assert!((1..=2).contains(&reloads), "recargas de llaves: {reloads}\n{m}");
    s.finish().await;
}

/// Cuerpo que manda unos bytes y se queda abierto: una subida lenta que ocupa su parte del presupuesto.
fn slow_body() -> (
    Body,
    tokio::sync::mpsc::Sender<Result<axum::body::Bytes, std::io::Error>>,
) {
    let (tx, rx) = tokio::sync::mpsc::channel(1);
    let stream = futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|c| (c, rx)) });
    (Body::from_stream(stream), tx)
}

#[tokio::test]
async fn concurrent_uploads_wait_for_the_memory_budget() {
    let s = Server::start(Config {
        ingest_memory: 1 << 20,
        ingest_wait: Duration::from_millis(300),
        ..Config::default()
    })
    .await;
    // Una subida lenta que declara 1 MiB ocupa todo el presupuesto.
    let (body, tx) = slow_body();
    tx.send(Ok(axum::body::Bytes::from_static(b"{"))).await.unwrap();
    let req = Request::post(format!("/api/1/store/{Q}"))
        .header("content-length", (1 << 20).to_string())
        .body(body)
        .unwrap();
    let router = s.router.clone();
    let slow = tokio::spawn(async move { tower::ServiceExt::oneshot(router, req).await.unwrap().status() });
    tokio::time::sleep(Duration::from_millis(100)).await;
    // Otra petición no cabe: espera y recibe 429 con Retry-After, sin leer su cuerpo.
    let r = s.post(&format!("/api/1/store/{Q}"), &[], event(1)).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.body);
    assert!(r.headers.contains_key("retry-after"));
    // Al terminar la lenta, se libera.
    drop(tx);
    slow.await.unwrap();
    let r = s.post(&format!("/api/1/store/{Q}"), &[], event(2)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    s.finish().await;
}

#[tokio::test]
async fn readiness_is_not_shown_through_the_proxy() {
    let s = Server::start(Config::default()).await;
    assert_eq!(
        get(&s, "/readyz", &[("x-forwarded-for", "1.2.3.4")]).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(get(&s, "/readyz", &[]).await.status, StatusCode::OK);
    s.finish().await;
}

#[tokio::test]
async fn small_compressed_uploads_are_charged_by_their_size() {
    // Tres subidas lentas comprimidas de 1 KB: antes cada una se cobraba como 5 MB descomprimidos y la cuarta petición
    // recibía 429 con 8 MB de presupuesto (en la carga mixta con 100 conexiones, la mitad de las peticiones).
    let s = Server::start(Config {
        ingest_memory: 8 << 20,
        ingest_wait: Duration::from_millis(300),
        ..Config::default()
    })
    .await;
    let mut held = Vec::new();
    for _ in 0..3 {
        let (body, tx) = slow_body();
        tx.send(Ok(axum::body::Bytes::from_static(b"\x1f"))).await.unwrap();
        let req = Request::post(format!("/api/1/store/{Q}"))
            .header("content-length", "1024")
            .header("content-encoding", "gzip")
            .body(body)
            .unwrap();
        let router = s.router.clone();
        held.push((
            tx,
            tokio::spawn(async move { tower::ServiceExt::oneshot(router, req).await.unwrap().status() }),
        ));
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    let r = s.post(&format!("/api/1/store/{Q}"), &[], event(1)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    for (tx, h) in held {
        drop(tx);
        h.await.unwrap();
    }
    s.finish().await;
}
