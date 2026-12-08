//! Interfaz web (PLAN 8, fase 4): cada pantalla responde 200 con su contenido, pide sesión, respeta la organización
//! del usuario y escapa los datos que vienen de los eventos.

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::{Resp, Server, eid, envelope};
use rt_server::Config;

const Q: &str = "?sentry_key=0123456789abcdef0123456789abcdef&sentry_version=7";
const CSRF: &str = "0123456789abcdef0123456789abcdef";

/// Usuario miembro de `bench` con una sesión abierta; devuelve la cabecera `Cookie`.
async fn session(s: &Server, email: &str, org: i64) -> String {
    let user = s
        .store
        .create_user(email, "Prueba", Some("clave-larga-1"), false)
        .await
        .unwrap();
    s.store.add_member(org, user, 3).await.unwrap();
    let key = format!("sesion-{email}");
    s.store
        .exec_text(
            "INSERT INTO sessions (key_hash, user_id, expires) VALUES ($1, $2::bigint, now() + interval '1 day')",
            &[rt_store::sha256_hex(&key), user.to_string()],
        )
        .await
        .unwrap();
    format!("sessionid={key}; csrftoken={CSRF}")
}

async fn get(s: &Server, uri: &str, cookie: Option<&str>) -> Resp {
    let mut b = Request::builder().uri(uri);
    if let Some(c) = cookie {
        b = b.header("cookie", c);
    }
    s.send(b.body(Body::empty()).unwrap()).await
}

async fn form(s: &Server, uri: &str, cookie: &str, body: &str) -> Resp {
    s.post(
        uri,
        &[
            ("cookie", cookie),
            ("content-type", "application/x-www-form-urlencoded"),
        ],
        body.to_string(),
    )
    .await
}

fn error_event(n: u128, kind: &str, value: &str) -> String {
    let ev = serde_json::json!({
        "event_id": eid(n), "level": "error", "platform": "node",
        "exception": {"values": [{"type": kind, "value": value, "stacktrace": {"frames": [
            {"filename": "app/pagos.js", "function": "cobrar", "lineno": 42, "in_app": true,
             "context_line": "throw new Error(motivo)", "pre_context": ["const motivo = leer()"], "post_context": ["}"]}
        ]}}]},
        "breadcrumbs": {"values": [{"category": "http", "message": "<img src=x onerror=alert(2)>", "timestamp": 1.7e9}]},
        "tags": {"cliente": "<b>acme</b>"},
    });
    envelope(
        &format!(r#"{{"event_id":"{}"}}"#, eid(n)),
        &[(r#"{"type":"event"}"#, &ev.to_string())],
    )
}

async fn ingest(s: &mut Server, events: &[(u128, &str, &str)]) {
    for (n, kind, value) in events {
        let r = s
            .post(&format!("/api/1/envelope/{Q}"), &[], error_event(*n, kind, value))
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }
    s.drain().await;
}

fn location(r: &Resp) -> &str {
    r.headers.get("location").map(|v| v.to_str().unwrap()).unwrap_or("")
}

#[tokio::test]
async fn pages_need_a_session() {
    let s = Server::start(Config::default()).await;
    for uri in [
        "/",
        "/o/bench/issues/",
        "/o/bench/issues/1/",
        "/o/bench/projects/bench/",
    ] {
        let r = get(&s, uri, None).await;
        assert_eq!(r.status, StatusCode::FOUND, "{uri}");
        assert_eq!(
            location(&r),
            format!("/login?next={}", uri.replace('/', "%2F")),
            "{uri}"
        );
    }
    s.finish().await;
}

#[tokio::test]
async fn home_goes_to_the_first_organization() {
    let s = Server::start(Config::default()).await;
    let c = session(&s, "a@x.mx", 1).await;
    let r = get(&s, "/", Some(&c)).await;
    assert_eq!(r.status, StatusCode::FOUND);
    assert_eq!(location(&r), "/o/bench/issues/");
    s.finish().await;
}

#[tokio::test]
async fn issue_list_shows_the_organization_issues() {
    let mut s = Server::start(Config::default()).await;
    ingest(
        &mut s,
        &[(1, "PagoError", "tarjeta vencida"), (2, "TypeError", "x is undefined")],
    )
    .await;
    let c = session(&s, "a@x.mx", 1).await;
    let r = get(&s, "/o/bench/issues/", Some(&c)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(r.headers["content-type"].to_str().unwrap().starts_with("text/html"));
    assert!(r.body.contains("PagoError: tarjeta vencida"), "{}", r.body);
    assert!(r.body.contains("TypeError: x is undefined"));
    assert!(r.body.contains("BENCH-1") && r.body.contains("BENCH-2"));
    // Búsqueda con la misma sintaxis que la API.
    let r = get(&s, "/o/bench/issues/?q=tarjeta", Some(&c)).await;
    assert!(
        r.body.contains("PagoError") && !r.body.contains("TypeError"),
        "{}",
        r.body
    );
    let r = get(&s, "/o/bench/issues/?q=is%3Aresolved", Some(&c)).await;
    assert!(!r.body.contains("PagoError"));
    s.finish().await;
}

#[tokio::test]
async fn other_organizations_are_not_found() {
    let mut s = Server::start(Config::default()).await;
    ingest(&mut s, &[(1, "PagoError", "tarjeta vencida")]).await;
    let otra = s.store.create_organization("otra", "Otra").await.unwrap();
    let c = session(&s, "b@x.mx", otra).await;
    for uri in [
        "/o/bench/issues/",
        "/o/bench/issues/1/",
        "/o/otra/issues/1/",
        "/o/bench/projects/bench/",
    ] {
        let r = get(&s, uri, Some(&c)).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{uri}");
        assert!(!r.body.contains("tarjeta"), "{uri}");
    }
    let r = form(
        &s,
        "/o/otra/issues/1/status",
        &c,
        &format!("csrfmiddlewaretoken={CSRF}&status=resolved"),
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert_eq!(s.scalar("SELECT status::bigint FROM issues WHERE id = 1").await, 0);
    s.finish().await;
}

#[tokio::test]
async fn issue_detail_shows_stack_breadcrumbs_tags_and_grouping() {
    let mut s = Server::start(Config::default()).await;
    ingest(
        &mut s,
        &[(1, "PagoError", "tarjeta vencida"), (3, "PagoError", "tarjeta vencida")],
    )
    .await;
    let c = session(&s, "a@x.mx", 1).await;
    let r = get(&s, "/o/bench/issues/1/", Some(&c)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    for want in [
        "PagoError: tarjeta vencida",
        "BENCH-1",
        "app/pagos.js",
        "cobrar",
        "throw new Error(motivo)",
        "const motivo = leer()",
        "http",
        "cliente",
        &eid(1),
        &eid(3),
    ] {
        assert!(r.body.contains(want), "falta {want}");
    }
    // Motivo de agrupación: el hash y de qué salió.
    assert!(r.body.contains("Agrupación"), "{}", r.body);
    s.finish().await;
}

#[tokio::test]
async fn hostile_event_data_is_escaped() {
    let mut s = Server::start(Config::default()).await;
    ingest(&mut s, &[(1, "<script>alert(1)</script>", "<svg onload=alert(3)>")]).await;
    let c = session(&s, "a@x.mx", 1).await;
    for uri in ["/o/bench/issues/", "/o/bench/issues/1/"] {
        let r = get(&s, uri, Some(&c)).await;
        assert_eq!(r.status, StatusCode::OK);
        for bad in ["<script>alert", "<svg onload", "<img src=x", "<b>acme"] {
            assert!(!r.body.contains(bad), "{uri}: {bad} sin escapar");
        }
        // Askama escapa con entidades numéricas: `<` → `&#60;`.
        assert!(r.body.contains("&#60;script&#62;alert(1)&#60;/script&#62;"), "{uri}");
    }
    s.finish().await;
}

#[tokio::test]
async fn issue_actions_need_csrf_and_change_the_status() {
    let mut s = Server::start(Config::default()).await;
    ingest(&mut s, &[(1, "PagoError", "tarjeta vencida")]).await;
    let c = session(&s, "a@x.mx", 1).await;
    let r = form(&s, "/o/bench/issues/1/status", &c, "status=resolved").await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(s.scalar("SELECT status::bigint FROM issues WHERE id = 1").await, 0);
    for (status, code) in [("resolved", 1), ("ignored", 2), ("unresolved", 0)] {
        let r = form(
            &s,
            "/o/bench/issues/1/status",
            &c,
            &format!("csrfmiddlewaretoken={CSRF}&status={status}"),
        )
        .await;
        assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
        assert_eq!(location(&r), "/o/bench/issues/1/");
        assert_eq!(s.scalar("SELECT status::bigint FROM issues WHERE id = 1").await, code);
    }
    let r = form(
        &s,
        "/o/bench/issues/1/status",
        &c,
        &format!("csrfmiddlewaretoken={CSRF}&status=magia"),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    s.finish().await;
}

#[tokio::test]
async fn project_settings_show_the_dsn() {
    let s = Server::start(Config::default()).await;
    let c = session(&s, "a@x.mx", 1).await;
    let r = get(&s, "/o/bench/projects/bench/", Some(&c)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(r.body.contains("0123456789abcdef0123456789abcdef"), "{}", r.body);
    assert!(r.body.contains("/1"), "el DSN termina en el id del proyecto");
    s.finish().await;
}

#[tokio::test]
async fn delete_removes_the_issue_and_its_events() {
    let mut s = Server::start(Config::default()).await;
    ingest(&mut s, &[(1, "PagoError", "tarjeta vencida")]).await;
    let c = session(&s, "a@x.mx", 1).await;
    let r = form(&s, "/o/bench/issues/1/delete", &c, "status=x").await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // Sin confirmar: página que pide confirmación y no borra nada.
    let r = form(
        &s,
        "/o/bench/issues/1/delete",
        &c,
        &format!("csrfmiddlewaretoken={CSRF}"),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(r.body.contains("name=\"confirm\" value=\"yes\""), "{}", r.body);
    assert!(r.body.contains("PagoError: tarjeta vencida"));
    assert_eq!(s.scalar("SELECT count(*) FROM issues").await, 1);
    let r = form(
        &s,
        "/o/bench/issues/1/delete",
        &c,
        &format!("csrfmiddlewaretoken={CSRF}&confirm=yes"),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    assert_eq!(location(&r), "/o/bench/issues/");
    assert_eq!(s.scalar("SELECT count(*) FROM issues").await, 0);
    assert_eq!(s.scalar("SELECT count(*) FROM events").await, 0);
    assert_eq!(
        get(&s, "/o/bench/issues/1/", Some(&c)).await.status,
        StatusCode::NOT_FOUND
    );
    s.finish().await;
}

#[tokio::test]
async fn bulk_actions_resolve_and_merge_within_a_project() {
    let mut s = Server::start(Config::default()).await;
    ingest(
        &mut s,
        &[
            (1, "PagoError", "tarjeta vencida"),
            (2, "PagoError", "tarjeta robada"),
            (3, "PagoError", "tarjeta robada"),
            (4, "TypeError", "x"),
        ],
    )
    .await;
    let c = session(&s, "a@x.mx", 1).await;
    let bulk = "/o/bench/issues/bulk";
    let r = form(&s, bulk, &c, "action=resolved&ids=3").await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = form(
        &s,
        bulk,
        &c,
        &format!("csrfmiddlewaretoken={CSRF}&action=resolved&ids=3"),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    assert_eq!(s.scalar("SELECT status::bigint FROM issues WHERE id = 3").await, 1);
    // Los eventos 2 y 3 son la misma issue (2); el 4 es la 3.
    assert_eq!(s.scalar("SELECT count(*) FROM issues").await, 3);
    // Fusionar 1 y 2: queda la más antigua (1) con los dos hashes, los eventos y la suma de contadores.
    let r = form(
        &s,
        bulk,
        &c,
        &format!("csrfmiddlewaretoken={CSRF}&action=merge&ids=2&ids=1"),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    assert_eq!(location(&r), "/o/bench/issues/1/");
    assert_eq!(s.scalar("SELECT count FROM issues WHERE id = 1").await, 3);
    assert_eq!(
        s.scalar("SELECT count(*) FROM issue_hashes WHERE issue_id = 1").await,
        2
    );
    assert_eq!(s.scalar("SELECT count(*) FROM events WHERE issue_id = 1").await, 3);
    assert_eq!(
        s.scalar("SELECT count(*) FROM issues WHERE id = 2 AND NOT is_deleted")
            .await,
        0
    );
    assert_eq!(
        s.scalar("SELECT coalesce(sum(count), 0)::bigint FROM issue_hourly WHERE issue_id = 1")
            .await,
        3
    );
    let r = get(&s, "/o/bench/issues/", Some(&c)).await;
    assert!(!r.body.contains("/o/bench/issues/2/"), "la fusionada ya no aparece");
    // Ids de otra organización o de otro proyecto: no se toca nada.
    let other = s.store.create_project(1, "otro", "Otro", None).await.unwrap();
    s.store
        .exec_text(
            "UPDATE issues SET project_id = $1::bigint WHERE id = 3",
            &[other.to_string()],
        )
        .await
        .unwrap();
    let r = form(
        &s,
        bulk,
        &c,
        &format!("csrfmiddlewaretoken={CSRF}&action=merge&ids=1&ids=3"),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        s.scalar("SELECT count(*) FROM issues WHERE id = 3 AND NOT is_deleted")
            .await,
        1
    );
    let r = form(
        &s,
        bulk,
        &c,
        &format!("csrfmiddlewaretoken={CSRF}&action=resolved&ids=999"),
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = form(&s, bulk, &c, &format!("csrfmiddlewaretoken={CSRF}&action=magia&ids=1")).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    // Borrar varias también pide confirmación.
    let r = form(
        &s,
        bulk,
        &c,
        &format!("csrfmiddlewaretoken={CSRF}&action=delete&ids=1&ids=3"),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body.matches("name=\"ids\"").count(), 2);
    assert_eq!(s.scalar("SELECT count(*) FROM issues WHERE NOT is_deleted").await, 2);
    let r = form(
        &s,
        bulk,
        &c,
        &format!("csrfmiddlewaretoken={CSRF}&action=delete&ids=1&ids=3&confirm=yes"),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    assert_eq!(s.scalar("SELECT count(*) FROM issues WHERE NOT is_deleted").await, 0);
    s.finish().await;
}

#[tokio::test]
async fn issue_list_pages_and_carries_the_bulk_form() {
    let mut s = Server::start(Config::default()).await;
    let many: Vec<(u128, String)> = (1..=55).map(|n| (n, format!("caso {n}"))).collect();
    let refs: Vec<(u128, &str, &str)> = many.iter().map(|(n, v)| (*n, "PagoError", v.as_str())).collect();
    ingest(&mut s, &refs).await;
    let c = session(&s, "a@x.mx", 1).await;
    let r = get(&s, "/o/bench/issues/", Some(&c)).await;
    assert_eq!(r.body.matches("name=\"ids\"").count(), 50);
    assert!(
        r.body
            .contains(&format!("name=\"csrfmiddlewaretoken\" value=\"{CSRF}\""))
    );
    assert!(r.body.contains("action=\"/o/bench/issues/bulk\""));
    assert!(r.body.contains("page=2"), "enlace a la página siguiente");
    let r = get(&s, "/o/bench/issues/?page=2", Some(&c)).await;
    assert_eq!(r.body.matches("name=\"ids\"").count(), 5);
    assert!(!r.body.contains("page=3"));
    s.finish().await;
}

#[tokio::test]
async fn projects_members_and_teams_pages() {
    let s = Server::start(Config::default()).await;
    let c = session(&s, "a@x.mx", 1).await;
    let b = s.store.create_user("b@x.mx", "Bea", None, false).await.unwrap();
    let ou = s.store.add_member(1, b, 0).await.unwrap();
    s.store
        .exec_text("INSERT INTO teams (organization_id, slug) VALUES (1, 'pagos')", &[])
        .await
        .unwrap();
    s.store
        .exec_text(
            "INSERT INTO team_members (team_id, organization_user_id) SELECT id, $1::bigint FROM teams WHERE slug = 'pagos'",
            &[ou.to_string()],
        )
        .await
        .unwrap();
    let r = get(&s, "/o/bench/projects/", Some(&c)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(r.body.contains("href=\"/o/bench/projects/bench/\""));
    let r = get(&s, "/o/bench/members/", Some(&c)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    for want in ["a@x.mx", "b@x.mx", "owner", "member", "pagos"] {
        assert!(r.body.contains(want), "falta {want}");
    }
    let otra = s.store.create_organization("otra", "Otra").await.unwrap();
    let c2 = session(&s, "z@x.mx", otra).await;
    for uri in ["/o/bench/projects/", "/o/bench/members/", "/o/bench/stats/"] {
        let r = get(&s, uri, Some(&c2)).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{uri}");
        assert!(!r.body.contains("b@x.mx"));
    }
    s.finish().await;
}

#[tokio::test]
async fn stats_show_accepted_and_dropped_events() {
    let mut s = Server::start(Config::default()).await;
    ingest(&mut s, &[(1, "PagoError", "a"), (2, "PagoError", "b")]).await;
    s.store
        .exec_text(
            "INSERT INTO stats_hourly (project_id, hour, category, outcome, reason, count)
             VALUES (1, date_trunc('hour', now()), 'error', 'rate_limited', 'key_quota', 7)",
            &[],
        )
        .await
        .unwrap();
    let c = session(&s, "a@x.mx", 1).await;
    let r = get(&s, "/o/bench/stats/", Some(&c)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    for want in ["accepted", "rate_limited", "key_quota", ">2<", ">7<"] {
        assert!(r.body.contains(want), "falta {want}: {}", r.body);
    }
    s.finish().await;
}

#[tokio::test]
async fn tokens_are_shown_once_and_can_be_revoked() {
    let s = Server::start(Config::default()).await;
    let c = session(&s, "a@x.mx", 1).await;
    let r = get(&s, "/account/tokens/", None).await;
    assert_eq!(r.status, StatusCode::FOUND);
    let r = get(&s, "/account/tokens/", Some(&c)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = form(&s, "/account/tokens/", &c, "label=ci&scopes=org:read").await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = form(
        &s,
        "/account/tokens/",
        &c,
        &format!("csrfmiddlewaretoken={CSRF}&label=claude&scopes=org:read&scopes=event:read"),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    // El token completo sale una sola vez, en esta respuesta.
    let token = r
        .body
        .split("<code id=\"nuevo\">")
        .nth(1)
        .and_then(|t| t.split('<').next())
        .expect("token en la respuesta")
        .to_string();
    assert_eq!(token.len(), 64);
    assert_eq!(
        s.scalar("SELECT count(*) FROM api_tokens WHERE token_hash = encode(sha256('x'::bytea), 'hex')")
            .await,
        0
    );
    let auth = s.store.token_auth(&token).await.unwrap().unwrap();
    assert!(auth.scopes.has("org:read") && auth.scopes.has("event:read") && !auth.scopes.has("event:write"));
    let r = get(&s, "/account/tokens/", Some(&c)).await;
    assert!(r.body.contains("claude") && r.body.contains(&token[..4]) && !r.body.contains(&token));
    // Scope inexistente.
    let r = form(
        &s,
        "/account/tokens/",
        &c,
        &format!("csrfmiddlewaretoken={CSRF}&label=x&scopes=org:magia"),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    // Revocar: el de otro usuario no se toca.
    let other = s.store.create_user("o@x.mx", "O", None, false).await.unwrap();
    s.store
        .create_token(other, "ajeno", rt_store::Scopes::from_bits(1), None)
        .await
        .unwrap();
    let ajeno = s.scalar("SELECT id FROM api_tokens WHERE label = 'ajeno'").await;
    let r = form(
        &s,
        &format!("/account/tokens/{ajeno}/delete"),
        &c,
        &format!("csrfmiddlewaretoken={CSRF}"),
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let mine = s.scalar("SELECT id FROM api_tokens WHERE label = 'claude'").await;
    let r = form(
        &s,
        &format!("/account/tokens/{mine}/delete"),
        &c,
        &format!("csrfmiddlewaretoken={CSRF}"),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    assert!(s.store.token_auth(&token).await.unwrap().is_none());
    assert_eq!(s.scalar("SELECT count(*) FROM api_tokens").await, 1);
    s.finish().await;
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn cookie_from(r: &Resp, name: &str) -> Option<String> {
    r.headers
        .get_all("set-cookie")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find_map(|v| {
            v.strip_prefix(&format!("{name}="))
                .map(|v| v.split(';').next().unwrap().to_string())
        })
}

/// Activa TOTP para el usuario de la sesión `c` y devuelve (secreto, códigos de recuperación, código usado al activar).
async fn enable_totp(s: &Server, c: &str) -> (String, Vec<String>, String) {
    let r = get(s, "/account/security/", Some(c)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(r.body.contains("<svg"), "QR para escanear");
    let secret = r
        .body
        .split("name=\"secret\" value=\"")
        .nth(1)
        .and_then(|t| t.split('"').next())
        .expect("secreto en el formulario")
        .to_string();
    assert!(r.body.contains(&format!("secret={secret}")), "URI otpauth");
    let bad = form(
        s,
        "/account/security/totp",
        c,
        &format!("csrfmiddlewaretoken={CSRF}&secret={secret}&code=000000"),
    )
    .await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
    let code = rt_store::totp::code(&secret, now()).unwrap();
    let r = form(
        s,
        "/account/security/totp",
        c,
        &format!("csrfmiddlewaretoken={CSRF}&secret={secret}&code={code}"),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let codes: Vec<String> = r
        .body
        .split("<li><code>")
        .skip(1)
        .map(|t| t.split('<').next().unwrap().to_string())
        .collect();
    assert_eq!(codes.len(), 10, "{}", r.body);
    (secret, codes, code)
}

async fn login(s: &Server, email: &str, password: &str) -> Resp {
    form(
        s,
        "/login?next=%2Fo%2Fbench%2Fissues%2F",
        &format!("csrftoken={CSRF}"),
        &format!("csrfmiddlewaretoken={CSRF}&email={email}&password={password}"),
    )
    .await
}

#[tokio::test]
async fn totp_is_required_after_the_password() {
    let s = Server::start(Config::default()).await;
    let c = session(&s, "a@x.mx", 1).await;
    let (secret, codes, used) = enable_totp(&s, &c).await;
    assert_eq!(s.scalar("SELECT count(*) FROM user_totp").await, 1);
    assert_eq!(
        s.scalar("SELECT count(*) FROM user_recovery_codes WHERE code_hash = $$x$$ OR length(code_hash) = 64")
            .await,
        10
    );
    // Contraseña correcta: todavía no hay sesión, falta el código.
    let r = login(&s, "a@x.mx", "clave-larga-1").await;
    assert_eq!(r.status, StatusCode::FOUND, "{}", r.body);
    assert_eq!(location(&r), "/login/totp?next=%2Fo%2Fbench%2Fissues%2F");
    assert!(cookie_from(&r, "sessionid").is_none());
    let mfa = cookie_from(&r, "rt_mfa").expect("cookie del reto");
    let jar = format!("csrftoken={CSRF}; rt_mfa={mfa}");
    let page = get(&s, "/login/totp?next=%2Fo%2Fbench%2Fissues%2F", Some(&jar)).await;
    assert_eq!(page.status, StatusCode::OK);
    // Código malo: 401; código bueno: sesión y a `next`.
    let r = form(
        &s,
        "/login/totp?next=%2Fo%2Fbench%2Fissues%2F",
        &jar,
        &format!("csrfmiddlewaretoken={CSRF}&code=000000"),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    // El código del alta ya se gastó (no se reusa); el del paso siguiente cae en el margen de ±1 paso.
    let r = form(
        &s,
        "/login/totp",
        &jar,
        &format!("csrfmiddlewaretoken={CSRF}&code={used}"),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "el código del alta no se reusa");
    let code = rt_store::totp::code(&secret, now() + 30).unwrap();
    let r = form(
        &s,
        "/login/totp?next=%2Fo%2Fbench%2Fissues%2F",
        &jar,
        &format!("csrfmiddlewaretoken={CSRF}&code={code}"),
    )
    .await;
    assert_eq!(r.status, StatusCode::FOUND, "{}", r.body);
    assert_eq!(location(&r), "/o/bench/issues/");
    let sid = cookie_from(&r, "sessionid").expect("sesión");
    assert_eq!(
        get(&s, "/o/bench/issues/", Some(&format!("sessionid={sid}")))
            .await
            .status,
        StatusCode::OK
    );
    // El reto ya se usó; el mismo código no sirve otra vez.
    let r = form(
        &s,
        "/login/totp",
        &jar,
        &format!("csrfmiddlewaretoken={CSRF}&code={code}"),
    )
    .await;
    assert_eq!(r.status, StatusCode::FOUND);
    assert_eq!(location(&r), "/login");
    let r = login(&s, "a@x.mx", "clave-larga-1").await;
    let jar = format!("csrftoken={CSRF}; rt_mfa={}", cookie_from(&r, "rt_mfa").unwrap());
    let r = form(
        &s,
        "/login/totp",
        &jar,
        &format!("csrfmiddlewaretoken={CSRF}&code={code}"),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "código repetido");
    // Código de recuperación: sirve una vez.
    let r = form(
        &s,
        "/login/totp",
        &jar,
        &format!("csrfmiddlewaretoken={CSRF}&code={}", codes[0]),
    )
    .await;
    assert_eq!(r.status, StatusCode::FOUND, "{}", r.body);
    assert!(cookie_from(&r, "sessionid").is_some());
    let r = login(&s, "a@x.mx", "clave-larga-1").await;
    let jar = format!("csrftoken={CSRF}; rt_mfa={}", cookie_from(&r, "rt_mfa").unwrap());
    let r = form(
        &s,
        "/login/totp",
        &jar,
        &format!("csrfmiddlewaretoken={CSRF}&code={}", codes[0]),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    // Cinco intentos fallidos agotan el reto.
    for _ in 0..4 {
        form(
            &s,
            "/login/totp",
            &jar,
            &format!("csrfmiddlewaretoken={CSRF}&code=111111"),
        )
        .await;
    }
    let r = form(
        &s,
        "/login/totp",
        &jar,
        &format!("csrfmiddlewaretoken={CSRF}&code={}", codes[1]),
    )
    .await;
    assert_eq!(r.status, StatusCode::FOUND);
    assert_eq!(location(&r), "/login");
    assert!(cookie_from(&r, "sessionid").is_none());
    s.finish().await;
}

#[tokio::test]
async fn totp_can_be_disabled_with_a_valid_code() {
    let s = Server::start(Config::default()).await;
    let c = session(&s, "a@x.mx", 1).await;
    let (secret, _, _) = enable_totp(&s, &c).await;
    let r = form(
        &s,
        "/account/security/totp/delete",
        &c,
        &format!("csrfmiddlewaretoken={CSRF}&code=000000"),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(s.scalar("SELECT count(*) FROM user_totp").await, 1);
    // El código del alta ya se usó: el siguiente paso sirve.
    let code = rt_store::totp::code(&secret, now() + 30).unwrap();
    let r = form(
        &s,
        "/account/security/totp/delete",
        &c,
        &format!("csrfmiddlewaretoken={CSRF}&code={code}"),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    assert_eq!(s.scalar("SELECT count(*) FROM user_totp").await, 0);
    assert_eq!(s.scalar("SELECT count(*) FROM user_recovery_codes").await, 0);
    let r = login(&s, "a@x.mx", "clave-larga-1").await;
    assert!(cookie_from(&r, "sessionid").is_some(), "sin TOTP entra directo");
    s.finish().await;
}

#[tokio::test]
async fn password_attempts_are_limited_per_account() {
    let s = Server::start(Config::default()).await;
    session(&s, "a@x.mx", 1).await;
    for _ in 0..10 {
        let r = login(&s, "a@x.mx", "mala").await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.body);
    }
    // Agotados los intentos, ni la contraseña buena entra hasta que pase la ventana.
    let r = login(&s, "A@x.mx", "clave-larga-1").await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.body);
    assert!(r.body.contains("Demasiados intentos"), "{}", r.body);
    assert!(cookie_from(&r, "sessionid").is_none());
    // Otra cuenta no queda bloqueada.
    session(&s, "b@x.mx", 1).await;
    let r = login(&s, "b@x.mx", "clave-larga-1").await;
    assert_eq!(r.status, StatusCode::FOUND, "{}", r.body);
}

#[tokio::test]
async fn a_good_password_resets_the_failures() {
    let s = Server::start(Config::default()).await;
    session(&s, "a@x.mx", 1).await;
    for _ in 0..9 {
        login(&s, "a@x.mx", "mala").await;
    }
    assert_eq!(login(&s, "a@x.mx", "clave-larga-1").await.status, StatusCode::FOUND);
    for _ in 0..9 {
        assert_eq!(login(&s, "a@x.mx", "mala").await.status, StatusCode::UNAUTHORIZED);
    }
    assert_eq!(login(&s, "a@x.mx", "clave-larga-1").await.status, StatusCode::FOUND);
}

#[tokio::test]
async fn absurdly_long_emails_are_refused() {
    let s = Server::start(Config::default()).await;
    let r = login(&s, &format!("{}@x.mx", "a".repeat(300)), "mala").await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
    s.finish().await;
}

#[tokio::test]
async fn totp_failures_are_not_reset_by_the_password() {
    let s = Server::start(Config::default()).await;
    let c = session(&s, "a@x.mx", 1).await;
    enable_totp(&s, &c).await;
    let wrong = |jar: String| {
        let s = &s;
        async move {
            form(
                s,
                "/login/totp",
                &jar,
                &format!("csrfmiddlewaretoken={CSRF}&code=000000"),
            )
            .await
            .status
        }
    };
    // Dos retos de 5 códigos malos cada uno: 10 fallos del mismo usuario.
    for _ in 0..2 {
        let r = login(&s, "a@x.mx", "clave-larga-1").await;
        let jar = format!("csrftoken={CSRF}; rt_mfa={}", cookie_from(&r, "rt_mfa").unwrap());
        for _ in 0..5 {
            assert_eq!(wrong(jar.clone()).await, StatusCode::UNAUTHORIZED);
        }
    }
    // Un reto nuevo con la contraseña buena no da otros 5 intentos.
    let r = login(&s, "a@x.mx", "clave-larga-1").await;
    let jar = format!("csrftoken={CSRF}; rt_mfa={}", cookie_from(&r, "rt_mfa").unwrap());
    assert_eq!(wrong(jar).await, StatusCode::TOO_MANY_REQUESTS);
    s.finish().await;
}

#[tokio::test]
async fn logout_ends_the_session() {
    let s = Server::start(Config::default()).await;
    let c = session(&s, "a@x.mx", 1).await;
    assert_eq!(get(&s, "/o/bench/issues/", Some(&c)).await.status, StatusCode::OK);
    // Sin CSRF no cierra nada.
    assert_eq!(form(&s, "/logout", &c, "").await.status, StatusCode::FORBIDDEN);
    let r = form(&s, "/logout", &c, &format!("csrfmiddlewaretoken={CSRF}")).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    assert_eq!(location(&r), "/login");
    assert_eq!(cookie_from(&r, "sessionid").as_deref(), Some(""));
    let r = get(&s, "/o/bench/issues/", Some(&c)).await;
    assert_eq!(r.status, StatusCode::FOUND, "la cookie vieja ya no sirve");
    s.finish().await;
}

#[tokio::test]
async fn changing_the_second_factor_closes_the_other_sessions() {
    let s = Server::start(Config::default()).await;
    let c = session(&s, "a@x.mx", 1).await;
    let other = cookie_from(&login(&s, "a@x.mx", "clave-larga-1").await, "sessionid").unwrap();
    let other = format!("sessionid={other}");
    assert_eq!(get(&s, "/o/bench/issues/", Some(&other)).await.status, StatusCode::OK);
    enable_totp(&s, &c).await;
    assert_eq!(
        get(&s, "/o/bench/issues/", Some(&other)).await.status,
        StatusCode::FOUND,
        "la otra sesión se cerró"
    );
    assert_eq!(
        get(&s, "/o/bench/issues/", Some(&c)).await.status,
        StatusCode::OK,
        "la actual sigue"
    );
    s.finish().await;
}

#[tokio::test]
async fn the_security_page_has_a_logout_button() {
    let s = Server::start(Config::default()).await;
    let c = session(&s, "a@x.mx", 1).await;
    let r = get(&s, "/account/security/", Some(&c)).await;
    assert!(r.body.contains("action=\"/logout\""), "{}", r.body);
    s.finish().await;
}
