//! Modo espejo (PLAN fase 5, etapa E2 del corte): cada petición de ingesta se reenvía a GlitchTip sin esperar su
//! respuesta; si el espejo falla, rabbit-tracer responde igual y cuenta el fallo.

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Bytes;
use axum::http::{HeaderMap, StatusCode, Uri};
use common::{Server, ev_env};
use rt_server::Config;

const Q: &str = "?sentry_key=0123456789abcdef0123456789abcdef&sentry_version=7";

type Seen = Arc<Mutex<Vec<(String, HeaderMap, Bytes)>>>;

/// Un GlitchTip de mentira que guarda lo que recibe y contesta `status`.
async fn upstream(status: StatusCode) -> (String, Seen) {
    let seen: Seen = Arc::default();
    let s = seen.clone();
    let app = axum::Router::new().fallback(move |uri: Uri, headers: HeaderMap, body: Bytes| {
        let s = s.clone();
        async move {
            s.lock().unwrap().push((uri.to_string(), headers, body));
            (status, "{}")
        }
    });
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    (format!("http://{addr}"), seen)
}

async fn metric(s: &Server, name: &str) -> u64 {
    let r = s
        .send(
            axum::http::Request::get("/metrics")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await;
    r.body
        .lines()
        .find_map(|l| l.strip_prefix(&format!("{name} ")))
        .unwrap_or_else(|| panic!("falta {name}"))
        .parse()
        .unwrap()
}

async fn wait_for(s: &Server, name: &str, want: u64) -> u64 {
    let mut got = 0;
    for _ in 0..100 {
        got = metric(s, name).await;
        if got >= want {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    got
}

#[tokio::test]
async fn requests_are_forwarded_as_they_came() {
    let (url, seen) = upstream(StatusCode::OK).await;
    let s = Server::start(Config {
        mirror_upstream: Some(url),
        ..Config::default()
    })
    .await;
    let body = ev_env(1);
    let r = s
        .post(
            &format!("/api/1/envelope/{Q}"),
            &[
                ("content-type", "application/x-sentry-envelope"),
                ("user-agent", "sentry.javascript.node/10.1.0"),
            ],
            body.clone(),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    // Lo que rabbit-tracer rechaza también se reenvía: GlitchTip decide por su cuenta.
    let r = s
        .post(
            "/api/1/store/?sentry_key=ffffffffffffffffffffffffffffffff",
            &[("x-sentry-auth", "Sentry sentry_key=ffffffffffffffffffffffffffffffff")],
            "{}",
        )
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(wait_for(&s, "rt_mirror_sent_total", 2).await, 2);
    let seen = seen.lock().unwrap().clone();
    let (uri, headers, got) = &seen.iter().find(|x| x.0.contains("envelope")).unwrap();
    assert_eq!(uri, &format!("/api/1/envelope/{Q}"));
    assert_eq!(got, body.as_bytes());
    assert_eq!(headers["content-type"], "application/x-sentry-envelope");
    assert_eq!(headers["user-agent"], "sentry.javascript.node/10.1.0");
    let (_, headers, _) = &seen.iter().find(|x| x.0.contains("store")).unwrap();
    assert_eq!(
        headers["x-sentry-auth"],
        "Sentry sentry_key=ffffffffffffffffffffffffffffffff"
    );
    assert_eq!(metric(&s, "rt_mirror_failed_total").await, 0);
    s.finish().await;
}

#[tokio::test]
async fn a_failing_mirror_does_not_affect_ingestion() {
    // Un puerto donde no escucha nadie, y otro que contesta 502.
    let dead = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        format!("http://{}", l.local_addr().unwrap())
    };
    for upstream_url in [dead, upstream(StatusCode::BAD_GATEWAY).await.0] {
        let mut s = Server::start(Config {
            mirror_upstream: Some(upstream_url),
            ..Config::default()
        })
        .await;
        for n in 1..=5 {
            let r = s.post(&format!("/api/1/envelope/{Q}"), &[], ev_env(n)).await;
            assert_eq!(r.status, StatusCode::OK);
        }
        assert_eq!(wait_for(&s, "rt_mirror_failed_total", 5).await, 5);
        s.drain().await;
        assert_eq!(s.scalar("SELECT count(*) FROM events").await, 5);
        s.finish().await;
    }
}
