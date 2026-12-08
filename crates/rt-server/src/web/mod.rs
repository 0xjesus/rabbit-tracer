//! Interfaz web (PLAN 8, fase 4): HTML renderizado en el servidor con Askama (D-04). Cada pantalla pide la sesión de
//! `/login`, solo muestra organizaciones del usuario (lo ajeno es 404) y escapa todo lo que viene de los eventos
//! (Askama escapa por defecto en las plantillas `.html`). Las acciones son formularios POST con el token CSRF de doble
//! envío de `/login`.

mod admin;
mod security;
mod view;

use std::sync::Arc;

use askama::Template;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use rt_protocol::py;
use rt_store::{IssueQuery, OrgRow};

use crate::App;
use crate::oauth::{Params, csrf_ok, csrf_token, page_redirect, server_error, session_user};
use view::{IssueDetail, IssueItem, KeyItem};

/// Política de contenido: sin scripts en línea ni recursos de otros sitios.
const CSP: &str = "default-src 'self'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; script-src 'self'; \
                   frame-ancestors 'none'; base-uri 'none'; form-action 'self'";
const DEFAULT_QUERY: &str = "is:unresolved";
const PAGE_SIZE: i64 = 50;

pub(crate) fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/", get(home))
        .route("/o/{org}/issues/", get(issues))
        .route("/o/{org}/issues/{id}/", get(issue))
        .route("/o/{org}/issues/bulk", post(bulk))
        .route("/o/{org}/issues/{id}/status", post(issue_status))
        .route("/o/{org}/issues/{id}/delete", post(issue_delete))
        .route("/o/{org}/projects/", get(admin::projects))
        .route("/o/{org}/projects/{project}/", get(project))
        .route("/o/{org}/members/", get(admin::members))
        .route("/o/{org}/stats/", get(admin::stats))
        .route("/account/tokens/", get(admin::tokens).post(admin::token_create))
        .route("/account/tokens/{id}/delete", post(admin::token_delete))
        .route("/account/security/", get(security::security))
        .route("/account/security/totp", post(security::enable))
        .route("/account/security/totp/delete", post(security::disable))
        .route("/logout", post(logout))
}

// ---------- Sesión y organización ----------

/// Usuario de la sesión y organización pedida (con las demás para el selector).
struct Ctx {
    user: i64,
    org: OrgRow,
    orgs: Vec<OrgRow>,
}

/// Sin sesión: a `/login` con la ruta actual en `next`.
async fn require_user(app: &App, headers: &HeaderMap, uri: &Uri) -> Result<i64, Response> {
    match session_user(app, headers).await? {
        Some(u) => Ok(u),
        None => {
            let here = uri.path_and_query().map(|p| p.as_str()).unwrap_or("/");
            Err(page_redirect(&format!("/login?next={}", py::quote_plus(here))))
        }
    }
}

async fn require_org(app: &App, headers: &HeaderMap, uri: &Uri, slug: &str) -> Result<Ctx, Response> {
    let user = require_user(app, headers, uri).await?;
    let orgs = app.store.organizations_for_user(user).await.map_err(server_error)?;
    let org = orgs.iter().find(|o| o.slug == slug).cloned().ok_or_else(not_found)?;
    Ok(Ctx { user, org, orgs })
}

fn render(status: StatusCode, t: &impl Template) -> Response {
    match t.render() {
        Ok(body) => {
            let mut r = (status, body).into_response();
            let h = r.headers_mut();
            h.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/html; charset=utf-8"),
            );
            h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            h.insert("x-frame-options", HeaderValue::from_static("DENY"));
            h.insert("x-content-type-options", HeaderValue::from_static("nosniff"));
            h.insert("referrer-policy", HeaderValue::from_static("same-origin"));
            h.insert("content-security-policy", HeaderValue::from_static(CSP));
            r
        }
        Err(e) => {
            eprintln!("web: error al renderizar: {e}");
            (StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error").into_response()
        }
    }
}

#[derive(Template)]
#[template(path = "message.html")]
struct MessagePage<'a> {
    title: &'a str,
    message: &'a str,
}

fn message(status: StatusCode, title: &str, text: &str) -> Response {
    render(status, &MessagePage { title, message: text })
}

fn not_found() -> Response {
    message(StatusCode::NOT_FOUND, "No encontrado", "No existe o no tienes acceso.")
}

/// Cerrar sesión (POST con CSRF).
async fn logout(State(app): State<Arc<App>>, headers: HeaderMap, uri: Uri, body: Bytes) -> Response {
    if let Err(r) = post_ctx_user(&app, &headers, &uri, &body).await {
        return r;
    }
    match crate::oauth::end_session(&app, &headers).await {
        Ok(cookies) => {
            let mut r = see_other("/login");
            set_cookies(&mut r, cookies);
            r
        }
        Err(e) => crate::oauth::server_error(e),
    }
}

fn see_other(location: &str) -> Response {
    let mut r = StatusCode::SEE_OTHER.into_response();
    if let Ok(v) = HeaderValue::from_str(location) {
        r.headers_mut().insert(header::LOCATION, v);
    }
    r
}

// ---------- Pantallas ----------

async fn home(State(app): State<Arc<App>>, headers: HeaderMap, uri: Uri) -> Response {
    let user = match require_user(&app, &headers, &uri).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    match app.store.organizations_for_user(user).await {
        Ok(orgs) => match orgs.first() {
            Some(o) => page_redirect(&format!("/o/{}/issues/", o.slug)),
            None => message(
                StatusCode::OK,
                "Sin organizaciones",
                "Tu usuario no pertenece a ninguna organización.",
            ),
        },
        Err(e) => server_error(e),
    }
}

#[derive(Template)]
#[template(path = "issues.html")]
struct IssuesPage<'a> {
    org: &'a OrgRow,
    orgs: &'a [OrgRow],
    csrf: String,
    query: &'a str,
    project: &'a str,
    projects: Vec<(String, String)>,
    issues: Vec<IssueItem>,
    page: i64,
    /// Enlaces a la página anterior y a la siguiente (con los mismos filtros), si hay.
    prev: Option<String>,
    next: Option<String>,
}

fn list_url(org: &str, query: &str, project: &str, page: i64) -> String {
    let mut u = format!("/o/{org}/issues/?q={}", py::quote_plus(query));
    if !project.is_empty() {
        u.push_str(&format!("&project={}", py::quote_plus(project)));
    }
    if page > 1 {
        u.push_str(&format!("&page={page}"));
    }
    u
}

async fn issues(State(app): State<Arc<App>>, Path(org): Path<String>, headers: HeaderMap, uri: Uri) -> Response {
    let ctx = match require_org(&app, &headers, &uri, &org).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    let q = Params::parse(uri.query().unwrap_or(""));
    let query = q.get("q").unwrap_or(DEFAULT_QUERY).trim();
    let project = q.get("project").unwrap_or("").trim();
    let page = q
        .get("page")
        .and_then(|p| p.parse::<i64>().ok())
        .filter(|p| (1..=10_000).contains(p))
        .unwrap_or(1);
    let projects = match app.store.projects_for_user(ctx.user, &ctx.org.slug).await {
        Ok(p) => p,
        Err(e) => return server_error(e),
    };
    // Una de más para saber si hay página siguiente.
    let rows = app
        .store
        .list_issues(&IssueQuery {
            organization_id: ctx.org.id,
            project_slug: (!project.is_empty()).then_some(project),
            query: (!query.is_empty()).then_some(query),
            sort: Some("-last_seen"),
            limit: PAGE_SIZE + 1,
            offset: (page - 1) * PAGE_SIZE,
            ..Default::default()
        })
        .await;
    let mut rows = match rows {
        Ok(r) => r,
        Err(e) => return server_error(e),
    };
    let more = rows.len() as i64 > PAGE_SIZE;
    rows.truncate(PAGE_SIZE as usize);
    let (csrf, cookies) = csrf_token(&app, &headers);
    let mut r = render(
        StatusCode::OK,
        &IssuesPage {
            org: &ctx.org,
            orgs: &ctx.orgs,
            csrf,
            query,
            project,
            projects: projects.into_iter().map(|p| (p.slug, p.name)).collect(),
            issues: rows.iter().map(IssueItem::from).collect(),
            page,
            prev: (page > 1).then(|| list_url(&ctx.org.slug, query, project, page - 1)),
            next: more.then(|| list_url(&ctx.org.slug, query, project, page + 1)),
        },
    );
    set_cookies(&mut r, cookies);
    r
}

fn set_cookies(r: &mut Response, cookies: Vec<String>) {
    for c in cookies {
        if let Ok(v) = HeaderValue::from_str(&c) {
            r.headers_mut().append(header::SET_COOKIE, v);
        }
    }
}

#[derive(Template)]
#[template(path = "issue.html")]
struct IssuePage<'a> {
    org: &'a OrgRow,
    orgs: &'a [OrgRow],
    csrf: String,
    d: IssueDetail,
}

async fn issue(
    State(app): State<Arc<App>>,
    Path((org, id)): Path<(String, String)>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    let ctx = match require_org(&app, &headers, &uri, &org).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    let Ok(id) = id.parse::<i64>() else {
        return not_found();
    };
    let row = match app.store.issue_for_user(ctx.user, id).await {
        Ok(Some(i)) if i.organization_id == ctx.org.id => i,
        Ok(_) => return not_found(),
        Err(e) => return server_error(e),
    };
    let d = match view::issue_detail(&app.store, row).await {
        Ok(d) => d,
        Err(e) => return server_error(e),
    };
    let (csrf, cookies) = csrf_token(&app, &headers);
    let mut r = render(
        StatusCode::OK,
        &IssuePage {
            org: &ctx.org,
            orgs: &ctx.orgs,
            csrf,
            d,
        },
    );
    for c in cookies {
        if let Ok(v) = HeaderValue::from_str(&c) {
            r.headers_mut().append(header::SET_COOKIE, v);
        }
    }
    r
}

async fn issue_status(
    State(app): State<Arc<App>>,
    Path((org, id)): Path<(String, String)>,
    headers: HeaderMap,
    uri: Uri,
    body: Bytes,
) -> Response {
    let ctx = match require_org(&app, &headers, &uri, &org).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    let Ok(id) = id.parse::<i64>() else {
        return not_found();
    };
    match app.store.issue_for_user(ctx.user, id).await {
        Ok(Some(i)) if i.organization_id == ctx.org.id => {}
        Ok(_) => return not_found(),
        Err(e) => return server_error(e),
    }
    let form = Params::parse(&String::from_utf8_lossy(&body));
    if !csrf_ok(&app, &headers, &form) {
        return message(
            StatusCode::FORBIDDEN,
            "Formulario vencido",
            "Recarga la página e inténtalo otra vez.",
        );
    }
    let Some(status) = form.get("status").and_then(rt_store::search::status_from_label) else {
        return message(
            StatusCode::BAD_REQUEST,
            "Estado no válido",
            "Usa resolved, ignored o unresolved.",
        );
    };
    if let Err(e) = app.store.set_issue_status(id, status, None).await {
        return server_error(e);
    }
    see_other(&format!("/o/{}/issues/{id}/", ctx.org.slug))
}

/// Issues de la organización por id, o la respuesta de error (404 si alguna no es del usuario o de la organización).
async fn own_issues(app: &App, ctx: &Ctx, ids: &[i64]) -> Result<Vec<rt_store::IssueRow>, Response> {
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        match app.store.issue_for_user(ctx.user, *id).await {
            Ok(Some(i)) if i.organization_id == ctx.org.id => out.push(i),
            Ok(_) => return Err(not_found()),
            Err(e) => return Err(server_error(e)),
        }
    }
    Ok(out)
}

/// Sesión y CSRF de un formulario POST que no depende de una organización.
async fn post_ctx_user(app: &App, headers: &HeaderMap, uri: &Uri, body: &Bytes) -> Result<(i64, Params), Response> {
    let user = require_user(app, headers, uri).await?;
    let form = Params::parse(&String::from_utf8_lossy(body));
    if !csrf_ok(app, headers, &form) {
        return Err(message(
            StatusCode::FORBIDDEN,
            "Formulario vencido",
            "Recarga la página e inténtalo otra vez.",
        ));
    }
    Ok((user, form))
}

/// Sesión, organización y CSRF de un formulario POST.
async fn post_ctx(
    app: &App,
    headers: &HeaderMap,
    uri: &Uri,
    org: &str,
    body: &Bytes,
) -> Result<(Ctx, Params), Response> {
    let ctx = require_org(app, headers, uri, org).await?;
    let form = Params::parse(&String::from_utf8_lossy(body));
    if !csrf_ok(app, headers, &form) {
        return Err(message(
            StatusCode::FORBIDDEN,
            "Formulario vencido",
            "Recarga la página e inténtalo otra vez.",
        ));
    }
    Ok((ctx, form))
}

#[derive(Template)]
#[template(path = "confirm_delete.html")]
struct ConfirmDeletePage<'a> {
    org: &'a OrgRow,
    orgs: &'a [OrgRow],
    csrf: &'a str,
    action: String,
    issues: Vec<IssueItem>,
}

/// Borrar pide confirmar en una página aparte (sin JavaScript): el formulario vuelve con `confirm=yes`.
fn confirm_delete(ctx: &Ctx, form: &Params, action: String, issues: &[rt_store::IssueRow]) -> Option<Response> {
    if form.get("confirm") == Some("yes") {
        return None;
    }
    Some(render(
        StatusCode::OK,
        &ConfirmDeletePage {
            org: &ctx.org,
            orgs: &ctx.orgs,
            csrf: form.get("csrfmiddlewaretoken").unwrap_or(""),
            action,
            issues: issues.iter().map(IssueItem::from).collect(),
        },
    ))
}

async fn issue_delete(
    State(app): State<Arc<App>>,
    Path((org, id)): Path<(String, String)>,
    headers: HeaderMap,
    uri: Uri,
    body: Bytes,
) -> Response {
    let (ctx, form) = match post_ctx(&app, &headers, &uri, &org, &body).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    let Ok(id) = id.parse::<i64>() else {
        return not_found();
    };
    let issues = match own_issues(&app, &ctx, &[id]).await {
        Ok(i) => i,
        Err(r) => return r,
    };
    if let Some(r) = confirm_delete(&ctx, &form, format!("/o/{}/issues/{id}/delete", ctx.org.slug), &issues) {
        return r;
    }
    if let Err(e) = app.store.delete_issue(id).await {
        return server_error(e);
    }
    see_other(&format!("/o/{}/issues/", ctx.org.slug))
}

/// Acciones sobre varias issues de la lista: `action` = resolved, ignored, unresolved, delete o merge; `ids` repetido.
async fn bulk(
    State(app): State<Arc<App>>,
    Path(org): Path<String>,
    headers: HeaderMap,
    uri: Uri,
    body: Bytes,
) -> Response {
    let (ctx, form) = match post_ctx(&app, &headers, &uri, &org, &body).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    let Ok(mut ids) = form
        .get_all("ids")
        .map(str::parse::<i64>)
        .collect::<Result<Vec<_>, _>>()
    else {
        return not_found();
    };
    ids.sort_unstable();
    ids.dedup();
    let action = form.get("action").unwrap_or("");
    let status = rt_store::search::status_from_label(action);
    if status.is_none() && action != "delete" && action != "merge" {
        return message(
            StatusCode::BAD_REQUEST,
            "Acción no válida",
            "Usa resolver, ignorar, reabrir, borrar o fusionar.",
        );
    }
    let issues = match own_issues(&app, &ctx, &ids).await {
        Ok(i) => i,
        Err(r) => return r,
    };
    let list = format!("/o/{}/issues/", ctx.org.slug);
    let result = match (status, action) {
        (Some(st), _) => {
            for i in &issues {
                if let Err(e) = app.store.set_issue_status(i.id, st, None).await {
                    return server_error(e);
                }
            }
            Ok(list)
        }
        (None, "delete") => {
            if let Some(r) = confirm_delete(&ctx, &form, format!("/o/{}/issues/bulk", ctx.org.slug), &issues) {
                return r;
            }
            for i in &issues {
                if let Err(e) = app.store.delete_issue(i.id).await {
                    return server_error(e);
                }
            }
            Ok(list)
        }
        _ => {
            if issues.len() < 2 || issues.iter().any(|i| i.project.0 != issues[0].project.0) {
                return message(
                    StatusCode::BAD_REQUEST,
                    "No se pueden fusionar",
                    "Elige dos o más issues del mismo proyecto.",
                );
            }
            // Queda la más antigua.
            let target = issues[0].id;
            let sources: Vec<i64> = issues[1..].iter().map(|i| i.id).collect();
            app.store
                .merge_issues(target, &sources)
                .await
                .map(|()| format!("/o/{}/issues/{target}/", ctx.org.slug))
        }
    };
    match result {
        Ok(to) => see_other(&to),
        Err(e) => server_error(e),
    }
}

#[derive(Template)]
#[template(path = "project.html")]
struct ProjectPage<'a> {
    org: &'a OrgRow,
    orgs: &'a [OrgRow],
    name: String,
    slug: String,
    platform: String,
    keys: Vec<KeyItem>,
}

async fn project(
    State(app): State<Arc<App>>,
    Path((org, slug)): Path<(String, String)>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    let ctx = match require_org(&app, &headers, &uri, &org).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    let projects = match app.store.projects_for_user(ctx.user, &ctx.org.slug).await {
        Ok(p) => p,
        Err(e) => return server_error(e),
    };
    let Some(p) = projects.into_iter().find(|p| p.slug == slug) else {
        return not_found();
    };
    let keys = match view::project_keys(&app.store, p.id, &app.config.public_url).await {
        Ok(k) => k,
        Err(e) => return server_error(e),
    };
    render(
        StatusCode::OK,
        &ProjectPage {
            org: &ctx.org,
            orgs: &ctx.orgs,
            name: p.name,
            slug: p.slug,
            platform: p.platform.unwrap_or_default(),
            keys,
        },
    )
}
