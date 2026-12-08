//! Rutas de ingesta con las respuestas de GlitchTip 6.2.6 (informe A, sección 2.3) y las divergencias de PLAN 3.13.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::{ConnectInfo, Path, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use chrono::Utc;
use rt_protocol::auth::{PublicKey, RequestAuth, extract_key, key_from_dsn};
use rt_protocol::envelope::{self, FrameError};
use rt_protocol::py::json_dumps;
use rt_store::KeyInfo;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::App;
use crate::process::{Incoming, Kind};

const CT_JSON: &str = "application/json";
const CT_NINJA: &str = "application/json; charset=utf-8";
const CT_HTML: &str = "text/html; charset=utf-8";
const ALLOW_HEADERS: &str = "accept, authorization, content-type, user-agent, x-csrftoken, x-requested-with, x-sentry-auth, baggage, sentry-trace";
const ALLOW_METHODS: &str = "DELETE, GET, OPTIONS, PATCH, POST, PUT";
const RAW_TOO_BIG: &str = "Request body exceeded settings.DATA_UPLOAD_MAX_MEMORY_SIZE.";
/// Espera sugerida cuando la cola está llena.
const QUEUE_RETRY_AFTER: u64 = 30;

pub fn router(app: Arc<App>) -> Router {
    let mut r = Router::new();
    for (path, handler) in [
        ("envelope", Route::Envelope),
        ("store", Route::Store),
        ("security", Route::Security),
        ("csp-report", Route::Security),
        ("minidump", Route::Minidump),
    ] {
        let h = move |state: State<Arc<App>>, p: Path<String>, req: Request| ingest(handler, state, p, req);
        r = r
            .route(&format!("/api/{{project}}/{path}/"), any(h))
            .route(&format!("/api/{{project}}/{path}"), any(h));
    }
    let r = r
        .route("/healthz", axum::routing::get(|| async { "ok" }))
        .route("/readyz", axum::routing::get(readyz))
        .route("/metrics", axum::routing::get(metrics));
    let r = r.route("/mcp", axum::routing::post(crate::mcp::handle));
    let r = {
        use crate::oauth;
        use axum::routing::{get, post};
        r.route("/.well-known/oauth-authorization-server", get(oauth::server_metadata))
            .route(
                "/.well-known/oauth-authorization-server/mcp",
                get(oauth::server_metadata),
            )
            .route(
                "/.well-known/oauth-protected-resource/mcp",
                get(oauth::resource_metadata),
            )
            .route("/mcp/register", post(oauth::register))
            .route("/mcp/authorize", get(oauth::authorize).post(oauth::authorize))
            .route("/mcp/token", post(oauth::token))
            .route("/mcp/revoke", post(oauth::revoke))
            .route("/oauth/authorize/", get(oauth::consent).post(oauth::consent))
            .route("/login", get(oauth::login).post(oauth::login))
            .route("/login/totp", get(oauth::login_totp).post(oauth::login_totp))
    };
    let r = r.merge(crate::web::routes());
    let r = r
        .route("/api/0", any(crate::api::handle))
        .route("/api/0/", any(crate::api::handle))
        .route("/api/0/{*rest}", any(crate::api::handle));
    let r = r.layer(middleware::from_fn(cors));
    let r = if app.config.access_log {
        r.layer(middleware::from_fn(access_log))
    } else {
        r
    };
    r.with_state(app)
}

async fn access_log(req: Request, next: Next) -> Response {
    let started = std::time::Instant::now();
    let (method, path) = (req.method().clone(), req.uri().path().to_owned());
    let size = header_str(req.headers(), "content-length").unwrap_or("-").to_owned();
    let r = next.run(req).await;
    let at = Utc::now().timestamp_millis();
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    eprintln!("acceso {at} {method} {path} {} {size} {ms:.1}ms", r.status().as_u16());
    r
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Route {
    Envelope,
    Store,
    Security,
    Minidump,
}

fn respond(status: StatusCode, content_type: &'static str, body: String) -> Response {
    let mut r = (status, body).into_response();
    r.headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    r
}

fn json_resp(status: StatusCode, content_type: &'static str, v: &Value) -> Response {
    respond(status, content_type, json_dumps(v, true))
}

/// CORS de `django-cors-headers` con `CORS_ORIGIN_ALLOW_ALL`: `*` en toda respuesta si vino `Origin`.
async fn cors(req: Request, next: Next) -> Response {
    let has_origin = req.headers().contains_key(header::ORIGIN);
    if has_origin
        && req.method() == Method::OPTIONS
        && req.headers().contains_key(header::ACCESS_CONTROL_REQUEST_METHOD)
    {
        let mut r = respond(StatusCode::OK, CT_HTML, String::new());
        let h = r.headers_mut();
        h.insert(
            header::ACCESS_CONTROL_ALLOW_HEADERS,
            HeaderValue::from_static(ALLOW_HEADERS),
        );
        h.insert(
            header::ACCESS_CONTROL_ALLOW_METHODS,
            HeaderValue::from_static(ALLOW_METHODS),
        );
        h.insert(header::ACCESS_CONTROL_MAX_AGE, HeaderValue::from_static("86400"));
        h.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
        return r;
    }
    let mut r = next.run(req).await;
    if has_origin {
        r.headers_mut()
            .insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
    }
    r
}

enum AuthError {
    /// No vino ninguna credencial.
    Missing,
    /// La llave no es un UUID, o el id de proyecto se sale de rango.
    Malformed(&'static str),
    /// Llave desconocida para ese proyecto, desactivada, o proyecto borrado (divergencia 4).
    Denied,
}

fn header_str<'a>(h: &'a HeaderMap, name: &str) -> Option<&'a str> {
    h.get(name).and_then(|v| v.to_str().ok())
}

/// Busca la llave en memoria y, si no está, recarga las llaves (como mucho una vez por segundo) y vuelve a buscar:
/// una llave recién creada por la interfaz o la consola sirve desde su primer evento.
async fn resolve(app: &App, project: i64, raw_key: Option<&str>) -> Result<KeyInfo, AuthError> {
    let asked = std::time::Instant::now();
    match resolve_cached(app, project, raw_key) {
        Err(AuthError::Denied) if app.reload_keys_after_miss(asked).await => resolve_cached(app, project, raw_key),
        r => r,
    }
}

fn resolve_cached(app: &App, project: i64, raw_key: Option<&str>) -> Result<KeyInfo, AuthError> {
    let raw = raw_key.ok_or(AuthError::Missing)?;
    let key = PublicKey::parse(raw).ok_or(AuthError::Malformed("dsn key badly formed hexadecimal UUID string"))?;
    let uuid = Uuid::from_bytes(key.0);
    let keys = app.keys.read().unwrap_or_else(|e| e.into_inner());
    let info = keys
        .get(&uuid)
        .filter(|k| k.project_id == project)
        .ok_or(AuthError::Denied)?;
    if !info.is_active || info.project_deleted {
        return Err(AuthError::Denied);
    }
    Ok(info.clone())
}

/// `calculate_retry_after` de GlitchTip.
fn retry_after(rate: i16) -> u64 {
    (0.02 * f64::from(rate).powf(2.3)).ceil() as u64
}

/// `is_accepting_events`: `randint(0, 100) > rate`.
fn accepts(rate: i16) -> bool {
    rate <= 0 || i16::from(fastrand::u8(0..=100)) > rate
}

/// Throttle de GlitchTip, muestreado una sola vez (divergencia 6), más la ventana por llave si la tiene.
/// Devuelve los segundos de espera y el alcance para `X-Sentry-Rate-Limits`.
fn throttled(app: &App, k: &KeyInfo) -> Option<(u64, &'static str)> {
    let (org, proj) = (k.org_throttle_rate, k.project_throttle_rate);
    if !k.is_accepting_events || org >= 100 || proj >= 100 {
        return Some((
            600,
            if org >= 100 || !k.is_accepting_events {
                "organization"
            } else {
                "project"
            },
        ));
    }
    if (org > 0 || proj > 0) && !(accepts(org) && accepts(proj)) {
        return Some((
            retry_after(org.max(proj)),
            if org >= proj { "organization" } else { "project" },
        ));
    }
    if let (Some(count), Some(window)) = (k.rate_limit_count, k.rate_limit_window)
        && count > 0
        && window > 0
    {
        let now = Utc::now().timestamp() as u64;
        let window = window as u64;
        let index = now / window;
        let mut w = app.windows.lock().unwrap_or_else(|e| e.into_inner());
        let slot = w.entry(k.public_key).or_insert((index, 0));
        if slot.0 != index {
            *slot = (index, 0);
        }
        slot.1 += 1;
        if slot.1 > count as u32 {
            return Some(((index + 1) * window - now, "key"));
        }
    }
    None
}

fn too_many_envelope(secs: u64, scope: &str, reason: &str) -> Response {
    let mut r = respond(StatusCode::TOO_MANY_REQUESTS, CT_HTML, "Too Many Requests".into());
    let limits = if reason.is_empty() {
        format!("{secs}::{scope}")
    } else {
        format!("{secs}::{scope}:{reason}")
    };
    r.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from(secs));
    if let Ok(v) = HeaderValue::from_str(&limits) {
        r.headers_mut().insert("x-sentry-rate-limits", v);
    }
    r
}

fn too_many_ninja(secs: u64, scope: &str, reason: &str) -> Response {
    let mut r = json_resp(
        StatusCode::TOO_MANY_REQUESTS,
        CT_NINJA,
        &json!({"message": "Please retry later"}),
    );
    let limits = if reason.is_empty() {
        format!("{secs}::{scope}")
    } else {
        format!("{secs}::{scope}:{reason}")
    };
    r.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from(secs));
    if let Ok(v) = HeaderValue::from_str(&limits) {
        r.headers_mut().insert("x-sentry-rate-limits", v);
    }
    r
}

fn detail(status: StatusCode, ct: &'static str, msg: &str) -> Response {
    json_resp(status, ct, &json!({"detail": msg}))
}

fn ninja_errors(errors: Vec<Value>) -> Response {
    json_resp(StatusCode::UNPROCESSABLE_ENTITY, CT_NINJA, &json!({"detail": errors}))
}

fn missing(loc: &[&str]) -> Value {
    let mut full = vec!["body", "payload"];
    full.extend_from_slice(loc);
    json!({"loc": full, "msg": "Field required", "type": "missing"})
}

struct Ctx {
    project: i64,
    headers: HeaderMap,
    query: Option<String>,
    peer: Option<SocketAddr>,
}

impl Ctx {
    fn raw_key(&self) -> Option<String> {
        extract_key(&RequestAuth {
            query: self.query.as_deref(),
            authorization: header_str(&self.headers, "authorization"),
            x_sentry_auth: header_str(&self.headers, "x-sentry-auth"),
        })
    }

    fn encoding(&self) -> Option<&str> {
        header_str(&self.headers, "content-encoding")
    }

    fn client_ip(&self, key: &KeyInfo) -> Option<String> {
        rt_protocol::ip::client_ip(
            self.peer.map(|p| p.ip()),
            header_str(&self.headers, "x-forwarded-for"),
            key.scrub_ip_addresses,
        )
    }
}

/// Lista para recibir: Postgres responde. Aun sin Postgres la ingesta sigue (al spool); esto es para quien vigila.
async fn readyz(State(app): State<Arc<App>>, req: Request) -> Response {
    if !internal_request(&app, &req) {
        return respond(StatusCode::NOT_FOUND, CT_HTML, "Not Found".into());
    }
    let db = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        let c = app.store.pool().get().await.map_err(|e| e.to_string())?;
        c.query_one("SELECT 1", &[]).await.map_err(|e| e.to_string())?;
        Ok::<(), String>(())
    })
    .await
    .unwrap_or_else(|_| Err("sin respuesta en 2 s".into()));
    let (items, _) = app.queue.len();
    let body = json!({
        "database": db.as_ref().map(|_| "ok".to_string()).unwrap_or_else(|e| e.clone()),
        "queue_items": items,
        "spool_files": crate::worker::spool_files(&app),
    });
    let status = if db.is_ok() {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    json_resp(status, CT_JSON, &body)
}

/// `/metrics` y `/readyz`: con el token de `RT_METRICS_TOKEN`, o directo desde la misma máquina (sin cabeceras de
/// proxy). Si no, 404. Detrás de nginx hace falta que el proxy mande `X-Forwarded-For` o `X-Real-IP`.
fn internal_request(app: &App, req: &Request) -> bool {
    let h = req.headers();
    let proxied = ["x-forwarded-for", "x-real-ip", "forwarded"]
        .iter()
        .any(|k| h.contains_key(*k));
    let peer_local = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .is_none_or(|c| c.0.ip().is_loopback());
    let token_ok = match (&app.config.metrics_token, header_str(h, "authorization")) {
        (Some(want), Some(got)) => got
            .strip_prefix("Bearer ")
            .is_some_and(|g| rt_store::sha256_hex(g) == rt_store::sha256_hex(want)),
        _ => false,
    };
    token_ok || (!proxied && peer_local)
}

async fn metrics(State(app): State<Arc<App>>, req: Request) -> Response {
    if !internal_request(&app, &req) {
        return respond(StatusCode::NOT_FOUND, CT_HTML, "Not Found".into());
    }
    let (queue_items, queue_bytes) = app.queue.len();
    let body = app.metrics.render(&crate::metrics::Gauges {
        accepted: app.queue.accepted.load(std::sync::atomic::Ordering::Relaxed),
        queue_items,
        queue_bytes,
        spool_files: crate::worker::spool_files(&app),
        mirror: app.mirror.as_ref().map_or((0, 0, 0), |m| {
            use std::sync::atomic::Ordering::Relaxed;
            let c = &m.counters;
            (c.sent.load(Relaxed), c.failed.load(Relaxed), c.dropped.load(Relaxed))
        }),
    });
    respond(StatusCode::OK, "text/plain; version=0.0.4; charset=utf-8", body)
}

/// KiB que puede llegar a ocupar una petición de ingesta: el cuerpo crudo (lo declarado, o el máximo si no se
/// declara) y, si viene comprimido, lo descomprimido. Nunca más que el presupuesto entero, para que siempre quepa sola.
fn ingest_cost(app: &App, h: &HeaderMap, exact: Option<u64>) -> u32 {
    // `Content-Length`, o el tamaño exacto del cuerpo si ya se conoce; sin ninguno (chunked), el máximo.
    let raw = header_str(h, "content-length")
        .and_then(|v| v.trim().parse::<usize>().ok())
        .or_else(|| exact.and_then(|n| usize::try_from(n).ok()))
        .map_or(app.config.max_raw_body, |n| n.min(app.config.max_raw_body));
    // Lo descomprimido se estima en 8 veces lo comprimido (JSON típico), con el tope de `max_unzipped`. No se cobra
    // el tope completo: la descompresión y el procesamiento corren sin soltar el hilo, así que a la vez solo hay
    // tantos cuerpos descomprimidos como hilos (`RT_THREADS`); cobrar 5 MB por petición rechazaba con 429 la mitad de
    // la carga mixta con 100 conexiones (benchmark de M1, 7-dic-2026).
    let compressed = header_str(h, "content-encoding").is_some_and(|e| !e.trim().eq_ignore_ascii_case("identity"));
    let unzipped = if compressed {
        raw.saturating_mul(8).min(app.config.max_unzipped as usize)
    } else {
        raw
    };
    let kib = ((raw + unzipped) >> 10).max(1);
    let total = (app.config.ingest_memory >> 10).max(1);
    kib.min(total).try_into().unwrap_or(u32::MAX)
}

async fn ingest(route: Route, state: State<Arc<App>>, project: Path<String>, req: Request) -> Response {
    let app = state.0.clone();
    let cost = ingest_cost(&app, req.headers(), axum::body::HttpBody::size_hint(req.body()).exact());
    let Ok(Ok(_budget)) = tokio::time::timeout(app.config.ingest_wait, app.ingest_budget.acquire_many(cost)).await
    else {
        app.metrics.rejected(429);
        let mut r = respond(
            StatusCode::TOO_MANY_REQUESTS,
            CT_JSON,
            r#"{"detail":"Busy, retry later"}"#.into(),
        );
        r.headers_mut()
            .insert(header::RETRY_AFTER, HeaderValue::from(QUEUE_RETRY_AFTER));
        return r;
    };
    let req = match &app.mirror {
        Some(m) => {
            // Se lee el cuerpo una vez para la copia y se vuelve a armar la petición para el camino normal.
            let (parts, body) = req.into_parts();
            let raw = match axum::body::to_bytes(body, app.config.max_raw_body).await {
                Ok(b) => b,
                Err(_) => {
                    app.metrics.rejected(413);
                    return respond(StatusCode::PAYLOAD_TOO_LARGE, CT_HTML, RAW_TOO_BIG.into());
                }
            };
            let path = parts.uri.path_and_query().map_or("/", |p| p.as_str());
            let peer = parts.extensions.get::<ConnectInfo<SocketAddr>>().map(|c| c.0.ip());
            m.send(&parts.method, path, &parts.headers, peer, raw.clone());
            Request::from_parts(parts, Body::from(raw))
        }
        None => req,
    };
    let r = ingest_inner(route, state, project, req).await;
    if r.status().as_u16() >= 400 {
        app.metrics.rejected(r.status().as_u16());
    }
    r
}

async fn ingest_inner(
    route: Route,
    State(app): State<Arc<App>>,
    Path(project): Path<String>,
    req: Request,
) -> Response {
    // `<int:project_id>` de Django: solo dígitos; si no, la ruta no existe.
    if project.is_empty() || !project.bytes().all(|b| b.is_ascii_digit()) {
        return respond(StatusCode::NOT_FOUND, CT_HTML, "Not Found".into());
    }
    let project_id = project.parse::<i64>().ok();
    let ctx = Ctx {
        project: project_id.unwrap_or(-1),
        query: req.uri().query().map(str::to_owned),
        peer: req.extensions().get::<ConnectInfo<SocketAddr>>().map(|c| c.0),
        headers: req.headers().clone(),
    };
    let method = req.method().clone();
    let body = req.into_body();
    match route {
        Route::Envelope | Route::Minidump => {
            if method != Method::POST {
                return detail(StatusCode::METHOD_NOT_ALLOWED, CT_JSON, "Method not allowed");
            }
            if project_id.is_none() {
                return detail(StatusCode::FORBIDDEN, CT_JSON, "Invalid DSN");
            }
            if route == Route::Minidump {
                minidump(&app, ctx, body).await
            } else {
                envelope_route(&app, ctx, body).await
            }
        }
        Route::Store | Route::Security => {
            if method != Method::POST {
                let mut r = respond(StatusCode::METHOD_NOT_ALLOWED, CT_HTML, "Method not allowed".into());
                r.headers_mut().insert(header::ALLOW, HeaderValue::from_static("POST"));
                return r;
            }
            let key = match project_id {
                None => Err(AuthError::Malformed("Invalid project ID")),
                Some(p) => resolve(&app, p, ctx.raw_key().as_deref()).await,
            };
            let key = match key {
                Ok(k) => k,
                Err(AuthError::Missing) => {
                    return detail(
                        StatusCode::UNAUTHORIZED,
                        CT_NINJA,
                        "Unable to find authentication information",
                    );
                }
                Err(AuthError::Malformed(m)) => return ninja_errors(vec![json!({"message": m})]),
                Err(AuthError::Denied) => return detail(StatusCode::UNAUTHORIZED, CT_NINJA, "Invalid DSN"),
            };
            if let Some((secs, scope)) = throttled(&app, &key) {
                app.outcomes.add(key.project_id, "error", "rate_limited", "throttle");
                return too_many_ninja(secs, scope, "");
            }
            let raw = match axum::body::to_bytes(body, app.config.max_raw_body).await {
                Ok(b) => b,
                Err(_) => return respond(StatusCode::PAYLOAD_TOO_LARGE, "text/plain", RAW_TOO_BIG.into()),
            };
            let body = match envelope::decompress(ctx.encoding(), &raw, app.config.max_unzipped) {
                Ok(b) => b,
                Err(FrameError::TooBig) => {
                    return detail(StatusCode::PAYLOAD_TOO_LARGE, CT_NINJA, "Request body too large");
                }
                Err(_) => return detail(StatusCode::BAD_REQUEST, CT_NINJA, "Invalid compressed request body"),
            };
            if route == Route::Store {
                store(&app, &ctx, &key, &body)
            } else {
                security(&app, &ctx, &key, &body)
            }
        }
    }
}

async fn envelope_route(app: &App, ctx: Ctx, body: Body) -> Response {
    let raw_key = ctx.raw_key();
    // Con credencial en la petición se autentica antes de leer el cuerpo, como GlitchTip.
    let mut key = None;
    if raw_key.is_some() {
        match resolve(app, ctx.project, raw_key.as_deref()).await {
            Ok(k) => key = Some(k),
            Err(AuthError::Malformed(_)) => return detail(StatusCode::FORBIDDEN, CT_JSON, "Invalid DSN"),
            Err(_) => return detail(StatusCode::FORBIDDEN, CT_JSON, "Denied"),
        }
    }
    if let Some((secs, scope)) = key.as_ref().and_then(|k| throttled(app, k)) {
        app.outcomes.add(ctx.project, "error", "rate_limited", "throttle");
        return too_many_envelope(secs, scope, "");
    }
    let raw = match axum::body::to_bytes(body, app.config.max_raw_body).await {
        Ok(b) => b,
        Err(_) => return respond(StatusCode::PAYLOAD_TOO_LARGE, CT_HTML, RAW_TOO_BIG.into()),
    };
    let parsed = envelope::parse(
        ctx.encoding(),
        &raw,
        app.config.max_unzipped,
        envelope::DEFAULT_MAX_ITEMS,
    );
    let header_value = parsed
        .as_ref()
        .ok()
        .and_then(|e| serde_json::from_slice::<Value>(&e.header).ok());
    let header = header_value.as_ref().map(rt_protocol::header::validate);
    let key = match key {
        Some(k) => k,
        None => {
            // Divergencia 2 (modo túnel): la llave puede venir en el `dsn` de la cabecera del envelope.
            let dsn_key = header
                .as_ref()
                .and_then(|h| h.as_ref().ok())
                .and_then(|h| h.dsn.as_deref())
                .and_then(key_from_dsn);
            match resolve(app, ctx.project, dsn_key.as_deref()).await {
                Ok(k) => k,
                Err(AuthError::Malformed(_)) => return detail(StatusCode::FORBIDDEN, CT_JSON, "Invalid DSN"),
                Err(_) => return detail(StatusCode::FORBIDDEN, CT_JSON, "Denied"),
            }
        }
    };
    if raw_key.is_none()
        && let Some((secs, scope)) = throttled(app, &key)
    {
        app.outcomes.add(key.project_id, "error", "rate_limited", "throttle");
        return too_many_envelope(secs, scope, "");
    }
    let env = match parsed {
        Ok(e) => e,
        Err(FrameError::TooBig) => {
            return respond(
                StatusCode::PAYLOAD_TOO_LARGE,
                CT_HTML,
                "decompressed envelope exceeded the configured size limit".into(),
            );
        }
        Err(_) => return detail(StatusCode::BAD_REQUEST, CT_JSON, "Invalid envelope header"),
    };
    let header = match header {
        Some(Ok(h)) => h,
        _ => return detail(StatusCode::BAD_REQUEST, CT_JSON, "Invalid envelope header"),
    };
    let received = Utc::now();
    let client_ip = ctx.client_ip(&key);
    let header_event_id = header.event_id.as_deref().and_then(|h| Uuid::parse_str(h).ok());
    for item in env.items {
        let category: &'static str = match item.item_type.as_deref() {
            Some("event") => {
                let event_id = peek_event_id(&item.payload)
                    .or(header_event_id)
                    .unwrap_or_else(Uuid::new_v4);
                if !app.dedup.insert(key.project_id, event_id) {
                    app.outcomes.add(key.project_id, "error", "filtered", "duplicate");
                    continue;
                }
                let incoming = Incoming {
                    kind: Kind::Event,
                    project_id: key.project_id,
                    organization_id: key.organization_id,
                    received,
                    payload: item.payload,
                    event_id,
                    client_ip: client_ip.clone(),
                };
                if app.queue.push(incoming).is_err() {
                    app.dedup.remove(key.project_id, event_id);
                    app.outcomes.add(key.project_id, "error", "rate_limited", "queue_full");
                    return too_many_envelope(QUEUE_RETRY_AFTER, "organization", "queue_full");
                }
                continue;
            }
            Some("transaction") => "transaction",
            Some(t @ ("user_report" | "feedback")) => {
                let Some(data) = crate::process::user_report_data(t, &item.payload) else {
                    app.outcomes.add(key.project_id, "user_report", "invalid", "payload");
                    continue;
                };
                let incoming = Incoming {
                    kind: Kind::UserReport,
                    project_id: key.project_id,
                    organization_id: key.organization_id,
                    received,
                    payload: serde_json::to_vec(&data).unwrap_or_default(),
                    event_id: Uuid::nil(),
                    client_ip: None,
                };
                if app.queue.push(incoming).is_err() {
                    app.outcomes
                        .add(key.project_id, "user_report", "rate_limited", "queue_full");
                    return too_many_envelope(QUEUE_RETRY_AFTER, "organization", "queue_full");
                }
                app.outcomes.add(key.project_id, "user_report", "accepted", "");
                continue;
            }
            Some("session") | Some("sessions") => "session",
            Some("client_report") => "client_report",
            Some("attachment") => "attachment",
            Some("check_in") => "monitor",
            Some("log") | Some("otel_log") => "log",
            Some("span") => "span",
            Some(
                t @ ("profile" | "profile_chunk" | "replay_event" | "replay_recording" | "replay_video"
                | "trace_metric"),
            ) => {
                let category = match t {
                    "profile" => "profile",
                    "profile_chunk" => "profile_chunk",
                    "trace_metric" => "trace_metric",
                    _ => "replay",
                };
                app.outcomes.add(key.project_id, category, "dropped", "unsupported");
                continue;
            }
            _ => {
                // Divergencia 1: un ítem desconocido se salta y se sigue con el resto.
                app.outcomes.add(key.project_id, "unknown", "dropped", "unknown_item");
                continue;
            }
        };
        app.outcomes.add(key.project_id, category, "accepted", "");
    }
    let body = match &header.event_id {
        Some(id) => json!({"id": id}),
        None => json!({}),
    };
    json_resp(StatusCode::OK, CT_JSON, &body)
}

fn peek_event_id(payload: &[u8]) -> Option<Uuid> {
    #[derive(serde::Deserialize)]
    struct Peek {
        event_id: Option<Value>,
    }
    let p: Peek = serde_json::from_slice(payload).ok()?;
    let id = rt_protocol::header::parse_uuid(p.event_id?.as_str()?)?;
    Uuid::parse_str(&id).ok()
}

fn store(app: &App, ctx: &Ctx, key: &KeyInfo, body: &[u8]) -> Response {
    if body.is_empty() {
        return ninja_errors(vec![missing(&[])]);
    }
    let Ok(value) = serde_json::from_slice::<Value>(body) else {
        return detail(StatusCode::BAD_REQUEST, CT_NINJA, "Cannot parse request body");
    };
    let event_id = match value.get("event_id") {
        None | Some(Value::Null) => return ninja_errors(vec![missing(&["event_id"])]),
        Some(Value::String(s)) => rt_protocol::header::parse_uuid(s).and_then(|h| Uuid::parse_str(&h).ok()),
        Some(_) => None,
    };
    let Some(event_id) = event_id else {
        return ninja_errors(vec![
            json!({"loc": ["body", "payload", "event_id"], "msg": "Input should be a valid UUID", "type": "uuid_parsing"}),
        ]);
    };
    if let Err(rt_protocol::event::Rejected(field)) = rt_protocol::event::normalize(&value) {
        return ninja_errors(vec![
            json!({"loc": ["body", "payload", field], "msg": "Invalid input", "type": "value_error"}),
        ]);
    }
    if !app.dedup.insert(key.project_id, event_id) {
        app.outcomes.add(key.project_id, "error", "filtered", "duplicate");
        return ninja_errors(vec![json!({"message": "Duplicate event id"})]);
    }
    let incoming = Incoming {
        kind: Kind::Event,
        project_id: key.project_id,
        organization_id: key.organization_id,
        received: Utc::now(),
        payload: body.to_vec(),
        event_id,
        client_ip: ctx.client_ip(key),
    };
    if app.queue.push(incoming).is_err() {
        app.dedup.remove(key.project_id, event_id);
        app.outcomes.add(key.project_id, "error", "rate_limited", "queue_full");
        return too_many_ninja(QUEUE_RETRY_AFTER, "organization", "queue_full");
    }
    let hex = event_id.simple().to_string();
    // Divergencia 14: `{"id", "event_id"}` en lugar de `{"event_id", "task_id"}`.
    json_resp(StatusCode::OK, CT_NINJA, &json!({"id": hex, "event_id": hex}))
}

fn security(app: &App, ctx: &Ctx, key: &KeyInfo, body: &[u8]) -> Response {
    if body.is_empty() {
        return ninja_errors(vec![missing(&[])]);
    }
    let Ok(value) = serde_json::from_slice::<Value>(body) else {
        return detail(StatusCode::BAD_REQUEST, CT_NINJA, "Cannot parse request body");
    };
    let Some(report) = value.get("csp-report").and_then(Value::as_object) else {
        return ninja_errors(vec![missing(&["csp-report"])]);
    };
    let mut errors = Vec::new();
    for (_, alias) in crate::process::CSP_FIELDS.iter().take(7) {
        let required = !matches!(*alias, "script-sample");
        if required && !report.contains_key(*alias) {
            errors.push(missing(&["csp-report", alias]));
        }
    }
    if let Some(d) = report.get("disposition")
        && !matches!(d.as_str(), Some("enforce" | "report"))
    {
        errors.push(json!({"loc": ["body", "payload", "csp-report", "disposition"],
                           "msg": "Input should be 'enforce' or 'report'", "type": "literal_error"}));
    }
    if !errors.is_empty() {
        return ninja_errors(errors);
    }
    let incoming = Incoming {
        kind: Kind::Csp,
        project_id: key.project_id,
        organization_id: key.organization_id,
        received: Utc::now(),
        payload: serde_json::to_vec(report).unwrap_or_default(),
        event_id: Uuid::new_v4(),
        client_ip: ctx.client_ip(key),
    };
    if app.queue.push(incoming).is_err() {
        app.outcomes
            .add(key.project_id, "security", "rate_limited", "queue_full");
        return too_many_ninja(QUEUE_RETRY_AFTER, "organization", "queue_full");
    }
    respond(StatusCode::CREATED, CT_HTML, String::new())
}

/// Minidumps: fase tardía y opcional. Mientras tanto se autentica, se responde 200 y se cuenta el descarte.
async fn minidump(app: &App, ctx: Ctx, body: Body) -> Response {
    let key = match resolve(app, ctx.project, ctx.raw_key().as_deref()).await {
        Ok(k) => k,
        Err(AuthError::Malformed(_)) => return detail(StatusCode::FORBIDDEN, CT_JSON, "Invalid DSN"),
        Err(_) => return detail(StatusCode::FORBIDDEN, CT_JSON, "Denied"),
    };
    if axum::body::to_bytes(body, app.config.max_raw_body).await.is_err() {
        return respond(StatusCode::PAYLOAD_TOO_LARGE, CT_HTML, RAW_TOO_BIG.into());
    }
    app.outcomes
        .add(key.project_id, "error", "dropped", "minidump_unsupported");
    json_resp(
        StatusCode::OK,
        CT_JSON,
        &json!({"id": Uuid::new_v4().simple().to_string()}),
    )
}
