//! Conexiones a Postgres: las que abre un pico se cierran solas cuando dejan de usarse, y la ingesta sigue igual.

mod common;

use std::time::Duration;

use axum::http::StatusCode;
use common::{Server, ev_env};
use rt_server::Config;

const Q: &str = "?sentry_key=0123456789abcdef0123456789abcdef&sentry_version=7";

#[tokio::test]
async fn connections_opened_by_a_peak_are_closed_and_ingestion_goes_on() {
    let mut s = Server::start(Config {
        db_idle: Duration::from_millis(300),
        ..Config::default()
    })
    .await;
    // Un pico: cuatro consultas a la vez (el pool de las pruebas es de 4).
    {
        let mut held = Vec::new();
        for _ in 0..4 {
            held.push(s.store.pool().get().await.unwrap());
        }
    }
    assert_eq!(s.store.pool().status().size, 4);
    let mut open = 4;
    for _ in 0..50 {
        open = s.store.pool().status().size;
        if open <= 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(open <= 1, "siguen abiertas {open} conexiones sin uso");
    for n in 1..=3 {
        let r = s.post(&format!("/api/1/envelope/{Q}"), &[], ev_env(n)).await;
        assert_eq!(r.status, StatusCode::OK);
    }
    s.drain().await;
    assert_eq!(s.scalar("SELECT count(*) FROM events").await, 3);
    s.finish().await;
}

#[tokio::test]
async fn with_zero_idle_time_connections_stay_open() {
    let s = Server::start(Config {
        db_idle: Duration::ZERO,
        ..Config::default()
    })
    .await;
    {
        let mut held = Vec::new();
        for _ in 0..4 {
            held.push(s.store.pool().get().await.unwrap());
        }
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(s.store.pool().status().size, 4);
    s.finish().await;
}

#[tokio::test]
async fn an_idle_server_settles_on_one_connection() {
    // Sondeo de alertas y refresco de llaves muy seguidos: si coincidieran, la segunda conexión nunca quedaría sin uso.
    let s = Server::start(Config {
        db_idle: Duration::from_secs(1),
        alerts_poll: Duration::from_millis(200),
        key_refresh: Duration::from_millis(400),
        ..Config::default()
    })
    .await;
    {
        let mut held = Vec::new();
        for _ in 0..4 {
            held.push(s.store.pool().get().await.unwrap());
        }
    }
    // Dos segundos seguidos con una sola conexión: diez sondeos de alertas y cinco refrescos de llaves.
    let mut calm = 0;
    for _ in 0..200 {
        calm = if s.store.pool().status().size == 1 { calm + 1 } else { 0 };
        if calm == 20 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(calm, 20, "el servidor en reposo no se queda con una sola conexión");
    s.finish().await;
}
