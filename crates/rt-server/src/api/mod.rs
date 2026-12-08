//! API REST `/api/0/` con las respuestas de GlitchTip 6.2.6 (docs/referencia/B, sección B): organizaciones,
//! proyectos, llaves, issues y eventos. La prueba diferencial está en `compat/rest/`.
//!
//! Orden de las comprobaciones, como django-ninja: autenticación (401), validación de parámetros (422), scopes del
//! token (403) y luego la consulta (404). Las listas van paginadas por cursor con las cabeceras de GlitchTip
//! (`page.rs`).

mod page;
pub(crate) mod serialize;

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};
use rt_protocol::py;
use rt_store::Scopes;
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::App;
use page::{Cursor, Fetch, MAX_HITS};
use serialize::*;

const CT: &str = "application/json; charset=utf-8";

const EVENT_READ: &[&str] = &["event:read", "event:write", "event:admin"];
const EVENT_WRITE: &[&str] = &["event:write", "event:admin"];
const ORG_READ: &[&str] = &["org:read", "org:write", "org:admin"];
const PROJECT_READ: &[&str] = &["project:read", "project:write", "project:admin"];
const PROJECT_READ_ONLY: &[&str] = &["project:read"];

/// Respuesta ya armada (cuerpo JSON y cabeceras extra) o un error de GlitchTip.
type R = Result<Response, Response>;

fn json_response(status: StatusCode, v: &Value, extra: &[(&'static str, String)]) -> Response {
    let mut r = (status, [(header::CONTENT_TYPE, CT)], py::json_dumps(v, true)).into_response();
    for (k, v) in extra {
        if let Ok(v) = HeaderValue::from_str(v) {
            r.headers_mut().insert(*k, v);
        }
    }
    r
}

fn detail(status: StatusCode, msg: &str) -> Response {
    json_response(status, &json!({"detail": msg}), &[])
}

fn not_found() -> Response {
    detail(StatusCode::NOT_FOUND, "Not Found")
}

fn server_error(e: rt_store::Error) -> Response {
    eprintln!("api: error de base de datos: {e}");
    detail(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error")
}

fn ok(v: Value) -> R {
    Ok(json_response(StatusCode::OK, &v, &[]))
}

/// Quién llama. `token` es el valor del Bearer (la raíz lo devuelve tal cual, como GlitchTip).
struct Caller {
    user_id: i64,
    scopes: Scopes,
    token_id: i64,
}

impl Caller {
    fn require(&self, scopes: &[&str]) -> Result<(), Response> {
        if self.scopes.any(scopes) {
            Ok(())
        } else {
            Err(detail(StatusCode::FORBIDDEN, "Permission denied"))
        }
    }
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    let v = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = v.split_once(' ')?;
    scheme.eq_ignore_ascii_case("bearer").then(|| token.trim())
}

async fn caller(app: &App, headers: &HeaderMap) -> Result<Option<Caller>, Response> {
    let Some(token) = bearer(headers) else {
        return Ok(None);
    };
    let row = app
        .store
        .row_json(
            "SELECT t.id, t.user_id, t.scopes FROM api_tokens t JOIN users u ON u.id = t.user_id
             WHERE t.token_hash = $1 AND u.is_active",
            &[rt_store::sha256_hex(token)],
        )
        .await
        .map_err(server_error)?;
    Ok(row.map(|r| Caller {
        user_id: r["user_id"].as_i64().unwrap_or(0),
        scopes: Scopes::from_bits(r["scopes"].as_u64().unwrap_or(0)),
        token_id: r["id"].as_i64().unwrap_or(0),
    }))
}

/// Parámetros de la query como `QueryDict` de Django: en orden, con valores vacíos; el último gana.
struct Query(Vec<(String, String)>);

impl Query {
    fn last(&self, k: &str) -> Option<&str> {
        self.0.iter().rev().find(|(key, _)| key == k).map(|(_, v)| v.as_str())
    }
    fn all(&self, k: &str) -> Vec<&str> {
        self.0
            .iter()
            .filter(|(key, _)| key == k)
            .map(|(_, v)| v.as_str())
            .collect()
    }
}

/// Errores de validación de pydantic acumulados (`{"detail": [...]}` con 422).
#[derive(Default)]
struct Invalid(Vec<Value>);

impl Invalid {
    fn push(&mut self, kind: &str, loc: Value, msg: String, ctx: Option<Value>) {
        let mut e = Map::new();
        e.insert("type".into(), json!(kind));
        e.insert("loc".into(), loc);
        e.insert("msg".into(), json!(msg));
        if let Some(c) = ctx {
            e.insert("ctx".into(), c);
        }
        self.0.push(Value::Object(e));
    }
    fn int(&mut self, q: &Query, name: &str) -> Option<i64> {
        let v = q.last(name)?;
        match py_int(v) {
            Some(n) => Some(n),
            None => {
                self.push(
                    "int_parsing",
                    json!(["query", name]),
                    "Input should be a valid integer, unable to parse string as an integer".into(),
                    None,
                );
                None
            }
        }
    }
    fn int_list(&mut self, q: &Query, name: &str) -> Option<Vec<i64>> {
        let vals = q.all(name);
        if vals.is_empty() {
            return None;
        }
        let mut out = Vec::new();
        for (i, v) in vals.iter().enumerate() {
            match py_int(v) {
                Some(n) => out.push(n),
                None => self.push(
                    "int_parsing",
                    json!(["query", name, i]),
                    "Input should be a valid integer, unable to parse string as an integer".into(),
                    None,
                ),
            }
        }
        Some(out)
    }
    fn result(self) -> Result<(), Response> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(json_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                &json!({"detail": self.0}),
                &[],
            ))
        }
    }
}

/// `int()` laxo de pydantic sobre texto: espacios alrededor, signo y `_` entre dígitos.
fn py_int(s: &str) -> Option<i64> {
    let t = s.trim();
    let (neg, digits) = match t.strip_prefix('-') {
        Some(d) => (true, d),
        None => (false, t.strip_prefix('+').unwrap_or(t)),
    };
    if digits.is_empty() || digits.starts_with('_') || digits.ends_with('_') || digits.contains("__") {
        return None;
    }
    let clean: String = digits.chars().filter(|c| *c != '_').collect();
    if !clean.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let n: i64 = clean.parse().ok()?;
    Some(if neg { -n } else { n })
}

/// Entrada de la paginación: `limit` y `cursor`.
struct PageIn {
    limit: Option<i64>,
    cursor: Cursor,
}

fn page_in(q: &Query, inv: &mut Invalid) -> PageIn {
    let limit = inv.int(q, "limit");
    let cursor = match Cursor::decode(q.last("cursor")) {
        Some(c) => c,
        None => {
            inv.push(
                "value_error",
                json!(["query", "cursor"]),
                "Value error, Invalid cursor.".into(),
                Some(json!({"error": {}})),
            );
            Cursor::default()
        }
    };
    PageIn { limit, cursor }
}

/// Cómo convertir el valor del campo de orden a `str()` de Python, y su tipo en SQL.
#[derive(Clone, Copy)]
enum Pos {
    Time,
    Text,
    Int,
    Float,
    Uuid,
}

impl Pos {
    fn cast(self) -> &'static str {
        match self {
            Pos::Time => "timestamptz",
            Pos::Text => "text",
            Pos::Int => "bigint",
            Pos::Float => "float8",
            Pos::Uuid => "uuid",
        }
    }
    fn python_str(self, v: &Value) -> String {
        match (self, v) {
            (Pos::Time, Value::String(s)) => DateTime::parse_from_rfc3339(s)
                .map(|t| py_str_datetime(t.with_timezone(&Utc)))
                .unwrap_or_default(),
            (Pos::Float, Value::Number(n)) => py::float_repr(n.as_f64().unwrap_or(0.0)),
            (_, Value::String(s)) => s.clone(),
            (_, other) => py::str_of(other),
        }
    }
}

/// Una lista paginada: `select` trae las columnas y `_pos` (el campo de orden); `where_` siempre empieza con
/// `WHERE`. `order` es la expresión SQL de orden y `tiebreak` desempata (Django no lo hace; Postgres devuelve los
/// empates en cualquier orden).
struct Listing {
    select: String,
    from_where: String,
    params: Vec<String>,
    order: String,
    tiebreak: &'static str,
    pos: Pos,
    desc: bool,
}

async fn paginate(
    app: &App,
    base_url: &str,
    p: &PageIn,
    l: Listing,
) -> Result<(Vec<Value>, Vec<(&'static str, String)>), Response> {
    let store = &app.store;
    let fetch = |f: Fetch| {
        let l = &l;
        async move {
            let mut params = l.params.clone();
            let mut sql = format!("{} {}", l.select, l.from_where);
            if let Some((pos, lt)) = f.position {
                params.push(pos);
                sql.push_str(&format!(
                    " AND {} {} ${}::{}",
                    l.order,
                    if lt { "<" } else { ">" },
                    params.len(),
                    l.pos.cast()
                ));
            }
            let desc = l.desc != f.reverse_order;
            let dir = if desc { "DESC" } else { "ASC" };
            sql.push_str(&format!(
                " ORDER BY {} {dir}, {} {dir} OFFSET {} LIMIT {}",
                l.order, l.tiebreak, f.offset, f.limit
            ));
            let rows = store.rows_json(&sql, &params).await?;
            Ok::<_, rt_store::Error>(
                rows.into_iter()
                    .map(|mut r| {
                        let pos = l.pos.python_str(&r["_pos"]);
                        if let Some(m) = r.as_object_mut() {
                            m.remove("_pos");
                        }
                        (r, pos)
                    })
                    .collect(),
            )
        }
    };
    let count_sql = format!("SELECT 1 {}", l.from_where);
    let count = || store.count_rows(&count_sql, &l.params);
    let page = page::paginate(base_url, p.limit, &p.cursor, l.desc, fetch, count)
        .await
        .map_err(server_error)?;
    Ok((
        page.items,
        vec![
            ("link", page.link),
            ("x-max-hits", MAX_HITS.to_string()),
            ("x-hits", page.hits.to_string()),
        ],
    ))
}

/// `request.build_absolute_uri()`: esquema de la URL pública, `Host` de la petición y la ruta con su query.
fn absolute_uri(app: &App, headers: &HeaderMap, uri: &Uri) -> String {
    let scheme = app.config.public_url.split("://").next().unwrap_or("http");
    let host = headers
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .map(str::to_owned)
        .unwrap_or_else(|| app.config.public_url.split("://").nth(1).unwrap_or("").to_owned());
    let pq = uri.path_and_query().map(|p| p.as_str()).unwrap_or("/");
    format!("{scheme}://{host}{pq}")
}

pub(crate) async fn handle(
    State(app): State<Arc<App>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    match route(&app, &method, &uri, &headers, &body).await {
        Ok(r) | Err(r) => r,
    }
}

async fn route(app: &App, method: &Method, uri: &Uri, headers: &HeaderMap, body: &Bytes) -> R {
    let path = uri.path();
    let rest = path.strip_prefix("/api/0").unwrap_or(path);
    // Django agrega la barra final con un redirect; aquí se acepta con o sin ella.
    let segs: Vec<String> = rest
        .split('/')
        .filter(|s| !s.is_empty())
        .map(py::unquote_plus)
        .collect();
    let segs: Vec<&str> = segs.iter().map(String::as_str).collect();
    let q = Query(py::parse_qsl(uri.query().unwrap_or(""), true));
    let get = method == Method::GET;
    let put = method == Method::PUT;
    let base = absolute_uri(app, headers, uri);
    let who = caller(app, headers).await?;

    if segs.is_empty() && get {
        return root(app, headers, who).await;
    }
    let known = matches!(
        (segs.as_slice(), get, put),
        (["organizations"], true, _)
            | (["organizations", _], true, _)
            | (["organizations", _, "projects"], true, _)
            | (["organizations", _, "issues"], true, _)
            | (["organizations", _, "issues", _], true, _)
            | (["organizations", _, "issues", _], _, true)
            | (["organizations", _, "issues", _, "events"], true, _)
            | (["organizations", _, "issues", _, "events", _], true, _)
            | (["organizations", _, "issues", _, "events", _, "json"], true, _)
            | (["projects"], true, _)
            | (["projects", _, _], true, _)
            | (["projects", _, _, "keys"], true, _)
            | (["projects", _, _, "keys", _], true, _)
            | (["projects", _, _, "issues"], true, _)
            | (["projects", _, _, "events"], true, _)
            | (["projects", _, _, "events", _], true, _)
            | (["issues", _], true, _)
            | (["issues", _], _, true)
            | (["issues", _, "events"], true, _)
            | (["issues", _, "events", _], true, _)
    );
    if !known {
        return Err(detail(StatusCode::NOT_FOUND, "Not found"));
    }
    let Some(c) = who else {
        return Err(detail(StatusCode::UNAUTHORIZED, "Unauthorized"));
    };
    let ctx = Ctx {
        app,
        c: &c,
        q: &q,
        base: &base,
    };
    match (segs.as_slice(), put) {
        (["organizations"], _) => ctx.organizations().await,
        (["organizations", org], _) => ctx.organization(org).await,
        (["organizations", org, "projects"], _) => ctx.projects(Some(org)).await,
        (["organizations", org, "issues"], _) => ctx.issues(org, None).await,
        (["organizations", org, "issues", id], false) => ctx.issue(Some(org), id).await,
        (["organizations", org, "issues", id], true) => ctx.update_issue(Some(org), id, body).await,
        (["organizations", org, "issues", id, "events"], _) => ctx.issue_events(Some(org), id).await,
        (["organizations", org, "issues", id, "events", ev], _) => ctx.issue_event(Some(org), id, ev).await,
        (["organizations", org, "issues", id, "events", ev, "json"], _) => ctx.event_json(org, id, ev).await,
        (["projects"], _) => ctx.projects(None).await,
        (["projects", org, proj], _) => ctx.project(org, proj).await,
        (["projects", org, proj, "keys"], _) => ctx.keys(org, proj, None).await,
        (["projects", org, proj, "keys", key], _) => ctx.keys(org, proj, Some(key)).await,
        (["projects", org, proj, "issues"], _) => ctx.issues(org, Some(proj)).await,
        (["projects", org, proj, "events"], _) => ctx.project_events(org, proj).await,
        (["projects", org, proj, "events", ev], _) => ctx.project_event(org, proj, ev).await,
        (["issues", id], false) => ctx.issue(None, id).await,
        (["issues", id], true) => ctx.update_issue(None, id, body).await,
        (["issues", id, "events"], _) => ctx.issue_events(None, id).await,
        (["issues", id, "events", ev], _) => ctx.issue_event(None, id, ev).await,
        _ => Err(detail(StatusCode::NOT_FOUND, "Not found")),
    }
}

/// `GET /api/0/`: sin token válido, `user` y `auth` van en null (no es 401).
async fn root(app: &App, headers: &HeaderMap, who: Option<Caller>) -> R {
    let Some(c) = who else {
        return ok(json!({"version": "0", "user": null, "auth": null}));
    };
    let token = bearer(headers).unwrap_or_default().to_string();
    let u = app
        .store
        .row_json(
            "SELECT u.id, u.email, u.name, u.created, u.last_login, u.is_superuser, u.is_active,
                    u.password <> '' AND u.password NOT LIKE '!%' AS has_password,
                    t.label, t.created AS token_created
             FROM users u JOIN api_tokens t ON t.user_id = u.id WHERE u.id = $1::bigint AND t.id = $2::bigint",
            &[c.user_id.to_string(), c.token_id.to_string()],
        )
        .await
        .map_err(server_error)?
        .ok_or_else(not_found)?;
    ok(json!({
        "version": "0",
        "user": {
            "id": c.user_id.to_string(),
            "options": {"timezone": null, "stacktraceOrder": null, "language": null, "clock24Hours": null, "preferredTheme": null},
            "username": u["email"],
            "dateJoined": dj_value(&u["created"]),
            "email": u["email"],
            "hasPasswordAuth": u["has_password"],
            "identities": [],
            "lastLogin": dj_value(&u["last_login"]),
            "isSuperuser": u["is_superuser"],
            "isActive": u["is_active"],
            "name": u["name"],
        },
        "auth": {
            "id": c.token_id,
            "label": u["label"],
            "scopes": c.scopes.names(),
            "token": token,
            "created": dj_value(&u["token_created"]),
        },
    }))
}

struct Ctx<'a> {
    app: &'a App,
    c: &'a Caller,
    q: &'a Query,
    base: &'a str,
}

/// Miembro vivo de la organización (condición SQL sobre `o`, con el usuario en `$1`).
const MEMBER: &str =
    "EXISTS (SELECT 1 FROM organization_users m WHERE m.organization_id = o.id AND m.user_id = $1::bigint)";

impl Ctx<'_> {
    fn uid(&self) -> String {
        self.c.user_id.to_string()
    }

    async fn rows(&self, sql: &str, params: &[String]) -> Result<Vec<Value>, Response> {
        self.app.store.rows_json(sql, params).await.map_err(server_error)
    }

    async fn row(&self, sql: &str, params: &[String]) -> Result<Option<Value>, Response> {
        self.app.store.row_json(sql, params).await.map_err(server_error)
    }

    async fn list(&self, p: &PageIn, l: Listing, f: impl Fn(&Value) -> Value) -> R {
        let (items, headers) = paginate(self.app, self.base, p, l).await?;
        let body = Value::Array(items.iter().map(f).collect());
        Ok(json_response(StatusCode::OK, &body, &headers))
    }

    /// Id de la organización si el usuario es miembro.
    async fn org_id(&self, slug: &str) -> Result<Option<i64>, Response> {
        Ok(self
            .row(
                &format!("SELECT o.id FROM organizations o WHERE o.slug = $2 AND {MEMBER}"),
                &[self.uid(), slug.into()],
            )
            .await?
            .and_then(|r| r["id"].as_i64()))
    }

    async fn organizations(&self) -> R {
        let mut inv = Invalid::default();
        let p = page_in(self.q, &mut inv);
        inv.result()?;
        self.c.require(ORG_READ)?;
        let l = Listing {
            select: format!("SELECT {ORG_COLUMNS}, o.name AS _pos"),
            from_where: format!("FROM organizations o WHERE NOT o.is_deleted AND {MEMBER}"),
            params: vec![self.uid()],
            order: "o.name COLLATE \"C\"".into(),
            tiebreak: "o.id",
            pos: Pos::Text,
            desc: false,
        };
        self.list(&p, l, org_json).await
    }

    async fn organization(&self, slug: &str) -> R {
        self.c.require(ORG_READ)?;
        let o = self
            .row(
                &format!(
                    "SELECT {ORG_COLUMNS}, o.open_membership,
                        (SELECT m.role FROM organization_users m WHERE m.organization_id = o.id AND m.user_id = $1::bigint) AS role
                     FROM organizations o WHERE NOT o.is_deleted AND o.slug = $2 AND {MEMBER}"
                ),
                &[self.uid(), slug.into()],
            )
            .await?
            .ok_or_else(not_found)?;
        let oid = o["id"].as_i64().unwrap_or(0).to_string();
        let projects = self
            .rows(
                &format!(
                    "SELECT {PROJECT_COLUMNS}, {PROJECT_TEAMS} FROM projects p
                     WHERE p.organization_id = $2::bigint AND NOT p.is_deleted ORDER BY p.id"
                ),
                &[self.uid(), oid.clone()],
            )
            .await?;
        let teams = self
            .rows(
                "SELECT t.id, t.slug, t.created,
                    EXISTS (SELECT 1 FROM team_members tm JOIN organization_users ou ON ou.id = tm.organization_user_id
                            WHERE tm.team_id = t.id AND ou.user_id = $1::bigint) AS is_member,
                    (SELECT count(*) FROM team_members tm WHERE tm.team_id = t.id) AS member_count
                 FROM teams t WHERE t.organization_id = $2::bigint ORDER BY t.id",
                &[self.uid(), oid],
            )
            .await?;
        let mut out = org_json(&o);
        let m = out.as_object_mut().expect("objeto");
        m.insert(
            "projects".into(),
            Value::Array(projects.iter().map(|p| project_json(p, ProjectExtra::Teams)).collect()),
        );
        m.insert(
            "teams".into(),
            Value::Array(
                teams
                    .iter()
                    .map(|t| {
                        json!({
                            "id": py::str_of(&t["id"]),
                            "slug": t["slug"],
                            "dateCreated": dj_value(&t["created"]),
                            "isMember": t["is_member"],
                            "memberCount": t["member_count"],
                        })
                    })
                    .collect(),
            ),
        );
        m.insert("access".into(), json!(role_scopes(o["role"].as_i64().unwrap_or(0))));
        m.insert("openMembership".into(), o["open_membership"].clone());
        ok(out)
    }

    async fn projects(&self, org: Option<&str>) -> R {
        let mut inv = Invalid::default();
        let p = page_in(self.q, &mut inv);
        inv.result()?;
        self.c.require(PROJECT_READ_ONLY)?;
        let mut params = vec![self.uid()];
        let mut from_where = format!(
            "FROM projects p JOIN organizations o ON o.id = p.organization_id WHERE NOT p.is_deleted AND {MEMBER}"
        );
        if let Some(slug) = org {
            params.push(slug.into());
            from_where.push_str(" AND o.slug = $2");
        }
        let (select, extra) = match org {
            Some(_) => (
                format!("SELECT {PROJECT_COLUMNS}, {PROJECT_TEAMS}, p.name AS _pos"),
                ProjectExtra::Teams,
            ),
            None => (
                format!("SELECT {PROJECT_COLUMNS}, {PROJECT_ORG}, p.name AS _pos"),
                ProjectExtra::Organization,
            ),
        };
        let l = Listing {
            select,
            from_where,
            params,
            order: "p.name COLLATE \"C\"".into(),
            tiebreak: "p.id",
            pos: Pos::Text,
            desc: false,
        };
        self.list(&p, l, |r| project_json(r, extra)).await
    }

    async fn project(&self, org: &str, proj: &str) -> R {
        self.c.require(PROJECT_READ)?;
        let p = self
            .row(
                &format!(
                    "SELECT {PROJECT_COLUMNS}, {PROJECT_ORG} FROM projects p JOIN organizations o ON o.id = p.organization_id
                     WHERE NOT p.is_deleted AND {MEMBER} AND o.slug = $2 AND p.slug = $3"
                ),
                &[self.uid(), org.into(), proj.into()],
            )
            .await?
            .ok_or_else(not_found)?;
        ok(project_json(&p, ProjectExtra::Organization))
    }

    async fn keys(&self, org: &str, proj: &str, key: Option<&str>) -> R {
        let mut inv = Invalid::default();
        let key_id = match key {
            Some(k) => match parse_uuid(k) {
                Some(u) => Some(u),
                None => return Err(detail(StatusCode::NOT_FOUND, "Not found")),
            },
            None => None,
        };
        let p = if key.is_none() {
            Some(page_in(self.q, &mut inv))
        } else {
            None
        };
        inv.result()?;
        self.c.require(PROJECT_READ)?;
        let mut params = vec![self.uid(), org.into(), proj.into()];
        let mut from_where = format!(
            "FROM project_keys k JOIN projects p ON p.id = k.project_id JOIN organizations o ON o.id = p.organization_id
             WHERE {MEMBER} AND o.slug = $2 AND p.slug = $3"
        );
        if let Some(u) = key_id {
            params.push(u.to_string());
            from_where.push_str(" AND k.public_key = $4::uuid");
        }
        let select = "SELECT k.public_key, k.name, k.created, k.project_id, k.rate_limit_count, k.rate_limit_window, k.created AS _pos";
        let public = self.app.config.public_url.clone();
        let f = move |r: &Value| key_json(r, &public);
        match p {
            None => {
                let r = self
                    .row(&format!("{select} {from_where}"), &params)
                    .await?
                    .ok_or_else(not_found)?;
                ok(f(&r))
            }
            Some(p) => {
                let l = Listing {
                    select: select.into(),
                    from_where,
                    params,
                    order: "k.created".into(),
                    tiebreak: "k.id",
                    pos: Pos::Time,
                    desc: true,
                };
                self.list(&p, l, f).await
            }
        }
    }

    async fn issues(&self, org: &str, project: Option<&str>) -> R {
        let q = self.q;
        let mut inv = Invalid::default();
        let ids = inv.int_list(q, "id");
        let start = relative_datetime(q, "start", &mut inv);
        let end = relative_datetime(q, "end", &mut inv);
        let projects = inv.int_list(q, "project");
        let environments: Vec<&str> = q.all("environment");
        let query = q.last("query");
        let sort = q.last("sort").unwrap_or("-last_seen");
        if !SORTS.contains(&sort) {
            let expected =
                "'last_seen', 'first_seen', 'count', 'priority', '-last_seen', '-first_seen', '-count' or '-priority'";
            inv.push(
                "literal_error",
                json!(["query", "sort"]),
                format!("Input should be {expected}"),
                Some(json!({"expected": expected})),
            );
        }
        let p = page_in(q, &mut inv);
        inv.result()?;
        self.c.require(EVENT_READ)?;
        let oid = self.org_id(org).await?.ok_or_else(not_found)?;

        let mut params = vec![self.uid(), oid.to_string()];
        let mut w = String::from("WHERE p.organization_id = $2::bigint");
        let mut add = |w: &mut String, cond: &str, v: String| {
            params.push(v);
            w.push_str(&cond.replace("$?", &format!("${}", params.len())));
        };
        match project {
            Some(slug) => add(&mut w, " AND p.slug = $?", slug.into()),
            None => w.push_str(" AND NOT i.is_deleted"),
        }
        if let Some(ids) = &ids {
            add(&mut w, " AND i.id = ANY($?::bigint[])", pg_array(ids));
        }
        if let Some(s) = start {
            add(&mut w, " AND i.first_seen >= $?::timestamptz", s.to_rfc3339());
        }
        if let Some(e) = end {
            add(&mut w, " AND i.first_seen <= $?::timestamptz", e.to_rfc3339());
        }
        if let Some(ps) = &projects {
            add(&mut w, " AND i.project_id = ANY($?::bigint[])", pg_array(ps));
        }
        if !environments.is_empty() {
            let list: Vec<String> = environments.iter().map(|s| s.to_string()).collect();
            add(
                &mut w,
                " AND EXISTS (SELECT 1 FROM issue_tag_counts t WHERE t.issue_id = i.id AND t.key = 'environment' AND t.value = ANY($?::text[]))",
                pg_text_array(&list),
            );
        }
        let mut matching: Option<Uuid> = None;
        if let Some(text) = query.filter(|s| !s.is_empty()) {
            if let Some(u) = parse_uuid(text) {
                matching = Some(u);
                if u.get_version_num() == 7 {
                    add(
                        &mut w,
                        " AND EXISTS (SELECT 1 FROM events e WHERE e.issue_id = i.id AND e.id = $?::uuid)",
                        u.to_string(),
                    );
                } else {
                    add(
                        &mut w,
                        " AND EXISTS (SELECT 1 FROM events e WHERE e.issue_id = i.id AND e.event_id = $?::uuid)",
                        u.to_string(),
                    );
                }
            } else {
                let s = rt_store::search::parse(text);
                for st in &s.status {
                    match st {
                        Some(v) => add(&mut w, " AND i.status = $?::smallint", v.to_string()),
                        None => w.push_str(" AND false"),
                    }
                }
                for lv in &s.level {
                    match lv {
                        Some(v) => add(&mut w, " AND i.level = $?::smallint", v.to_string()),
                        None => w.push_str(" AND false"),
                    }
                }
                for key in &s.has {
                    add(
                        &mut w,
                        " AND EXISTS (SELECT 1 FROM issue_tag_counts t WHERE t.issue_id = i.id AND t.key = $?",
                        key.clone(),
                    );
                    w.push(')');
                }
                for (k, v) in &s.tags {
                    add(
                        &mut w,
                        " AND EXISTS (SELECT 1 FROM issue_tag_counts t WHERE t.issue_id = i.id AND t.key = $?",
                        k.clone(),
                    );
                    add(&mut w, " AND t.value = $?)", v.clone());
                }
                if let Some(text) = &s.text {
                    add(&mut w, " AND (i.search @@ plainto_tsquery('english', $?)", text.clone());
                    if text.contains('*') {
                        add(&mut w, " OR i.title ILIKE $?", format!("%{}%", text.replace('*', "%")));
                    }
                    w.push(')');
                }
            }
        }
        // El orden por defecto de la tubería es el de `sort`; con un sort inválido ya se devolvió 422.
        let desc = sort.starts_with('-');
        let (order, pos) = match sort.trim_start_matches('-') {
            "first_seen" => ("i.first_seen", Pos::Time),
            "count" => ("i.count", Pos::Int),
            "priority" => (PRIORITY, Pos::Float),
            _ => ("i.last_seen", Pos::Time),
        };
        let l = Listing {
            select: format!("SELECT {ISSUE_COLUMNS}, {order} AS _pos"),
            from_where: format!("{ISSUE_FROM} {w}"),
            params,
            order: order.into(),
            tiebreak: "i.id",
            pos,
            desc,
        };
        let public = self.app.config.public_url.clone();
        let (items, mut headers) = paginate(self.app, self.base, &p, l).await?;
        let body: Vec<Value> = items.iter().map(|r| issue_json(r, &public, matching, false)).collect();
        if matching.is_some() {
            headers.push(("x-sentry-direct-hit", "1".into()));
        }
        Ok(json_response(StatusCode::OK, &Value::Array(body), &headers))
    }

    /// Issue visible para el usuario (y de esa organización si viene el slug), con su organización.
    async fn issue_row(&self, org: Option<&str>, id: i64) -> Result<Option<Value>, Response> {
        let mut params = vec![self.uid(), id.to_string()];
        let mut w = format!("WHERE i.id = $2::bigint AND {MEMBER}");
        if let Some(slug) = org {
            params.push(slug.into());
            w.push_str(" AND o.slug = $3");
        }
        self.row(
            &format!(
                "SELECT {ISSUE_COLUMNS}, p.organization_id,
                    (SELECT count(*) FROM user_reports ur WHERE ur.issue_id = i.id) AS user_report_count
                 {ISSUE_FROM} JOIN organizations o ON o.id = p.organization_id {w}"
            ),
            &params,
        )
        .await
    }

    async fn issue(&self, org: Option<&str>, id: &str) -> R {
        let id = issue_id(id)?;
        self.c.require(EVENT_READ)?;
        if let Some(slug) = org {
            self.org_id(slug).await?.ok_or_else(not_found)?;
        }
        let r = self.issue_row(org, id).await?.ok_or_else(not_found)?;
        ok(issue_json(&r, &self.app.config.public_url, None, true))
    }

    async fn update_issue(&self, org: Option<&str>, id: &str, body: &Bytes) -> R {
        let id = issue_id(id)?;
        let payload: Value = if body.is_empty() {
            json!({})
        } else {
            serde_json::from_slice(body).map_err(|_| detail(StatusCode::BAD_REQUEST, "Cannot parse request body"))?
        };
        let mut inv = Invalid::default();
        let status = match payload.get("status") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) if rt_store::search::status_from_label(s).is_some() => {
                rt_store::search::status_from_label(s)
            }
            Some(_) => {
                let expected = "'unresolved', 'resolved' or 'ignored'";
                inv.push(
                    "enum",
                    json!(["body", "payload", "status"]),
                    format!("Input should be {expected}"),
                    Some(json!({"expected": expected})),
                );
                None
            }
        };
        let details = payload.get("statusDetails").filter(|v| !v.is_null());
        let in_release = details
            .and_then(|d| d.get("inRelease"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let in_next = details
            .and_then(|d| d.get("inNextRelease"))
            .and_then(py::lax_bool)
            .unwrap_or(false);
        inv.result()?;
        self.c.require(EVENT_WRITE)?;
        if let Some(slug) = org {
            self.org_id(slug).await?.ok_or_else(not_found)?;
        }
        let r = self.issue_row(org, id).await?.ok_or_else(not_found)?;
        if let Some(st) = status {
            let store = &self.app.store;
            let release: Option<Option<i64>> = if st == 1 {
                if let Some(v) = in_release {
                    let org_id = r["organization_id"].as_i64().unwrap_or(0);
                    store.release_id(org_id, &v).await.map_err(server_error)?.map(Some)
                } else if in_next {
                    let pid = r["project_id"].as_i64().unwrap_or(0);
                    store.latest_project_release(pid).await.map_err(server_error)?.map(Some)
                } else {
                    None
                }
            } else {
                Some(None)
            };
            store.set_issue_status(id, st, release).await.map_err(server_error)?;
        }
        let r = self.issue_row(org, id).await?.ok_or_else(not_found)?;
        ok(issue_json(&r, &self.app.config.public_url, None, true))
    }

    async fn issue_events(&self, org: Option<&str>, id: &str) -> R {
        let id = issue_id(id)?;
        let mut inv = Invalid::default();
        let p = page_in(self.q, &mut inv);
        inv.result()?;
        self.c.require(EVENT_READ)?;
        let mut params = vec![self.uid(), id.to_string()];
        let mut w = format!("WHERE e.issue_id = $2::bigint AND {MEMBER}");
        if let Some(slug) = org {
            let oid = self.org_id(slug).await?.ok_or_else(not_found)?;
            params.push(oid.to_string());
            w.push_str(" AND o.id = $3::bigint");
        }
        let l = Listing {
            select: format!("SELECT {EVENT_COLUMNS}, e.id AS _pos"),
            from_where: format!("{EVENT_FROM} {w}"),
            params,
            order: "e.id".into(),
            tiebreak: "e.received",
            pos: Pos::Uuid,
            desc: true,
        };
        self.list(&p, l, |r| event_json(r, false)).await
    }

    /// Detalle de un evento con sus vecinos (`previousEventID` y `nextEventID`) dentro de `scope`, una condición
    /// SQL con `{e}`, `{p}` y `{o}` en lugar de los alias de eventos, proyectos y organizaciones.
    async fn event_detail(&self, scope: &str, params: Vec<String>, ev: Uuid, latest: bool) -> R {
        let with = |e: &str, p: &str, o: &str| scope.replace("{e}", e).replace("{p}", p).replace("{o}", o);
        let neighbour = |cmp: &str, dir: &str| {
            format!(
                "(SELECT x.id FROM events x JOIN projects xp ON xp.id = x.project_id
                  JOIN organizations xo ON xo.id = xp.organization_id
                  WHERE {} AND x.id {cmp} e.id ORDER BY x.id {dir} LIMIT 1)",
                with("x", "xp", "xo")
            )
        };
        let mut params = params;
        let lookup = if latest {
            String::new()
        } else {
            params.push(ev.to_string());
            let col = if ev.get_version_num() == 7 {
                "e.id"
            } else {
                "e.event_id"
            };
            format!(" AND {col} = ${}::uuid", params.len())
        };
        let next = if latest {
            "NULL::uuid".to_string()
        } else {
            neighbour(">", "ASC")
        };
        let sql = format!(
            "SELECT {EVENT_COLUMNS}, {} AS previous, {next} AS next {EVENT_FROM} WHERE {}{lookup} ORDER BY e.id DESC LIMIT 1",
            neighbour("<", "DESC"),
            with("e", "p", "o"),
        );
        let r = self.row(&sql, &params).await?.ok_or_else(not_found)?;
        let mut out = event_json(&r, true);
        let m = out.as_object_mut().expect("objeto");
        m.insert("userReport".into(), Value::Null);
        m.insert("nextEventID".into(), uuid_hex(&r["next"]));
        m.insert("previousEventID".into(), uuid_hex(&r["previous"]));
        ok(out)
    }

    async fn issue_event(&self, org: Option<&str>, id: &str, ev: &str) -> R {
        let id = issue_id(id)?;
        let latest = ev == "latest";
        let ev_id = if latest { Uuid::nil() } else { event_uuid(ev)? };
        self.c.require(EVENT_READ)?;
        let mut params = vec![self.uid(), id.to_string()];
        let mut w = format!("i.id = $2::bigint AND {MEMBER}");
        if let Some(slug) = org {
            params.push(slug.into());
            w.push_str(" AND o.slug = $3");
        }
        let issue = self
            .row(
                &format!("SELECT i.id, p.organization_id FROM issues i JOIN projects p ON p.id = i.project_id JOIN organizations o ON o.id = p.organization_id WHERE {w}"),
                &params,
            )
            .await?
            .ok_or_else(not_found)?;
        let scope = "{e}.issue_id = $1::bigint AND {p}.organization_id = $2::bigint";
        let params = vec![py::str_of(&issue["id"]), py::str_of(&issue["organization_id"])];
        self.event_detail(scope, params, ev_id, latest).await
    }

    async fn project_events(&self, org: &str, proj: &str) -> R {
        let mut inv = Invalid::default();
        let p = page_in(self.q, &mut inv);
        inv.result()?;
        self.c.require(EVENT_READ)?;
        let l = Listing {
            select: format!("SELECT {EVENT_COLUMNS}, e.id AS _pos"),
            from_where: format!("{EVENT_FROM} WHERE {MEMBER} AND o.slug = $2 AND p.slug = $3"),
            params: vec![self.uid(), org.into(), proj.into()],
            order: "e.id".into(),
            tiebreak: "e.received",
            pos: Pos::Uuid,
            desc: true,
        };
        self.list(&p, l, |r| event_json(r, true)).await
    }

    async fn project_event(&self, org: &str, proj: &str, ev: &str) -> R {
        let ev = event_uuid(ev)?;
        self.c.require(EVENT_READ)?;
        let scope =
            "EXISTS (SELECT 1 FROM organization_users m WHERE m.organization_id = {o}.id AND m.user_id = $1::bigint)
                     AND {o}.slug = $2 AND {p}.slug = $3";
        self.event_detail(scope, vec![self.uid(), org.into(), proj.into()], ev, false)
            .await
    }

    async fn event_json(&self, org: &str, id: &str, ev: &str) -> R {
        let id = issue_id(id)?;
        let ev = event_uuid(ev)?;
        self.c.require(EVENT_READ)?;
        let col = if ev.get_version_num() == 7 {
            "e.id"
        } else {
            "e.event_id"
        };
        let r = self
            .row(
                &format!(
                    "SELECT {EVENT_COLUMNS}, e.hashes, e.level {EVENT_FROM}
                     WHERE {MEMBER} AND o.slug = $2 AND e.issue_id = $3::bigint AND {col} = $4::uuid LIMIT 1"
                ),
                &[self.uid(), org.into(), id.to_string(), ev.to_string()],
            )
            .await?
            .ok_or_else(not_found)?;
        ok(event_json_raw(&r))
    }
}

const SORTS: [&str; 8] = [
    "last_seen",
    "first_seen",
    "count",
    "priority",
    "-last_seen",
    "-first_seen",
    "-count",
    "-priority",
];
const PRIORITY: &str = "(log(10, i.count::numeric) + extract(epoch FROM i.last_seen) / 300000.0)::float8";

/// Id entero de la ruta (`{int:issue_id}`): si no es entero, Django no encuentra la ruta.
fn issue_id(s: &str) -> Result<i64, Response> {
    if !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()) {
        s.parse().map_err(|_| detail(StatusCode::NOT_FOUND, "Not found"))
    } else {
        Err(detail(StatusCode::NOT_FOUND, "Not found"))
    }
}

/// `uuid.UUID(s)` de Python: con o sin guiones, llaves o `urn:uuid:`.
fn parse_uuid(s: &str) -> Option<Uuid> {
    let t = s.trim().trim_start_matches("urn:").trim_start_matches("uuid:");
    let t = t.trim_matches(|c| c == '{' || c == '}').replace('-', "");
    if t.len() != 32 {
        return None;
    }
    Uuid::parse_str(&t).ok()
}

/// `event_id: uuid.UUID` de la ruta: si no es un UUID, 422 como pydantic.
fn event_uuid(s: &str) -> Result<Uuid, Response> {
    parse_uuid(s).ok_or_else(|| {
        let mut inv = Invalid::default();
        inv.push(
            "uuid_parsing",
            json!(["path", "event_id"]),
            "Input should be a valid UUID, invalid character: expected an optional prefix of `urn:uuid:` followed by [0-9a-fA-F-], found `".to_string()
                + &s.chars().find(|c| !c.is_ascii_hexdigit() && *c != '-').map(String::from).unwrap_or_default()
                + "` at 1",
            None,
        );
        inv.result().err().unwrap_or_else(not_found)
    })
}

fn pg_array(v: &[i64]) -> String {
    format!("{{{}}}", v.iter().map(i64::to_string).collect::<Vec<_>>().join(","))
}

fn pg_text_array(v: &[String]) -> String {
    let quoted: Vec<String> = v
        .iter()
        .map(|s| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"")))
        .collect();
    format!("{{{}}}", quoted.join(","))
}

/// `RelativeDateTime`: `now`, `now-<N>(m|h|d)` o una fecha ISO; si no, el error de pydantic.
fn relative_datetime(q: &Query, name: &str, inv: &mut Invalid) -> Option<DateTime<Utc>> {
    let v = q.last(name)?;
    match parse_relative(v) {
        Ok(t) => Some(t),
        Err((kind, err)) => {
            let msg = if kind == "datetime_from_date_parsing" {
                format!("Input should be a valid datetime or date, {err}")
            } else {
                format!("Input should be a valid datetime, {err}")
            };
            inv.push(kind, json!(["query", name]), msg, Some(json!({"error": err})));
            None
        }
    }
}

fn parse_relative(v: &str) -> Result<DateTime<Utc>, (&'static str, &'static str)> {
    let now = Utc::now();
    if v == "now" {
        return Ok(now);
    }
    // RELATIVE_TIME_REGEX = r"now\s*\-\s*\d+\s*(m|h|d)\s*$" con `match` (desde el inicio).
    if let Some(rest) = v.strip_prefix("now") {
        let compact: String = rest.chars().filter(|c| !c.is_whitespace()).collect();
        if let Some(body) = compact.strip_prefix('-')
            && let Some(unit) = body.chars().last()
            && matches!(unit, 'm' | 'h' | 'd')
            && body.len() > 1
            && body[..body.len() - 1].chars().all(|c| c.is_ascii_digit())
        {
            let n: i64 = body[..body.len() - 1].parse().unwrap_or(0);
            let d = match unit {
                'm' => chrono::Duration::minutes(n),
                'h' => chrono::Duration::hours(n),
                _ => chrono::Duration::days(n),
            };
            return Ok(now - d);
        }
    }
    if let Ok(t) = DateTime::parse_from_rfc3339(&v.replace(' ', "T")) {
        return Ok(t.with_timezone(&Utc));
    }
    if let Ok(t) = chrono::NaiveDateTime::parse_from_str(&v.replace(' ', "T"), "%Y-%m-%dT%H:%M:%S%.f") {
        return Ok(t.and_utc());
    }
    if let Ok(t) = chrono::NaiveDateTime::parse_from_str(&v.replace(' ', "T"), "%Y-%m-%dT%H:%M") {
        return Ok(t.and_utc());
    }
    if let Ok(d) = chrono::NaiveDate::parse_from_str(v, "%Y-%m-%d") {
        return Ok(d.and_hms_opt(0, 0, 0).expect("medianoche").and_utc());
    }
    Err(speedate_error(v))
}

/// Mensaje de speedate para una fecha que no se pudo leer (los casos comunes).
fn speedate_error(v: &str) -> (&'static str, &'static str) {
    let b = v.as_bytes();
    let digits = |r: std::ops::Range<usize>| b.get(r).is_some_and(|s| s.iter().all(u8::is_ascii_digit));
    let date = "datetime_from_date_parsing";
    if b.len() < 10 {
        return (date, "input is too short");
    }
    if !digits(0..4) {
        return (date, "invalid character in year");
    }
    if b[4] != b'-' {
        return (date, "invalid date separator, expected `-`");
    }
    if !digits(5..7) {
        return (date, "invalid character in month");
    }
    if b[7] != b'-' {
        return (date, "invalid date separator, expected `-`");
    }
    if !digits(8..10) {
        return (date, "invalid character in day");
    }
    let month: u32 = v[5..7].parse().unwrap_or(0);
    if !(1..=12).contains(&month) {
        return (date, "month value is outside expected range of 1-12");
    }
    if b.len() == 10 {
        return (date, "day value is outside expected range");
    }
    ("datetime_parsing", "invalid character in hour")
}
