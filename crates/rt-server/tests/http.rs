//! Respuestas de la ingesta, iguales a GlitchTip 6.2.6 salvo las divergencias de PLAN 3.13.

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::{KEY, Server, eid, envelope, ev_env, event};
use rt_server::Config;

const Q: &str = "?sentry_key=0123456789abcdef0123456789abcdef&sentry_version=7";

fn ct(r: &common::Resp) -> &str {
    r.headers.get("content-type").map(|v| v.to_str().unwrap()).unwrap_or("")
}

#[tokio::test]
async fn envelope_event_is_answered_and_stored() {
    let mut s = Server::start(Config::default()).await;
    let r = s.post(&format!("/api/1/envelope/{Q}"), &[], ev_env(1)).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(ct(&r), "application/json");
    assert_eq!(r.body, format!(r#"{{"id": "{}"}}"#, eid(1)));
    let r = s
        .post(
            &format!("/api/1/envelope/{Q}"),
            &[],
            envelope("{}", &[(r#"{"type":"event"}"#, &event(2))]),
        )
        .await;
    assert_eq!(r.body, "{}");
    s.drain().await;
    assert_eq!(s.scalar("SELECT count(*) FROM events").await, 2);
    assert_eq!(
        s.scalar("SELECT count(*) FROM issues WHERE title LIKE 'ProbeError: probe %'")
            .await,
        2
    );
    s.finish().await;
}

#[tokio::test]
async fn envelope_auth_errors() {
    let s = Server::start(Config::default()).await;
    let cases = [
        (
            "/api/1/envelope/".to_string(),
            StatusCode::FORBIDDEN,
            r#"{"detail": "Denied"}"#,
        ),
        (
            "/api/1/envelope/?sentry_key=ffffffffffffffffffffffffffffffff".into(),
            StatusCode::FORBIDDEN,
            r#"{"detail": "Denied"}"#,
        ),
        (
            "/api/1/envelope/?sentry_key=nothex".into(),
            StatusCode::FORBIDDEN,
            r#"{"detail": "Invalid DSN"}"#,
        ),
        (
            format!("/api/999/envelope/{Q}"),
            StatusCode::FORBIDDEN,
            r#"{"detail": "Denied"}"#,
        ),
    ];
    for (uri, status, body) in cases {
        let r = s.post(&uri, &[], ev_env(3)).await;
        assert_eq!(
            (r.status, r.body.as_str(), ct(&r)),
            (status, body, "application/json"),
            "{uri}"
        );
    }
    let r = s
        .post(
            "/api/1/envelope/",
            &[("X-Sentry-Auth", &format!("Sentry sentry_key={KEY}, sentry_version=7"))],
            ev_env(4),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    s.finish().await;
}

#[tokio::test]
async fn divergences_dsn_in_header_no_trailing_slash_unknown_item() {
    let mut s = Server::start(Config::default()).await;
    let dsn = envelope(
        &format!(r#"{{"event_id":"{}","dsn":"http://{KEY}@localhost/1"}}"#, eid(10)),
        &[(r#"{"type":"event"}"#, &event(10))],
    );
    assert_eq!(s.post("/api/1/envelope/", &[], dsn).await.status, StatusCode::OK);
    assert_eq!(
        s.post(&format!("/api/1/envelope{Q}"), &[], ev_env(11)).await.status,
        StatusCode::OK
    );
    let unknown = envelope(
        &format!(r#"{{"event_id":"{}"}}"#, eid(12)),
        &[
            (r#"{"type":"quantum_report"}"#, r#"{"x":1}"#),
            (r#"{"type":"event"}"#, &event(12)),
        ],
    );
    assert_eq!(
        s.post(&format!("/api/1/envelope/{Q}"), &[], unknown).await.status,
        StatusCode::OK
    );
    s.drain().await;
    assert_eq!(s.scalar("SELECT count(*) FROM events").await, 3);
    assert_eq!(
        s.scalar("SELECT coalesce(sum(count), 0)::bigint FROM stats_hourly WHERE outcome = 'dropped'")
            .await,
        1
    );
    s.finish().await;
}

#[tokio::test]
async fn envelope_bad_bodies() {
    let s = Server::start(Config::default()).await;
    let uri = format!("/api/1/envelope/{Q}");
    let r = s.post(&uri, &[], "").await;
    assert_eq!(
        (r.status, r.body.as_str()),
        (StatusCode::BAD_REQUEST, r#"{"detail": "Invalid envelope header"}"#)
    );
    let r = s.post(&uri, &[("Content-Encoding", "gzip")], "not gzip at all").await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let big = envelope(
        &format!(r#"{{"event_id":"{}"}}"#, eid(5)),
        &[(
            r#"{"type":"event"}"#,
            &format!(r#"{{"message":"{}"}}"#, "x".repeat(6 << 20)),
        )],
    );
    let r = s.post(&uri, &[], big).await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(
        (ct(&r), r.body.as_str()),
        (
            "text/html; charset=utf-8",
            "decompressed envelope exceeded the configured size limit"
        )
    );
    let r = s
        .post(&uri, &[], "{\"event_id\":\"nope\"}\n{\"type\":\"session\"}\n{}\n")
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = s.send(Request::get(&uri).body(Body::empty()).unwrap()).await;
    assert_eq!(
        (r.status, r.body.as_str()),
        (StatusCode::METHOD_NOT_ALLOWED, r#"{"detail": "Method not allowed"}"#)
    );
    s.finish().await;
}

#[tokio::test]
async fn cors_preflight_and_origin() {
    let s = Server::start(Config::default()).await;
    let r = s
        .send(
            Request::builder()
                .method("OPTIONS")
                .uri("/api/1/envelope/")
                .header("Origin", "http://ejemplo.localhost")
                .header("Access-Control-Request-Method", "POST")
                .header("Access-Control-Request-Headers", "content-type")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.headers["access-control-allow-origin"], "*");
    assert_eq!(
        r.headers["access-control-allow-methods"],
        "DELETE, GET, OPTIONS, PATCH, POST, PUT"
    );
    assert_eq!(
        r.headers["access-control-allow-headers"],
        "accept, authorization, content-type, user-agent, x-csrftoken, x-requested-with, x-sentry-auth, baggage, sentry-trace"
    );
    assert_eq!(r.headers["access-control-max-age"], "86400");
    let r = s
        .post(
            &format!("/api/1/envelope/{Q}"),
            &[("Origin", "http://ejemplo.localhost")],
            ev_env(20),
        )
        .await;
    assert_eq!(r.headers["access-control-allow-origin"], "*");
    let r = s
        .post(
            "/api/1/envelope/",
            &[("Origin", "http://ejemplo.localhost")],
            ev_env(21),
        )
        .await;
    assert_eq!(
        (r.status, &r.headers["access-control-allow-origin"]),
        (StatusCode::FORBIDDEN, &"*".parse().unwrap())
    );
    let r = s.post(&format!("/api/1/envelope/{Q}"), &[], ev_env(22)).await;
    assert!(r.headers.get("access-control-allow-origin").is_none());
    s.finish().await;
}

#[tokio::test]
async fn store_endpoint() {
    let mut s = Server::start(Config::default()).await;
    let auth = format!("Sentry sentry_version=7, sentry_key={KEY}, sentry_client=probe/1.0");
    let h = [("X-Sentry-Auth", auth.as_str())];
    let r = s.post("/api/1/store/", &h, event(30)).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(ct(&r), "application/json; charset=utf-8");
    let body: serde_json::Value = serde_json::from_str(&r.body).unwrap();
    assert_eq!(body, serde_json::json!({"id": eid(30), "event_id": eid(30)}));
    let r = s.post("/api/1/store/", &h, event(30)).await;
    assert_eq!(
        (r.status, r.body.as_str()),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            r#"{"detail": [{"message": "Duplicate event id"}]}"#
        )
    );
    let r = s.post("/api/1/store", &h, event(31)).await;
    assert_eq!(r.status, StatusCode::OK, "sin barra final también");
    let cases = [
        (
            "",
            StatusCode::UNPROCESSABLE_ENTITY,
            r#"{"detail": [{"loc": ["body", "payload"], "msg": "Field required", "type": "missing"}]}"#,
        ),
        (
            "{not json",
            StatusCode::BAD_REQUEST,
            r#"{"detail": "Cannot parse request body"}"#,
        ),
        (
            "[1,2]",
            StatusCode::UNPROCESSABLE_ENTITY,
            r#"{"detail": [{"loc": ["body", "payload", "event_id"], "msg": "Field required", "type": "missing"}]}"#,
        ),
    ];
    for (body, status, want) in cases {
        let r = s.post("/api/1/store/", &h, body).await;
        assert_eq!((r.status, r.body.as_str()), (status, want), "{body}");
    }
    let r = s.post("/api/1/store/", &[], event(32)).await;
    assert_eq!(
        (r.status, r.body.as_str()),
        (
            StatusCode::UNAUTHORIZED,
            r#"{"detail": "Unable to find authentication information"}"#
        )
    );
    let r = s
        .post(
            "/api/1/store/",
            &[("X-Sentry-Auth", "Sentry sentry_key=nothex")],
            event(33),
        )
        .await;
    assert_eq!(
        (r.status, r.body.as_str()),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            r#"{"detail": [{"message": "dsn key badly formed hexadecimal UUID string"}]}"#
        )
    );
    let r = s.post("/api/999/store/", &h, event(34)).await;
    assert_eq!(
        (r.status, r.body.as_str()),
        (StatusCode::UNAUTHORIZED, r#"{"detail": "Invalid DSN"}"#)
    );
    let r = s
        .send(Request::get(format!("/api/1/store/{Q}")).body(Body::empty()).unwrap())
        .await;
    assert_eq!(
        (r.status, r.body.as_str(), ct(&r)),
        (
            StatusCode::METHOD_NOT_ALLOWED,
            "Method not allowed",
            "text/html; charset=utf-8"
        )
    );
    assert_eq!(r.headers["allow"], "POST");
    s.drain().await;
    assert_eq!(s.scalar("SELECT count(*) FROM events").await, 2);
    s.finish().await;
}

#[tokio::test]
async fn security_endpoint() {
    let mut s = Server::start(Config::default()).await;
    let incomplete = r#"{"csp-report":{"document-uri":"http://ejemplo.localhost/","violated-directive":"script-src","blocked-uri":"http://malo.localhost/x.js","effective-directive":"script-src","original-policy":"script-src 'self'"}}"#;
    let uri = format!("/api/1/security/?glitchtip_key={KEY}");
    let r = s
        .post(&uri, &[("Content-Type", "application/csp-report")], incomplete)
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        r.body,
        r#"{"detail": [{"loc": ["body", "payload", "csp-report", "disposition"], "msg": "Field required", "type": "missing"}, {"loc": ["body", "payload", "csp-report", "status-code"], "msg": "Field required", "type": "missing"}]}"#
    );
    let full = r#"{"csp-report":{"document-uri":"http://ejemplo.localhost/","blocked-uri":"http://malo.localhost/x.js","effective-directive":"script-src","original-policy":"script-src 'self'","disposition":"enforce","status-code":200}}"#;
    let r = s.post(&uri, &[], full).await;
    assert_eq!((r.status, r.body.as_str()), (StatusCode::CREATED, ""));
    let r = s
        .post(&format!("/api/1/csp-report/?glitchtip_key={KEY}"), &[], full)
        .await;
    assert_eq!(r.status, StatusCode::CREATED);
    let r = s.post("/api/1/security/", &[], full).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    s.drain().await;
    assert_eq!(
        s.scalar("SELECT count FROM issues WHERE type = 2 AND title = 'Blocked ''script'' from ''malo.localhost'''")
            .await,
        2
    );
    s.finish().await;
}

#[tokio::test]
async fn throttle_and_inactive_keys() {
    let s = Server::start(Config::default()).await;
    let c = s.store.pool().get().await.unwrap();
    c.batch_execute("UPDATE projects SET event_throttle_rate = 100")
        .await
        .unwrap();
    s.running.as_ref().unwrap().refresh_keys().await.unwrap();
    let r = s.post(&format!("/api/1/envelope/{Q}"), &[], ev_env(40)).await;
    assert_eq!(
        (r.status, r.body.as_str(), ct(&r)),
        (
            StatusCode::TOO_MANY_REQUESTS,
            "Too Many Requests",
            "text/html; charset=utf-8"
        )
    );
    assert_eq!(r.headers["retry-after"], "600");
    assert_eq!(r.headers["x-sentry-rate-limits"], "600::project");
    let r = s.post(&format!("/api/1/store/{Q}"), &[], event(41)).await;
    assert_eq!(
        (r.status, r.body.as_str()),
        (StatusCode::TOO_MANY_REQUESTS, r#"{"message": "Please retry later"}"#)
    );
    c.batch_execute("UPDATE projects SET event_throttle_rate = 0; UPDATE project_keys SET is_active = false")
        .await
        .unwrap();
    s.running.as_ref().unwrap().refresh_keys().await.unwrap();
    let r = s.post(&format!("/api/1/envelope/{Q}"), &[], ev_env(42)).await;
    assert_eq!(
        (r.status, r.body.as_str()),
        (StatusCode::FORBIDDEN, r#"{"detail": "Denied"}"#)
    );
    s.finish().await;
}

#[tokio::test]
async fn full_queue_answers_429_and_other_items_are_counted() {
    let mut s = Server::start(Config {
        queue_items: 2,
        start_worker: false,
        ..Config::default()
    })
    .await;
    let uri = format!("/api/1/envelope/{Q}");
    for n in 0..2 {
        assert_eq!(s.post(&uri, &[], ev_env(50 + n)).await.status, StatusCode::OK);
    }
    let r = s.post(&uri, &[], ev_env(52)).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(r.headers.contains_key("retry-after"));
    let other = envelope(
        "{}",
        &[
            (r#"{"type":"session"}"#, "{}"),
            (r#"{"type":"client_report"}"#, "{}"),
            (r#"{"type":"profile"}"#, "{}"),
        ],
    );
    assert_eq!(s.post(&uri, &[], other).await.status, StatusCode::OK);
    s.drain().await;
    assert_eq!(s.scalar("SELECT count(*) FROM events").await, 2);
    assert_eq!(
        s.scalar("SELECT count FROM stats_hourly WHERE category = 'session' AND outcome = 'accepted'")
            .await,
        1
    );
    assert_eq!(
        s.scalar("SELECT count FROM stats_hourly WHERE category = 'profile' AND outcome = 'dropped'")
            .await,
        1
    );
    assert_eq!(
        s.scalar("SELECT count FROM stats_hourly WHERE outcome = 'rate_limited' AND reason = 'queue_full'")
            .await,
        1
    );
    s.finish().await;
}

#[tokio::test]
async fn user_reports_and_feedback_are_saved() {
    let mut s = Server::start(Config::default()).await;
    let uri = format!("/api/1/envelope/{Q}");
    let body = envelope(
        &format!(r#"{{"event_id":"{}"}}"#, eid(60)),
        &[
            (r#"{"type":"event"}"#, &event(60)),
            (
                r#"{"type":"user_report"}"#,
                &format!(
                    r#"{{"event_id":"{}","name":"Persona","email":"p@example.com","comments":"falló"}}"#,
                    eid(60)
                ),
            ),
            (
                r#"{"type":"feedback"}"#,
                r#"{"contexts":{"feedback":{"message":"no carga","contact_email":"q@example.com"}}}"#,
            ),
            (r#"{"type":"feedback"}"#, r#"{"contexts":"roto"}"#),
        ],
    );
    assert_eq!(s.post(&uri, &[], body).await.status, StatusCode::OK);
    s.drain().await;
    assert_eq!(s.scalar("SELECT count(*) FROM user_reports").await, 2);
    assert_eq!(
        s.scalar("SELECT count(*) FROM user_reports r JOIN issues i ON i.id = r.issue_id")
            .await,
        1
    );
    assert_eq!(
        s.scalar("SELECT count FROM stats_hourly WHERE category = 'user_report' AND outcome = 'invalid'")
            .await,
        1
    );
    s.finish().await;
}
