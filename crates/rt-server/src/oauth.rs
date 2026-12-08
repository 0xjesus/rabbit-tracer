//! OAuth 2.1 del MCP con registro dinámico (RFC 7591), PKCE S256, refresco con rotación y revocación: el
//! comportamiento del SDK de MCP para Python 1.27.0 (MIT) con el proveedor de GlitchTip 6.2.6 (`apps/oauth`). La
//! prueba diferencial está en `compat/oauth/`.
//!
//! Divergencias (BITACORA, fase 2):
//! - El pedido de autorización se guarda en la base con un id al azar (`?data=<id>`) en vez de firmarlo con la
//!   `SECRET_KEY`; vence igual, a los 10 minutos.
//! - Revocar un access token sí lo invalida. En GlitchTip no hace nada: compara el id del cliente con el id del
//!   usuario, que nunca coinciden, y el token sigue sirviendo hasta que vence (8 h).
//! - La pantalla de inicio de sesión y la de consentimiento son propias.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use rt_protocol::py;
use rt_store::{Scopes, random_hex, sha256_hex};
use serde_json::{Map, Value, json};

use crate::App;

/// Scopes que anuncia el registro de clientes (`apps/mcp/server.py`): válidos y por defecto.
pub const MCP_SCOPES: [&str; 4] = ["org:read", "project:read", "event:read", "event:write"];
const ACCESS_LIFETIME: i64 = 28_800;
const REFRESH_LIFETIME: i64 = 30 * 86_400;
const CODE_LIFETIME: i64 = 300;
const REQUEST_LIFETIME: i64 = 600;
const SESSION_LIFETIME: i64 = 14 * 86_400;
const SESSION_COOKIE: &str = "sessionid";
const CSRF_COOKIE: &str = "csrftoken";
const MFA_COOKIE: &str = "rt_mfa";

fn base(app: &App) -> String {
    app.config.public_url.trim_end_matches('/').to_string()
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

/// `PydanticJSONResponse`: JSON compacto sin los campos nulos.
fn sdk_json(status: StatusCode, v: Value, extra: &[(&'static str, &'static str)]) -> Response {
    let v = match v {
        Value::Object(m) => Value::Object(m.into_iter().filter(|(_, x)| !x.is_null()).collect()),
        other => other,
    };
    let mut r = (status, [(header::CONTENT_TYPE, "application/json")], v.to_string()).into_response();
    for (k, val) in extra {
        r.headers_mut().insert(*k, HeaderValue::from_static(val));
    }
    r
}

fn redirect(location: &str, extra: &[(&'static str, &'static str)]) -> Response {
    let mut r = StatusCode::FOUND.into_response();
    if let Ok(v) = HeaderValue::from_str(location) {
        r.headers_mut().insert(header::LOCATION, v);
    }
    for (k, val) in extra {
        r.headers_mut().insert(*k, HeaderValue::from_static(val));
    }
    r
}

pub(crate) fn server_error(e: rt_store::Error) -> Response {
    eprintln!("oauth: error de base de datos: {e}");
    (StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error").into_response()
}

/// Parámetros de un formulario o una query, como `MultiDict.get` de Starlette: el último valor gana.
pub(crate) struct Params(Vec<(String, String)>);

impl Params {
    pub(crate) fn parse(s: &str) -> Self {
        Params(py::parse_qsl(s, true))
    }
    pub(crate) fn get(&self, k: &str) -> Option<&str> {
        self.0.iter().rev().find(|(key, _)| key == k).map(|(_, v)| v.as_str())
    }
    pub(crate) fn get_all<'a>(&'a self, k: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.0.iter().filter(move |(key, _)| key == k).map(|(_, v)| v.as_str())
    }
    fn has(&self, k: &str) -> bool {
        self.0.iter().any(|(key, _)| key == k)
    }
}

// ---------- URLs como `AnyUrl` de pydantic ----------

/// Valida y normaliza una URL como `AnyUrl`: esquema y host en minúsculas, sin el puerto por defecto, y `/` como
/// ruta si no trae. El error es el texto de pydantic.
pub fn any_url(s: &str, http_only: bool) -> Result<String, &'static str> {
    let Some((scheme, rest)) = s.split_once("://") else {
        return Err("Input should be a valid URL, relative URL without a base");
    };
    if scheme.is_empty() || !scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)) {
        return Err("Input should be a valid URL, relative URL without a base");
    }
    let scheme = scheme.to_ascii_lowercase();
    if http_only && scheme != "http" && scheme != "https" {
        return Err("URL scheme should be 'http' or 'https'");
    }
    let split = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(split);
    let (userinfo, hostport) = match authority.rsplit_once('@') {
        Some((u, h)) => (Some(u), h),
        None => (None, authority),
    };
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) if !h.ends_with(']') || hostport.starts_with('[') => {
            if !p.is_empty() && !p.chars().all(|c| c.is_ascii_digit()) {
                return Err("Input should be a valid URL, invalid port number");
            }
            (h, (!p.is_empty()).then_some(p))
        }
        _ => (hostport, None),
    };
    let special = matches!(scheme.as_str(), "http" | "https" | "ws" | "wss" | "ftp");
    if special && host.is_empty() {
        return Err("Input should be a valid URL, empty host");
    }
    let default_port = match scheme.as_str() {
        "http" | "ws" => Some("80"),
        "https" | "wss" => Some("443"),
        "ftp" => Some("21"),
        _ => None,
    };
    let mut out = format!("{scheme}://");
    if let Some(u) = userinfo {
        out.push_str(u);
        out.push('@');
    }
    out.push_str(&host.to_ascii_lowercase());
    if let Some(p) = port.filter(|p| Some(*p) != default_port) {
        out.push(':');
        out.push_str(p.trim_start_matches('0'));
    }
    if special && !tail.starts_with('/') {
        out.push('/');
    }
    out.push_str(tail);
    Ok(out)
}

// ---------- Metadatos ----------

pub(crate) async fn server_metadata(State(app): State<Arc<App>>) -> Response {
    let b = base(&app);
    sdk_json(
        StatusCode::OK,
        json!({
            "issuer": format!("{b}/mcp"),
            "authorization_endpoint": format!("{b}/mcp/authorize"),
            "token_endpoint": format!("{b}/mcp/token"),
            "registration_endpoint": format!("{b}/mcp/register"),
            "scopes_supported": MCP_SCOPES,
            "response_types_supported": ["code"],
            "grant_types_supported": ["authorization_code", "refresh_token"],
            "token_endpoint_auth_methods_supported": ["client_secret_post", "client_secret_basic"],
            "revocation_endpoint": format!("{b}/mcp/revoke"),
            "revocation_endpoint_auth_methods_supported": ["client_secret_post", "client_secret_basic"],
            "code_challenge_methods_supported": ["S256"],
        }),
        &[("cache-control", "public, max-age=3600")],
    )
}

pub(crate) async fn resource_metadata(State(app): State<Arc<App>>) -> Response {
    let b = base(&app);
    sdk_json(
        StatusCode::OK,
        json!({
            "resource": format!("{b}/mcp"),
            "authorization_servers": [format!("{b}/mcp")],
            "bearer_methods_supported": ["header"],
        }),
        &[("cache-control", "public, max-age=3600")],
    )
}

// ---------- Registro (RFC 7591) ----------

fn reg_error(desc: &str) -> Response {
    sdk_json(
        StatusCode::BAD_REQUEST,
        json!({"error": "invalid_client_metadata", "error_description": desc}),
        &[],
    )
}

/// Valida el cuerpo como `OAuthClientMetadata`; devuelve los errores como los junta `stringify_pydantic_error`.
fn client_metadata(body: &Value) -> Result<Map<String, Value>, String> {
    let Some(obj) = body.as_object() else {
        return Err(": Input should be a valid dictionary or instance of OAuthClientMetadata".into());
    };
    let mut errors: Vec<String> = Vec::new();
    let mut out = Map::new();
    match obj.get("redirect_uris") {
        None => errors.push("redirect_uris: Field required".into()),
        Some(Value::Null) => {
            out.insert("redirect_uris".into(), Value::Null);
        }
        Some(Value::Array(items)) => {
            let mut uris = Vec::new();
            for (i, it) in items.iter().enumerate() {
                match it.as_str() {
                    None => errors.push(format!("redirect_uris.{i}: URL input should be a string or URL")),
                    Some(s) => match any_url(s, false) {
                        Ok(u) => uris.push(json!(u)),
                        Err(e) => errors.push(format!("redirect_uris.{i}: {e}")),
                    },
                }
            }
            if items.is_empty() {
                errors.push("redirect_uris: List should have at least 1 item after validation, not 0".into());
            }
            out.insert("redirect_uris".into(), Value::Array(uris));
        }
        Some(_) => errors.push("redirect_uris: Input should be a valid list".into()),
    }
    match obj.get("token_endpoint_auth_method") {
        None | Some(Value::Null) => {}
        Some(Value::String(s)) if ["none", "client_secret_post", "client_secret_basic", "private_key_jwt"].contains(&s.as_str()) => {
            out.insert("token_endpoint_auth_method".into(), json!(s));
        }
        Some(_) => errors.push(
            "token_endpoint_auth_method: Input should be 'none', 'client_secret_post', 'client_secret_basic' or 'private_key_jwt'"
                .into(),
        ),
    }
    for (field, default) in [
        ("grant_types", json!(["authorization_code", "refresh_token"])),
        ("response_types", json!(["code"])),
    ] {
        match obj.get(field) {
            None => {
                out.insert(field.into(), default);
            }
            Some(Value::Array(items)) => {
                for (i, it) in items.iter().enumerate() {
                    if !it.is_string() {
                        errors.push(format!("{field}.{i}: Input should be a valid string"));
                    }
                }
                out.insert(field.into(), Value::Array(items.clone()));
            }
            Some(_) => errors.push(format!("{field}: Input should be a valid list")),
        }
    }
    for field in ["scope", "client_name"] {
        match obj.get(field) {
            None | Some(Value::Null) => {}
            Some(Value::String(s)) => {
                out.insert(field.into(), json!(s));
            }
            Some(_) => errors.push(format!("{field}: Input should be a valid string")),
        }
    }
    for field in ["client_uri", "logo_uri"] {
        url_field(obj, field, &mut out, &mut errors);
    }
    match obj.get("contacts") {
        None | Some(Value::Null) => {}
        Some(Value::Array(items)) if items.iter().all(Value::is_string) => {
            out.insert("contacts".into(), Value::Array(items.clone()));
        }
        Some(Value::Array(_)) => errors.push("contacts.0: Input should be a valid string".into()),
        Some(_) => errors.push("contacts: Input should be a valid list".into()),
    }
    for field in ["tos_uri", "policy_uri", "jwks_uri"] {
        url_field(obj, field, &mut out, &mut errors);
    }
    if let Some(j) = obj.get("jwks").filter(|v| !v.is_null()) {
        out.insert("jwks".into(), j.clone());
    }
    for field in ["software_id", "software_version"] {
        match obj.get(field) {
            None | Some(Value::Null) => {}
            Some(Value::String(s)) => {
                out.insert(field.into(), json!(s));
            }
            Some(_) => errors.push(format!("{field}: Input should be a valid string")),
        }
    }
    if errors.is_empty() {
        Ok(out)
    } else {
        Err(errors.join("\n"))
    }
}

fn url_field(obj: &Map<String, Value>, field: &str, out: &mut Map<String, Value>, errors: &mut Vec<String>) {
    match obj.get(field) {
        None | Some(Value::Null) => {}
        Some(Value::String(s)) => match any_url(s, true) {
            Ok(u) => {
                out.insert(field.into(), json!(u));
            }
            Err(e) => errors.push(format!("{field}: {e}")),
        },
        Some(_) => errors.push(format!("{field}: URL input should be a string or URL")),
    }
}

pub(crate) async fn register(State(app): State<Arc<App>>, body: Bytes) -> Response {
    let Ok(body) = serde_json::from_slice::<Value>(&body) else {
        return reg_error("Invalid JSON");
    };
    let mut meta = match client_metadata(&body) {
        Ok(m) => m,
        Err(e) => return reg_error(&e),
    };
    let method = meta
        .get("token_endpoint_auth_method")
        .and_then(Value::as_str)
        .unwrap_or("client_secret_post")
        .to_string();
    meta.insert("token_endpoint_auth_method".into(), json!(method));
    let secret = (method != "none").then(|| random_hex(32));
    match meta.get("scope").and_then(Value::as_str) {
        None => {
            meta.insert("scope".into(), json!(MCP_SCOPES.join(" ")));
        }
        Some(scope) => {
            let bad: Vec<&str> = scope
                .split_whitespace()
                .filter(|s| !MCP_SCOPES.contains(s))
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .collect();
            if !bad.is_empty() {
                return reg_error(&format!("Requested scopes are not valid: {}", bad.join(", ")));
            }
        }
    }
    let has = |field: &str, v: &str| {
        meta.get(field)
            .and_then(Value::as_array)
            .is_some_and(|a| a.iter().any(|x| x == v))
    };
    if !(has("grant_types", "authorization_code") && has("grant_types", "refresh_token")) {
        return reg_error("grant_types must be authorization_code and refresh_token");
    }
    if !has("response_types", "code") {
        return reg_error("response_types must include 'code' for authorization_code grant");
    }
    let client_id = uuid::Uuid::new_v4().to_string();
    let issued = now();
    // Orden de `OAuthClientInformationFull`: los metadatos y luego los datos del cliente.
    let order = [
        "redirect_uris",
        "token_endpoint_auth_method",
        "grant_types",
        "response_types",
        "scope",
        "client_name",
        "client_uri",
        "logo_uri",
        "contacts",
        "tos_uri",
        "policy_uri",
        "jwks_uri",
        "jwks",
        "software_id",
        "software_version",
    ];
    let mut info = Map::new();
    for k in order {
        if let Some(v) = meta.get(k).filter(|v| !v.is_null()) {
            info.insert(k.into(), v.clone());
        }
    }
    info.insert("client_id".into(), json!(client_id));
    let stored = Value::Object(info.clone());
    if let Some(s) = &secret {
        info.insert("client_secret".into(), json!(s));
    }
    info.insert("client_id_issued_at".into(), json!(issued));
    let res = app
        .store
        .exec_text(
            "INSERT INTO oauth_clients (client_id, client_secret_hash, client_name, redirect_uris, scope, client_info)
             VALUES ($1, NULLIF($2, ''), $3, coalesce((SELECT array_agg(x) FROM jsonb_array_elements_text($4::jsonb) x), '{}'),
                     $5, $6::jsonb)",
            &[
                client_id.clone(),
                secret.as_deref().map(sha256_hex).unwrap_or_default(),
                meta.get("client_name").and_then(Value::as_str).unwrap_or("").to_string(),
                meta.get("redirect_uris").cloned().unwrap_or(json!([])).to_string(),
                meta.get("scope").and_then(Value::as_str).unwrap_or("").to_string(),
                stored.to_string(),
            ],
        )
        .await;
    if let Err(e) = res {
        return server_error(e);
    }
    sdk_json(StatusCode::CREATED, Value::Object(info), &[])
}

/// Cliente registrado: `client_info` (sin el secreto) y el sha256 del secreto.
struct Client {
    id: String,
    info: Value,
    secret_hash: Option<String>,
}

impl Client {
    fn method(&self) -> &str {
        self.info["token_endpoint_auth_method"]
            .as_str()
            .unwrap_or("client_secret_post")
    }
    fn redirect_uris(&self) -> Option<Vec<String>> {
        self.info["redirect_uris"]
            .as_array()
            .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
    }
    /// `validate_redirect_uri`: la que viene debe estar registrada; sin ella, sirve la única registrada.
    fn validate_redirect(&self, given: Option<&str>) -> Result<String, String> {
        let uris = self.redirect_uris();
        match given {
            Some(u) => match &uris {
                Some(list) if list.iter().any(|x| x == u) => Ok(u.to_string()),
                _ => Err(format!("Redirect URI '{u}' not registered for client")),
            },
            None => match uris {
                Some(list) if list.len() == 1 => Ok(list[0].clone()),
                _ => Err("redirect_uri must be specified when client has multiple registered URIs".into()),
            },
        }
    }
    /// `validate_scope`: separa por un espacio y exige que cada uno esté en el scope registrado.
    fn validate_scope(&self, requested: Option<&str>) -> Result<Option<Vec<String>>, String> {
        let Some(r) = requested else { return Ok(None) };
        let allowed: Vec<&str> = self.info["scope"]
            .as_str()
            .map(|s| s.split(' ').collect())
            .unwrap_or_default();
        let list: Vec<String> = r.split(' ').map(str::to_owned).collect();
        for s in &list {
            if !allowed.contains(&s.as_str()) {
                return Err(format!("Client was not registered with scope {s}"));
            }
        }
        Ok(Some(list))
    }
}

async fn load_client(app: &App, id: &str) -> Result<Option<Client>, Response> {
    let row = app
        .store
        .row_json(
            "SELECT client_id, client_info, client_secret_hash FROM oauth_clients
             WHERE client_id = $1 AND (client_secret_expires_at IS NULL OR client_secret_expires_at >= extract(epoch FROM now()))",
            &[id.to_string()],
        )
        .await
        .map_err(server_error)?;
    Ok(row.map(|r| Client {
        id: r["client_id"].as_str().unwrap_or_default().to_string(),
        info: r["client_info"].clone(),
        secret_hash: r["client_secret_hash"].as_str().map(str::to_owned),
    }))
}

// ---------- Authorize ----------

/// `construct_redirect_uri`: la query de la URL registrada más los parámetros nuevos, con `urlencode`.
fn construct_redirect(base: &str, params: &[(&str, Option<&str>)]) -> String {
    let (head, query) = match base.split_once('?') {
        Some((h, q)) => (h, q.split('#').next().unwrap_or("")),
        None => (base.split('#').next().unwrap_or(base), ""),
    };
    let mut pairs: Vec<(String, String)> = Vec::new();
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    for (k, v) in py::parse_qsl(query, false) {
        match groups.iter_mut().find(|(g, _)| *g == k) {
            Some((_, vs)) => vs.push(v),
            None => groups.push((k, vec![v])),
        }
    }
    for (k, vs) in groups {
        for v in vs {
            pairs.push((k.clone(), v));
        }
    }
    for (k, v) in params {
        if let Some(v) = v {
            pairs.push((k.to_string(), v.to_string()));
        }
    }
    let q = py::urlencode(&pairs);
    if q.is_empty() {
        head.to_string()
    } else {
        format!("{head}?{q}")
    }
}

struct AuthorizeFail {
    error: &'static str,
    description: String,
    load_client: bool,
}

pub(crate) async fn authorize(State(app): State<Arc<App>>, method: Method, uri: Uri, body: Bytes) -> Response {
    let params = if method == Method::GET {
        Params::parse(uri.query().unwrap_or(""))
    } else {
        Params::parse(&String::from_utf8_lossy(&body))
    };
    let state = params.get("state").map(str::to_owned);
    let mut client: Option<Client> = None;
    let mut redirect_uri: Option<String> = None;
    let fail = match authorize_inner(&app, &params, &mut client, &mut redirect_uri).await {
        Ok(r) => return r,
        Err(f) => f,
    };
    // `error_response` del SDK: si hay cliente y una redirect válida, el error va en la redirect.
    if client.is_none()
        && fail.load_client
        && let Some(id) = params.get("client_id").filter(|s| !s.is_empty())
    {
        client = match load_client(&app, id).await {
            Ok(c) => c,
            Err(r) => return r,
        };
    }
    if redirect_uri.is_none()
        && let Some(c) = &client
    {
        let raw = if params.has("redirect_uri") {
            params.get("redirect_uri")
        } else {
            None
        };
        let parsed = match raw {
            Some(s) => any_url(s, false).ok().map(Some),
            None if params.has("redirect_uri") => None,
            None => Some(None),
        };
        if let Some(p) = parsed {
            redirect_uri = c.validate_redirect(p.as_deref()).ok();
        }
    }
    match (&redirect_uri, &client) {
        (Some(r), Some(_)) => redirect(
            &construct_redirect(
                r,
                &[
                    ("error", Some(fail.error)),
                    ("error_description", Some(&fail.description)),
                    ("state", state.as_deref()),
                ],
            ),
            &[("cache-control", "no-store")],
        ),
        _ => sdk_json(
            StatusCode::BAD_REQUEST,
            json!({"error": fail.error, "error_description": fail.description, "state": state}),
            &[("cache-control", "no-store")],
        ),
    }
}

async fn authorize_inner(
    app: &App,
    p: &Params,
    client_out: &mut Option<Client>,
    redirect_out: &mut Option<String>,
) -> Result<Response, AuthorizeFail> {
    // `AuthorizationRequest.model_validate`: errores en el orden de los campos.
    let mut errors: Vec<String> = Vec::new();
    let mut response_type_literal = false;
    if p.get("client_id").is_none() {
        errors.push("client_id: Field required".into());
    }
    let given_redirect = match p.get("redirect_uri") {
        None => None,
        Some(s) => match any_url(s, false) {
            Ok(u) => Some(u),
            Err(e) => {
                errors.push(format!("redirect_uri: {e}"));
                None
            }
        },
    };
    match p.get("response_type") {
        None => errors.push("response_type: Field required".into()),
        Some("code") => {}
        Some(_) => {
            errors.push("response_type: Input should be 'code'".into());
            response_type_literal = true;
        }
    }
    if p.get("code_challenge").is_none() {
        errors.push("code_challenge: Field required".into());
    }
    if let Some(m) = p.get("code_challenge_method")
        && m != "S256"
    {
        errors.push("code_challenge_method: Input should be 'S256'".into());
    }
    if !errors.is_empty() {
        return Err(AuthorizeFail {
            error: if response_type_literal {
                "unsupported_response_type"
            } else {
                "invalid_request"
            },
            description: errors.join("\n"),
            load_client: true,
        });
    }
    let client_id = p.get("client_id").unwrap_or_default();
    let client = match load_client(app, client_id).await {
        Ok(Some(c)) => c,
        Ok(None) => {
            return Err(AuthorizeFail {
                error: "invalid_request",
                description: format!("Client ID '{client_id}' not found"),
                load_client: false,
            });
        }
        Err(r) => return Ok(r),
    };
    let r = client.validate_redirect(given_redirect.as_deref());
    *client_out = Some(client);
    let redirect_uri = match r {
        Ok(r) => r,
        Err(e) => {
            return Err(AuthorizeFail {
                error: "invalid_request",
                description: e,
                load_client: true,
            });
        }
    };
    *redirect_out = Some(redirect_uri.clone());
    let client = client_out.as_ref().expect("cliente");
    let scopes = client.validate_scope(p.get("scope")).map_err(|e| AuthorizeFail {
        error: "invalid_scope",
        description: e,
        load_client: true,
    })?;
    // `GlitchTipOAuthProvider.authorize`: sin scopes pedidos, los registrados.
    let scopes: Vec<String> = match scopes {
        Some(s) if !s.is_empty() => s,
        _ => client.info["scope"]
            .as_str()
            .map(|s| s.split_whitespace().map(str::to_owned).collect())
            .unwrap_or_default(),
    };
    let data = json!({
        "client_id": client.id,
        "state": p.get("state"),
        "scopes": scopes,
        "code_challenge": p.get("code_challenge"),
        "redirect_uri": redirect_uri,
        "redirect_uri_provided_explicitly": given_redirect.is_some(),
        "resource": p.get("resource"),
    });
    let id = random_hex(32);
    app.store
        .exec_text(
            "INSERT INTO oauth_requests (id_hash, data, expires) VALUES ($1, $2::jsonb, now() + make_interval(secs => $3::int))",
            &[sha256_hex(&id), data.to_string(), REQUEST_LIFETIME.to_string()],
        )
        .await
        .map_err(|e| {
            eprintln!("oauth: {e}");
            AuthorizeFail { error: "server_error", description: "An unexpected error occurred".into(), load_client: true }
        })?;
    Ok(redirect(
        &format!("{}/oauth/authorize/?data={id}", base(app)),
        &[("cache-control", "no-store")],
    ))
}

// ---------- Sesión, inicio de sesión y consentimiento ----------

/// Redirección de las pantallas (Django pone `Content-Type: text/html; charset=utf-8` también en un 302).
pub(crate) fn page_redirect(location: &str) -> Response {
    let mut r = redirect(location, &[]);
    r.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    r
}

fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|kv| kv.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v)
}

/// Cierra las sesiones de un usuario: todas, o todas menos la de `keep` (la cookie de quien hace el cambio).
pub(crate) async fn end_sessions(app: &App, user: i64, keep: Option<&HeaderMap>) -> Result<(), rt_store::Error> {
    let keep = keep
        .and_then(|h| cookie(h, SESSION_COOKIE))
        .map(sha256_hex)
        .unwrap_or_default();
    app.store
        .exec_text(
            "DELETE FROM sessions WHERE user_id = $1::bigint AND key_hash <> $2",
            &[user.to_string(), keep],
        )
        .await
        .map(|_| ())
}

/// `POST /logout`: borra la sesión de la cookie y la cookie.
pub(crate) async fn end_session(app: &App, headers: &HeaderMap) -> Result<Vec<String>, rt_store::Error> {
    if let Some(key) = cookie(headers, SESSION_COOKIE) {
        app.store
            .exec_text("DELETE FROM sessions WHERE key_hash = $1", &[sha256_hex(key)])
            .await?;
    }
    Ok(vec![format!(
        "{SESSION_COOKIE}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0{}",
        secure(app)
    )])
}

pub(crate) async fn session_user(app: &App, headers: &HeaderMap) -> Result<Option<i64>, Response> {
    let Some(key) = cookie(headers, SESSION_COOKIE) else {
        return Ok(None);
    };
    let row = app
        .store
        .row_json(
            "SELECT s.user_id FROM sessions s JOIN users u ON u.id = s.user_id WHERE s.key_hash = $1 AND s.expires > now() AND u.is_active",
            &[sha256_hex(key)],
        )
        .await
        .map_err(server_error)?;
    Ok(row.and_then(|r| r["user_id"].as_i64()))
}

/// Comprobación CSRF de doble envío: el campo del formulario debe ser igual a la cookie. Si viene `Origin`, debe ser
/// el del servidor.
pub(crate) fn csrf_ok(app: &App, headers: &HeaderMap, form: &Params) -> bool {
    if let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok())
        && origin != "null"
        && !same_origin(&base(app), origin)
    {
        return false;
    }
    match (cookie(headers, CSRF_COOKIE), form.get("csrfmiddlewaretoken")) {
        (Some(c), Some(f)) if !c.is_empty() && c.len() >= 16 => {
            c.len() == f.len() && c.bytes().zip(f.bytes()).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0
        }
        _ => false,
    }
}

fn secure(app: &App) -> &'static str {
    if app.config.public_url.starts_with("https://") {
        "; Secure"
    } else {
        ""
    }
}

fn html(status: StatusCode, body: String, set_cookies: &[String]) -> Response {
    let mut r = (status, [(header::CONTENT_TYPE, "text/html; charset=utf-8")], body).into_response();
    for c in set_cookies {
        if let Ok(v) = HeaderValue::from_str(c) {
            r.headers_mut().append(header::SET_COOKIE, v);
        }
    }
    r.headers_mut()
        .insert("cache-control", HeaderValue::from_static("no-store"));
    r.headers_mut()
        .insert("x-frame-options", HeaderValue::from_static("DENY"));
    r
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#x27;")
}

/// Token CSRF de la cookie, o uno nuevo con su `Set-Cookie`.
pub(crate) fn csrf_token(app: &App, headers: &HeaderMap) -> (String, Vec<String>) {
    match cookie(headers, CSRF_COOKIE).filter(|c| c.len() >= 16) {
        Some(c) => (c.to_string(), vec![]),
        None => {
            let t = random_hex(16);
            let set = format!("{CSRF_COOKIE}={t}; Path=/; SameSite=Lax{}", secure(app));
            (t, vec![set])
        }
    }
}

const PAGE_STYLE: &str = "body{font-family:system-ui,sans-serif;max-width:420px;margin:60px auto;padding:0 20px;color:#222}\
h1{font-size:1.3em}label{display:block;margin:.8em 0 .2em}input{width:100%;padding:8px;box-sizing:border-box}\
button{margin-top:1.2em;background:#2d6a4f;color:#fff;border:0;padding:10px 22px;border-radius:4px;font-size:1em}\
ul{padding-left:1.2em}li{font-family:monospace}.error{color:#a4161a}";

fn page(title: &str, body: &str) -> String {
    format!(
        "<!DOCTYPE html><html lang=\"es\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <title>{}</title><style>{PAGE_STYLE}</style></head><body>{body}</body></html>",
        escape(title)
    )
}

/// `next` seguro: solo rutas locales (empiezan con `/` y no con `//`), sin barras invertidas ni caracteres de control
/// (el navegador quita el tabulador de `/\t/evil.com` y lo convierte en `//evil.com`).
fn safe_next(next: Option<&str>) -> String {
    match next {
        Some(n) if n.starts_with('/') && !n.starts_with("//") && !n.chars().any(|c| c == '\\' || c.is_control()) => {
            n.to_string()
        }
        _ => "/".into(),
    }
}

/// `Origin` igual al origen (esquema, host y puerto) de `RT_PUBLIC_URL`.
fn same_origin(base: &str, origin: &str) -> bool {
    reqwest::Url::parse(base).is_ok_and(|u| u.origin().ascii_serialization() == origin)
}

/// Fallos de contraseña permitidos por cuenta en cada ventana. Al agotarse, la cuenta no entra hasta que la ventana
/// termine, aunque la contraseña sea la buena; una contraseña buena antes de eso borra la cuenta de fallos.
pub(crate) const LOGIN_FAILURES: u32 = 10;
pub(crate) const LOGIN_WINDOW_SECONDS: i64 = 15 * 60;
/// Cuentas que se recuerdan a la vez (32 bytes cada una); al llenarse se tira la ventana más vieja.
pub(crate) const LOGIN_TRACKED: usize = 10_000;
/// Largo máximo de un correo (RFC 5321).
const EMAIL_MAX: usize = 254;
/// Espera máxima por un turno para calcular una contraseña.
const PASSWORD_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// Revisa la contraseña fuera de los hilos de la ingesta, con pocos cálculos a la vez. `None` si no hubo turno.
async fn password_matches(app: &App, user: i64, password: &str) -> Result<Option<bool>, rt_store::Error> {
    let Some(hash) = app.store.password_hash(user).await? else {
        return Ok(Some(false));
    };
    let Ok(Ok(_permit)) = tokio::time::timeout(PASSWORD_WAIT, app.password_slots.acquire()).await else {
        return Ok(None);
    };
    let password = password.to_string();
    Ok(
        tokio::task::spawn_blocking(move || rt_store::verify_password(&password, &hash))
            .await
            .ok(),
    )
}

fn too_many(cookies: &[String], text: &str) -> Response {
    html(
        StatusCode::TOO_MANY_REQUESTS,
        page("Iniciar sesión", &format!("<p class=\"error\">{text}</p>")),
        cookies,
    )
}

pub(crate) async fn login(
    State(app): State<Arc<App>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let q = Params::parse(uri.query().unwrap_or(""));
    let next = safe_next(q.get("next"));
    let (token, mut cookies) = csrf_token(&app, &headers);
    let mut error = "";
    if method == Method::POST {
        let form = Params::parse(&String::from_utf8_lossy(&body));
        if !csrf_ok(&app, &headers, &form) {
            return html(
                StatusCode::FORBIDDEN,
                page(
                    "Error",
                    "<p class=\"error\">La sesión del formulario venció. Recarga la página.</p>",
                ),
                &cookies,
            );
        }
        let email = form.get("email").unwrap_or("").trim().to_string();
        let password = form.get("password").unwrap_or("").to_string();
        if email.len() > EMAIL_MAX {
            return html(
                StatusCode::BAD_REQUEST,
                page("Iniciar sesión", "<p class=\"error\">Ese correo no es válido.</p>"),
                &cookies,
            );
        }
        let limit_key = email.to_lowercase();
        // El intento se cuenta antes de revisar la contraseña; un acierto borra la cuenta.
        if !app.login_failures.try_attempt(&limit_key, now()) {
            return too_many(&cookies, "Demasiados intentos con esta cuenta. Espera 15 minutos.");
        }
        let user = match app.store.user_by_email(&email).await {
            Ok(u) => u,
            Err(e) => return server_error(e),
        };
        let ok = match user {
            Some(id) => match password_matches(&app, id, &password).await {
                Ok(Some(ok)) => ok,
                Ok(None) => {
                    return too_many(
                        &cookies,
                        "Hay muchos inicios de sesión a la vez. Intenta en un momento.",
                    );
                }
                Err(e) => return server_error(e),
            },
            None => false,
        };
        if let (true, Some(id)) = (ok, user) {
            app.login_failures.clear(&limit_key);
            // Con TOTP, la contraseña abre un reto y el código va en `/login/totp`.
            match app.store.totp(id).await {
                Ok(Some(_)) => {
                    let key = match app.store.create_login_challenge(id).await {
                        Ok(k) => k,
                        Err(e) => return server_error(e),
                    };
                    cookies.push(format!(
                        "{MFA_COOKIE}={key}; Path=/login; HttpOnly; SameSite=Lax; Max-Age={}{}",
                        rt_store::totp::CHALLENGE_SECONDS,
                        secure(&app)
                    ));
                    let mut r = page_redirect(&format!("/login/totp?next={}", py::quote_plus(&next)));
                    append_cookies(&mut r, &cookies);
                    return r;
                }
                Ok(None) => return start_session(&app, id, &next, cookies).await,
                Err(e) => return server_error(e),
            }
        }
        error = "<p class=\"error\">Correo o contraseña incorrectos.</p>";
    }
    let action = format!("/login?next={}", py::quote_plus(&next));
    let body = format!(
        "<h1>Iniciar sesión en rabbit-tracer</h1>{error}<form method=\"post\" action=\"{}\">\
         <input type=\"hidden\" name=\"csrfmiddlewaretoken\" value=\"{token}\">\
         <label for=\"email\">Correo</label><input id=\"email\" name=\"email\" type=\"email\" autocomplete=\"username\" required>\
         <label for=\"password\">Contraseña</label><input id=\"password\" name=\"password\" type=\"password\" autocomplete=\"current-password\" required>\
         <button type=\"submit\">Entrar</button></form>",
        escape(&action)
    );
    let status = if error.is_empty() {
        StatusCode::OK
    } else {
        StatusCode::UNAUTHORIZED
    };
    html(status, page("Iniciar sesión", &body), &cookies)
}

fn append_cookies(r: &mut Response, cookies: &[String]) {
    for c in cookies {
        if let Ok(v) = HeaderValue::from_str(c) {
            r.headers_mut().append(header::SET_COOKIE, v);
        }
    }
}

/// Crea la sesión del usuario y redirige a `next`.
async fn start_session(app: &App, id: i64, next: &str, mut cookies: Vec<String>) -> Response {
    let key = random_hex(32);
    if let Err(e) = app
        .store
        .exec_text(
            "INSERT INTO sessions (key_hash, user_id, expires) VALUES ($1, $2::bigint, now() + make_interval(secs => $3::int))",
            &[sha256_hex(&key), id.to_string(), SESSION_LIFETIME.to_string()],
        )
        .await
    {
        return server_error(e);
    }
    let _ = app
        .store
        .exec_text(
            "UPDATE users SET last_login = now() WHERE id = $1::bigint",
            &[id.to_string()],
        )
        .await;
    cookies.push(format!(
        "{SESSION_COOKIE}={key}; Path=/; HttpOnly; SameSite=Lax; Max-Age={SESSION_LIFETIME}{}",
        secure(app)
    ));
    let mut r = page_redirect(next);
    append_cookies(&mut r, &cookies);
    r
}

/// Segundo paso del inicio de sesión: el código TOTP o uno de recuperación, con el reto de la cookie `rt_mfa`.
pub(crate) async fn login_totp(
    State(app): State<Arc<App>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let q = Params::parse(uri.query().unwrap_or(""));
    let next = safe_next(q.get("next"));
    let (token, mut cookies) = csrf_token(&app, &headers);
    let Some(key) = cookie(&headers, MFA_COOKIE).map(str::to_string) else {
        return page_redirect("/login");
    };
    let mut error = "";
    if method == Method::POST {
        let form = Params::parse(&String::from_utf8_lossy(&body));
        if !csrf_ok(&app, &headers, &form) {
            return html(
                StatusCode::FORBIDDEN,
                page(
                    "Error",
                    "<p class=\"error\">La sesión del formulario venció. Recarga la página.</p>",
                ),
                &cookies,
            );
        }
        let user = match app.store.take_login_attempt(&key).await {
            Ok(Some(u)) => u,
            Ok(None) => return page_redirect("/login"),
            Err(e) => return server_error(e),
        };
        // Tope por usuario, aparte del de cada reto: volver a poner la contraseña no da intentos nuevos.
        let totp_key = user.to_string();
        if !app.totp_failures.try_attempt(&totp_key, now()) {
            return too_many(&cookies, "Demasiados códigos incorrectos. Espera 15 minutos.");
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        match app
            .store
            .check_second_factor(user, form.get("code").unwrap_or(""), now)
            .await
        {
            Ok(true) => {
                app.totp_failures.clear(&totp_key);
                if let Err(e) = app.store.end_login_challenge(&key).await {
                    return server_error(e);
                }
                cookies.push(format!("{MFA_COOKIE}=; Path=/login; Max-Age=0"));
                return start_session(&app, user, &next, cookies).await;
            }
            Ok(false) => error = "<p class=\"error\">Código incorrecto.</p>",
            Err(e) => return server_error(e),
        }
    } else {
        match app.store.challenge_user(&key).await {
            Ok(Some(_)) => {}
            Ok(None) => return page_redirect("/login"),
            Err(e) => return server_error(e),
        }
    }
    let action = format!("/login/totp?next={}", py::quote_plus(&next));
    let body = format!(
        "<h1>Código de verificación</h1>{error}<p>Escribe el código de 6 cifras de tu app de autenticación, o uno de tus \
         códigos de recuperación.</p><form method=\"post\" action=\"{}\">\
         <input type=\"hidden\" name=\"csrfmiddlewaretoken\" value=\"{token}\">\
         <label for=\"code\">Código</label><input id=\"code\" name=\"code\" autocomplete=\"one-time-code\" inputmode=\"numeric\" required autofocus>\
         <button type=\"submit\">Verificar</button></form>",
        escape(&action)
    );
    let status = if error.is_empty() {
        StatusCode::OK
    } else {
        StatusCode::UNAUTHORIZED
    };
    html(status, page("Código de verificación", &body), &cookies)
}

pub(crate) async fn consent(
    State(app): State<Arc<App>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let q = Params::parse(uri.query().unwrap_or(""));
    let id = q.get("data").unwrap_or("");
    let user = match session_user(&app, &headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let Some(user) = user else {
        // `@login_required`: a la pantalla de inicio de sesión con `next` (`quote` con `/` seguro).
        let pq = uri.path_and_query().map(|p| p.as_str()).unwrap_or("/");
        let next: String = pq
            .bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-' | b'~' | b'/' => (b as char).to_string(),
                _ => format!("%{b:02X}"),
            })
            .collect();
        return page_redirect(&format!("/login?next={next}"));
    };
    let row = match app
        .store
        .row_json(
            "SELECT data FROM oauth_requests WHERE id_hash = $1 AND expires > now()",
            &[sha256_hex(id)],
        )
        .await
    {
        Ok(r) => r,
        Err(e) => return server_error(e),
    };
    let Some(data) = row.map(|r| r["data"].clone()) else {
        return (
            StatusCode::BAD_REQUEST,
            [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
            "Invalid or expired authorization request.",
        )
            .into_response();
    };
    if method == Method::GET {
        let (token, cookies) = csrf_token(&app, &headers);
        let client_name = match load_client(&app, data["client_id"].as_str().unwrap_or("")).await {
            Ok(Some(c)) => c.info["client_name"].as_str().map(str::to_owned),
            Ok(None) => None,
            Err(r) => return r,
        };
        let scopes: Vec<String> = data["scopes"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|s| s.as_str())
                    .map(|s| format!("<li>{}</li>", escape(s)))
                    .collect()
            })
            .unwrap_or_default();
        let who = client_name.unwrap_or_else(|| data["client_id"].as_str().unwrap_or("").to_string());
        let redirect_to = data["redirect_uri"].as_str().unwrap_or("");
        let body = format!(
            "<h1>Autorizar a {}</h1><p>Esta aplicación pide acceso a tu cuenta de rabbit-tracer con estos permisos:</p>\
             <ul>{}</ul><p>Al aceptar te regresa a <code>{}</code>.</p>\
             <form method=\"post\" action=\"?data={}\"><input type=\"hidden\" name=\"csrfmiddlewaretoken\" value=\"{token}\">\
             <button type=\"submit\">Autorizar</button></form>",
            escape(&who),
            if scopes.is_empty() {
                "<li>permisos por defecto</li>".to_string()
            } else {
                scopes.join("")
            },
            escape(redirect_to),
            escape(id)
        );
        return html(StatusCode::OK, page("Autorizar aplicación", &body), &cookies);
    }
    if method != Method::POST {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    let form = Params::parse(&String::from_utf8_lossy(&body));
    if !csrf_ok(&app, &headers, &form) {
        return html(
            StatusCode::FORBIDDEN,
            page(
                "Error",
                "<p class=\"error\">CSRF: recarga la página e intenta otra vez.</p>",
            ),
            &[],
        );
    }
    let code = random_hex(32);
    let scopes: Vec<String> = data["scopes"]
        .as_array()
        .map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_owned)).collect())
        .unwrap_or_default();
    let bits = Scopes::from_names(scopes.iter().map(String::as_str))
        .unwrap_or_default()
        .bits();
    let res = app
        .store
        .exec_text(
            "INSERT INTO oauth_codes (code_hash, client_id, user_id, redirect_uri, code_challenge, scopes, resource, expires,
                                      scope_list, redirect_explicit)
             VALUES ($1, $2, $3::bigint, $4, $5, $6::bigint, $7, now() + make_interval(secs => $8::int), $9, $10::boolean)",
            &[
                sha256_hex(&code),
                data["client_id"].as_str().unwrap_or("").to_string(),
                user.to_string(),
                data["redirect_uri"].as_str().unwrap_or("").to_string(),
                data["code_challenge"].as_str().unwrap_or("").to_string(),
                bits.to_string(),
                data["resource"].as_str().unwrap_or("").to_string(),
                CODE_LIFETIME.to_string(),
                scopes.join(" "),
                data["redirect_uri_provided_explicitly"].as_bool().unwrap_or(true).to_string(),
            ],
        )
        .await;
    if let Err(e) = res {
        return server_error(e);
    }
    let redirect_uri = data["redirect_uri"].as_str().unwrap_or("");
    let sep = if redirect_uri.contains('?') { '&' } else { '?' };
    let mut location = format!("{redirect_uri}{sep}code={code}");
    if let Some(state) = data["state"].as_str().filter(|s| !s.is_empty()) {
        location.push_str(&format!("&state={state}"));
    }
    page_redirect(&location)
}

// ---------- Token y revocación ----------

fn token_error(status: StatusCode, error: &str, desc: &str) -> Response {
    sdk_json(
        status,
        json!({"error": error, "error_description": desc}),
        &[("cache-control", "no-store"), ("pragma", "no-cache")],
    )
}

/// `ClientAuthenticator.authenticate_request`.
async fn authenticate_client(
    app: &App,
    headers: &HeaderMap,
    form: &Params,
) -> Result<Result<Client, String>, Response> {
    let Some(client_id) = form.get("client_id").filter(|s| !s.is_empty()) else {
        return Ok(Err("Missing client_id".into()));
    };
    let Some(client) = load_client(app, client_id).await? else {
        return Ok(Err("Invalid client_id".into()));
    };
    let auth = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let given: Option<String> = match client.method() {
        "client_secret_basic" => {
            let Some(enc) = auth.strip_prefix("Basic ") else {
                return Ok(Err(
                    "Missing or invalid Basic authentication in Authorization header".into()
                ));
            };
            let decoded = STANDARD.decode(enc.trim()).ok().and_then(|b| String::from_utf8(b).ok());
            let Some((id, secret)) = decoded.as_deref().and_then(|d| d.split_once(':')) else {
                return Ok(Err("Invalid Basic authentication header".into()));
            };
            if py::unquote_plus(&id.replace('+', "%2B")) != client_id {
                return Ok(Err("Client ID mismatch in Basic auth".into()));
            }
            Some(py::unquote_plus(&secret.replace('+', "%2B")))
        }
        "client_secret_post" => form.get("client_secret").map(str::to_owned),
        "none" => None,
        other => return Ok(Err(format!("Unsupported auth method: {other}"))),
    };
    if let Some(hash) = &client.secret_hash {
        let Some(given) = given.filter(|g| !g.is_empty()) else {
            return Ok(Err("Client secret is required".into()));
        };
        let h = sha256_hex(&given);
        if h.len() != hash.len() || h.bytes().zip(hash.bytes()).fold(0u8, |acc, (a, b)| acc | (a ^ b)) != 0 {
            return Ok(Err("Invalid client_secret".into()));
        }
    }
    Ok(Ok(client))
}

/// Emite un access token y su refresh token; devuelve la respuesta del token.
async fn issue_tokens(
    app: &App,
    client: &str,
    user: i64,
    scopes: &[String],
    resource: Option<&str>,
) -> Result<Response, Response> {
    let access = random_hex(32);
    let refresh = random_hex(32);
    let bits = Scopes::from_names(scopes.iter().map(String::as_str))
        .unwrap_or_default()
        .bits();
    let list = scopes.join(" ");
    let sql = "INSERT INTO oauth_tokens (token_hash, kind, client_id, user_id, scopes, expires, scope_list, access_hash, resource)
               VALUES ($1, $2, $3, $4::bigint, $5::bigint, now() + make_interval(secs => $6::int), $7, NULLIF($8, ''), NULLIF($9, ''))";
    for (tok, kind, life, access_hash) in [
        (&access, "access", ACCESS_LIFETIME, String::new()),
        (&refresh, "refresh", REFRESH_LIFETIME, sha256_hex(&access)),
    ] {
        app.store
            .exec_text(
                sql,
                &[
                    sha256_hex(tok),
                    kind.into(),
                    client.into(),
                    user.to_string(),
                    bits.to_string(),
                    life.to_string(),
                    list.clone(),
                    access_hash,
                    resource.unwrap_or("").to_string(),
                ],
            )
            .await
            .map_err(server_error)?;
    }
    Ok(sdk_json(
        StatusCode::OK,
        json!({
            "access_token": access,
            "token_type": "Bearer",
            "expires_in": ACCESS_LIFETIME,
            "scope": list,
            "refresh_token": refresh,
        }),
        &[("cache-control", "no-store"), ("pragma", "no-cache")],
    ))
}

pub(crate) async fn token(State(app): State<Arc<App>>, headers: HeaderMap, body: Bytes) -> Response {
    match token_inner(&app, &headers, &body).await {
        Ok(r) | Err(r) => r,
    }
}

async fn token_inner(app: &App, headers: &HeaderMap, body: &Bytes) -> Result<Response, Response> {
    let form = Params::parse(&String::from_utf8_lossy(body));
    let client = match authenticate_client(app, headers, &form).await? {
        Ok(c) => c,
        Err(msg) => {
            return Ok(token_error(StatusCode::UNAUTHORIZED, "unauthorized_client", &msg));
        }
    };
    let bad = |desc: &str| Ok(token_error(StatusCode::BAD_REQUEST, "invalid_request", desc));
    let grant = match form.get("grant_type") {
        None => return bad(": Unable to extract tag using discriminator 'grant_type'"),
        Some(g @ ("authorization_code" | "refresh_token")) => g.to_string(),
        Some(other) => {
            return bad(&format!(
                ": Input tag '{other}' found using 'grant_type' does not match any of the expected tags: 'authorization_code', 'refresh_token'"
            ));
        }
    };
    let required: &[&str] = if grant == "authorization_code" {
        &["code", "client_id", "code_verifier"]
    } else {
        &["refresh_token", "client_id"]
    };
    let missing: Vec<String> = required
        .iter()
        .filter(|f| form.get(f).is_none())
        .map(|f| format!("{grant}.{f}: Field required"))
        .collect();
    let redirect = match form.get("redirect_uri") {
        Some(s) if grant == "authorization_code" => match any_url(s, false) {
            Ok(u) => Some(u),
            Err(e) => return bad(&format!("authorization_code.redirect_uri: {e}")),
        },
        _ => None,
    };
    if !missing.is_empty() {
        return bad(&missing.join("\n"));
    }
    let grant_types: Vec<&str> = client.info["grant_types"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if !grant_types.contains(&grant.as_str()) {
        let list = format!(
            "[{}]",
            grant_types
                .iter()
                .map(|g| py::repr_str(g))
                .collect::<Vec<_>>()
                .join(", ")
        );
        return Ok(token_error(
            StatusCode::BAD_REQUEST,
            "unsupported_grant_type",
            &format!("Unsupported grant type (supported grant types are {list})"),
        ));
    }
    let invalid_grant = |d: &str| Ok(token_error(StatusCode::BAD_REQUEST, "invalid_grant", d));
    if grant == "authorization_code" {
        let code = form.get("code").unwrap_or("");
        let row = app
            .store
            .row_json(
                "SELECT client_id, user_id, redirect_uri, code_challenge, scope_list, resource, redirect_explicit,
                        expires < now() AS expired
                 FROM oauth_codes WHERE code_hash = $1 AND client_id = $2",
                &[sha256_hex(code), client.id.clone()],
            )
            .await
            .map_err(server_error)?;
        let Some(g) = row else {
            return invalid_grant("authorization code does not exist");
        };
        if g["expired"].as_bool() == Some(true) {
            return invalid_grant("authorization code has expired");
        }
        let auth_redirect = if g["redirect_explicit"].as_bool().unwrap_or(true) {
            g["redirect_uri"].as_str()
        } else {
            None
        };
        if redirect.as_deref() != auth_redirect {
            return bad("redirect_uri did not match the one used when creating auth code");
        }
        let verifier = form.get("code_verifier").unwrap_or("");
        let hashed = {
            use sha2::Digest;
            URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(verifier.as_bytes()))
        };
        if Some(hashed.as_str()) != g["code_challenge"].as_str() {
            return invalid_grant("incorrect code_verifier");
        }
        // El código es de un solo uso: si otra petición lo canjeó antes, ya no existe.
        let deleted = app
            .store
            .exec_text("DELETE FROM oauth_codes WHERE code_hash = $1", &[sha256_hex(code)])
            .await
            .map_err(server_error)?;
        if deleted == 0 {
            return invalid_grant("Authorization code not found");
        }
        let scopes: Vec<String> = g["scope_list"]
            .as_str()
            .unwrap_or("")
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        let user = g["user_id"].as_i64().unwrap_or(0);
        return issue_tokens(
            app,
            &client.id,
            user,
            &scopes,
            g["resource"].as_str().filter(|s| !s.is_empty()),
        )
        .await;
    }
    // refresh_token
    let refresh = form.get("refresh_token").unwrap_or("");
    let row = app
        .store
        .row_json(
            "SELECT user_id, scope_list, access_hash, expires < now() AS expired FROM oauth_tokens
             WHERE token_hash = $1 AND kind = 'refresh' AND client_id = $2 AND NOT revoked",
            &[sha256_hex(refresh), client.id.clone()],
        )
        .await
        .map_err(server_error)?;
    let Some(rt) = row else {
        return invalid_grant("refresh token does not exist");
    };
    if rt["expired"].as_bool() == Some(true) {
        return invalid_grant("refresh token does not exist");
    }
    let granted: Vec<String> = rt["scope_list"]
        .as_str()
        .unwrap_or("")
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    let scopes: Vec<String> = match form.get("scope").filter(|s| !s.is_empty()) {
        Some(s) => s.split(' ').map(str::to_owned).collect(),
        None => granted.clone(),
    };
    for s in &scopes {
        if !granted.contains(s) {
            return Ok(token_error(
                StatusCode::BAD_REQUEST,
                "invalid_scope",
                &format!("cannot request scope `{s}` not provided by refresh token"),
            ));
        }
    }
    // Rotación: el refresh viejo queda revocado y su access token deja de servir.
    let revoked = app
        .store
        .exec_text(
            "UPDATE oauth_tokens SET revoked = true WHERE token_hash = $1 AND kind = 'refresh' AND NOT revoked",
            &[sha256_hex(refresh)],
        )
        .await
        .map_err(server_error)?;
    if revoked == 0 {
        return invalid_grant("Refresh token not found");
    }
    if let Some(a) = rt["access_hash"].as_str() {
        app.store
            .exec_text(
                "DELETE FROM oauth_tokens WHERE token_hash = $1 AND kind = 'access'",
                &[a.to_string()],
            )
            .await
            .map_err(server_error)?;
    }
    issue_tokens(app, &client.id, rt["user_id"].as_i64().unwrap_or(0), &scopes, None).await
}

pub(crate) async fn revoke(State(app): State<Arc<App>>, headers: HeaderMap, body: Bytes) -> Response {
    let form = Params::parse(&String::from_utf8_lossy(&body));
    let client = match authenticate_client(&app, &headers, &form).await {
        Err(r) => return r,
        Ok(Err(msg)) => {
            return sdk_json(
                StatusCode::UNAUTHORIZED,
                json!({"error": "unauthorized_client", "error_description": msg}),
                &[],
            );
        }
        Ok(Ok(c)) => c,
    };
    // `RevocationRequest`: `client_secret` es obligatorio aunque puede ir vacío (así está en el SDK).
    let mut errors = Vec::new();
    if form.get("token").is_none() {
        errors.push("token: Field required".to_string());
    }
    match form.get("token_type_hint") {
        None | Some("access_token" | "refresh_token") => {}
        Some(_) => errors.push("token_type_hint: Input should be 'access_token' or 'refresh_token'".into()),
    }
    if !form.has("client_secret") {
        errors.push("client_secret: Field required".into());
    }
    if !errors.is_empty() {
        return sdk_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "invalid_request", "error_description": errors.join("\n")}),
            &[],
        );
    }
    let token = form.get("token").unwrap_or("");
    let hash = sha256_hex(token);
    let row = app
        .store
        .row_json(
            "SELECT kind, access_hash FROM oauth_tokens WHERE token_hash = $1 AND client_id = $2 AND NOT revoked",
            &[hash.clone(), client.id.clone()],
        )
        .await;
    let row = match row {
        Ok(r) => r,
        Err(e) => return server_error(e),
    };
    if let Some(r) = row {
        let res = if r["kind"] == "access" {
            // Divergencia: en GlitchTip revocar un access token no hace nada (ver el comentario del módulo).
            app.store
                .exec_text(
                    "WITH a AS (DELETE FROM oauth_tokens WHERE token_hash = $1 AND kind = 'access' RETURNING token_hash)
                     UPDATE oauth_tokens SET revoked = true WHERE kind = 'refresh' AND access_hash IN (SELECT token_hash FROM a)",
                    &[hash],
                )
                .await
        } else {
            let a = r["access_hash"].as_str().unwrap_or("").to_string();
            app.store
                .exec_text(
                    "WITH r AS (UPDATE oauth_tokens SET revoked = true WHERE token_hash = $1 AND kind = 'refresh' RETURNING 1)
                     DELETE FROM oauth_tokens WHERE token_hash = $2 AND kind = 'access'",
                    &[hash, a],
                )
                .await
        };
        if let Err(e) = res {
            return server_error(e);
        }
    }
    let mut r = StatusCode::OK.into_response();
    r.headers_mut()
        .insert("cache-control", HeaderValue::from_static("no-store"));
    r.headers_mut().insert("pragma", HeaderValue::from_static("no-cache"));
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_only_allows_plain_local_paths() {
        assert_eq!(safe_next(Some("/o/bench/issues/?q=a")), "/o/bench/issues/?q=a");
        for bad in [
            "//evil.com",
            "/\\evil.com",
            "/\t/evil.com",
            "/\n/evil.com",
            "/a\\b",
            "https://evil.com",
            "evil",
        ] {
            assert_eq!(safe_next(Some(bad)), "/", "{bad:?}");
        }
    }

    #[test]
    fn origin_must_match_exactly() {
        let base = "https://errors.example.com";
        assert!(same_origin(base, "https://errors.example.com"));
        assert!(!same_origin(base, "https://errors.example"), "prefijo");
        assert!(!same_origin(base, "https://errors.example.com.evil.test"));
        assert!(!same_origin(base, "http://errors.example.com"));
        assert!(same_origin("http://127.0.0.1:7286/", "http://127.0.0.1:7286"));
        assert!(!same_origin("http://127.0.0.1:7286", "http://127.0.0.1:72"));
    }

    #[test]
    fn urls_like_pydantic() {
        assert_eq!(
            any_url("http://127.0.0.1:7399/callback", false).unwrap(),
            "http://127.0.0.1:7399/callback"
        );
        assert_eq!(any_url("HTTP://LocalHost:80", false).unwrap(), "http://localhost/");
        assert_eq!(
            any_url("https://x.example:443/a?b=1", false).unwrap(),
            "https://x.example/a?b=1"
        );
        assert_eq!(any_url("cursor://callback", false).unwrap(), "cursor://callback");
        assert!(any_url("/callback", false).is_err());
        assert!(any_url("ftp://x/", true).is_err());
    }

    #[test]
    fn redirect_keeps_query_and_encodes() {
        assert_eq!(
            construct_redirect(
                "http://h/cb?x=1",
                &[
                    ("error", Some("invalid_scope")),
                    ("error_description", Some("a b:c")),
                    ("state", None)
                ]
            ),
            "http://h/cb?x=1&error=invalid_scope&error_description=a+b%3Ac"
        );
    }
}
