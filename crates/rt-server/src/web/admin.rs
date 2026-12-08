//! Pantallas de administración: proyectos, miembros y equipos, estadísticas de ingesta y tokens personales.

use std::sync::Arc;

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::Response;
use rt_store::{OrgRow, SCOPE_NAMES, Scopes};
use serde_json::Value;

use super::{
    Ctx, csrf_token, message, not_found, post_ctx_user, render, require_org, require_user, see_other, set_cookies,
};
use crate::App;
use crate::oauth::server_error;

const ROLES: [&str; 4] = ["member", "admin", "manager", "owner"];
/// Ventanas de las estadísticas: últimas 24 horas y últimos 30 días.
const STATS_WINDOWS: [(&str, &str); 2] = [("24 horas", "1 day"), ("30 días", "30 days")];

fn text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn date(v: &Value) -> String {
    text(v).get(..10).unwrap_or_default().to_string()
}

macro_rules! ctx_or_return {
    ($e:expr) => {
        match $e.await {
            Ok(c) => c,
            Err(r) => return r,
        }
    };
}

macro_rules! db {
    ($e:expr) => {
        match $e.await {
            Ok(v) => v,
            Err(e) => return server_error(e),
        }
    };
}

// ---------- Proyectos ----------

#[derive(Template)]
#[template(path = "projects.html")]
struct ProjectsPage<'a> {
    org: &'a OrgRow,
    orgs: &'a [OrgRow],
    projects: Vec<(String, String, String)>,
}

pub(super) async fn projects(
    State(app): State<Arc<App>>,
    Path(org): Path<String>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    let ctx: Ctx = ctx_or_return!(require_org(&app, &headers, &uri, &org));
    let rows = db!(app.store.projects_for_user(ctx.user, &ctx.org.slug));
    render(
        StatusCode::OK,
        &ProjectsPage {
            org: &ctx.org,
            orgs: &ctx.orgs,
            projects: rows
                .into_iter()
                .map(|p| (p.slug, p.name, p.platform.unwrap_or_default()))
                .collect(),
        },
    )
}

// ---------- Miembros y equipos ----------

struct Member {
    email: String,
    name: String,
    role: &'static str,
    pending: bool,
}

struct Team {
    slug: String,
    members: Vec<String>,
}

#[derive(Template)]
#[template(path = "members.html")]
struct MembersPage<'a> {
    org: &'a OrgRow,
    orgs: &'a [OrgRow],
    members: Vec<Member>,
    teams: Vec<Team>,
}

pub(super) async fn members(
    State(app): State<Arc<App>>,
    Path(org): Path<String>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    let ctx: Ctx = ctx_or_return!(require_org(&app, &headers, &uri, &org));
    let id = ctx.org.id.to_string();
    let members = db!(app.store.rows_json(
        "SELECT coalesce(u.email, m.email) AS email, coalesce(u.name, '') AS name, m.role, m.user_id IS NULL AS pending
         FROM organization_users m LEFT JOIN users u ON u.id = m.user_id
         WHERE m.organization_id = $1::bigint ORDER BY m.role DESC, 1",
        std::slice::from_ref(&id),
    ));
    let teams = db!(app.store.rows_json(
        "SELECT t.slug, coalesce(array_agg(coalesce(u.email, m.email) ORDER BY 1) FILTER (WHERE m.id IS NOT NULL), '{}') AS members
         FROM teams t LEFT JOIN team_members tm ON tm.team_id = t.id
         LEFT JOIN organization_users m ON m.id = tm.organization_user_id LEFT JOIN users u ON u.id = m.user_id
         WHERE t.organization_id = $1::bigint GROUP BY t.id, t.slug ORDER BY t.slug",
        std::slice::from_ref(&id),
    ));
    render(
        StatusCode::OK,
        &MembersPage {
            org: &ctx.org,
            orgs: &ctx.orgs,
            members: members
                .iter()
                .map(|m| Member {
                    email: text(&m["email"]),
                    name: text(&m["name"]),
                    role: m["role"]
                        .as_u64()
                        .and_then(|r| ROLES.get(r as usize))
                        .copied()
                        .unwrap_or(""),
                    pending: m["pending"].as_bool().unwrap_or(false),
                })
                .collect(),
            teams: teams
                .iter()
                .map(|t| Team {
                    slug: text(&t["slug"]),
                    members: t["members"]
                        .as_array()
                        .map(|a| a.iter().map(text).collect())
                        .unwrap_or_default(),
                })
                .collect(),
        },
    )
}

// ---------- Estadísticas de ingesta ----------

struct StatRow {
    project: String,
    category: String,
    outcome: String,
    reason: String,
    count: i64,
}

#[derive(Template)]
#[template(path = "stats.html")]
struct StatsPage<'a> {
    org: &'a OrgRow,
    orgs: &'a [OrgRow],
    windows: Vec<(&'static str, Vec<StatRow>)>,
}

/// Qué llegó y qué se descartó (y por qué), por proyecto: GlitchTip solo muestra lo aceptado.
pub(super) async fn stats(
    State(app): State<Arc<App>>,
    Path(org): Path<String>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    let ctx: Ctx = ctx_or_return!(require_org(&app, &headers, &uri, &org));
    let mut windows = Vec::new();
    for (label, interval) in STATS_WINDOWS {
        let rows = db!(app.store.rows_json(
            &format!(
                "SELECT p.slug AS project, s.category, s.outcome, s.reason, sum(s.count)::bigint AS count
                 FROM stats_hourly s JOIN projects p ON p.id = s.project_id
                 WHERE p.organization_id = $1::bigint AND s.hour >= date_trunc('hour', now() - interval '{interval}')
                 GROUP BY 1, 2, 3, 4 ORDER BY 1, s.outcome <> 'accepted', 5 DESC"
            ),
            &[ctx.org.id.to_string()],
        ));
        windows.push((
            label,
            rows.iter()
                .map(|r| StatRow {
                    project: text(&r["project"]),
                    category: text(&r["category"]),
                    outcome: text(&r["outcome"]),
                    reason: text(&r["reason"]),
                    count: r["count"].as_i64().unwrap_or(0),
                })
                .collect(),
        ));
    }
    render(
        StatusCode::OK,
        &StatsPage {
            org: &ctx.org,
            orgs: &ctx.orgs,
            windows,
        },
    )
}

// ---------- Tokens personales ----------

struct TokenItem {
    id: i64,
    label: String,
    prefix: String,
    scopes: String,
    created: String,
}

#[derive(Template)]
#[template(path = "tokens.html")]
struct TokensPage {
    csrf: String,
    tokens: Vec<TokenItem>,
    scope_names: &'static [&'static str],
    /// El token recién creado: se muestra solo en esta respuesta.
    created: Option<String>,
}

async fn tokens_page(app: &App, headers: &HeaderMap, user: i64, created: Option<String>) -> Response {
    let rows = db!(app.store.rows_json(
        "SELECT id, label, token_prefix, scopes, created FROM api_tokens WHERE user_id = $1::bigint ORDER BY id",
        &[user.to_string()],
    ));
    let (csrf, cookies) = csrf_token(app, headers);
    let mut r = render(
        StatusCode::OK,
        &TokensPage {
            csrf,
            tokens: rows
                .iter()
                .map(|t| TokenItem {
                    id: t["id"].as_i64().unwrap_or(0),
                    label: text(&t["label"]),
                    prefix: text(&t["token_prefix"]),
                    scopes: Scopes::from_bits(t["scopes"].as_u64().unwrap_or(0)).names().join(" "),
                    created: date(&t["created"]),
                })
                .collect(),
            scope_names: &SCOPE_NAMES,
            created,
        },
    );
    set_cookies(&mut r, cookies);
    r
}

pub(super) async fn tokens(State(app): State<Arc<App>>, headers: HeaderMap, uri: Uri) -> Response {
    let user = ctx_or_return!(require_user(&app, &headers, &uri));
    tokens_page(&app, &headers, user, None).await
}

pub(super) async fn token_create(State(app): State<Arc<App>>, headers: HeaderMap, uri: Uri, body: Bytes) -> Response {
    let (user, form) = ctx_or_return!(post_ctx_user(&app, &headers, &uri, &body));
    let label = form.get("label").unwrap_or("").trim();
    let Ok(scopes) = Scopes::from_names(form.get_all("scopes")) else {
        return message(StatusCode::BAD_REQUEST, "Scope no válido", "Elige scopes de la lista.");
    };
    if label.is_empty() || label.chars().count() > 255 {
        return message(
            StatusCode::BAD_REQUEST,
            "Falta el nombre",
            "Ponle un nombre al token (hasta 255 letras).",
        );
    }
    let token = db!(app.store.create_token(user, label, scopes, None));
    tokens_page(&app, &headers, user, Some(token)).await
}

pub(super) async fn token_delete(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    uri: Uri,
    body: Bytes,
) -> Response {
    let (user, _) = ctx_or_return!(post_ctx_user(&app, &headers, &uri, &body));
    let Ok(id) = id.parse::<i64>() else {
        return not_found();
    };
    let n = db!(app.store.exec_text(
        "DELETE FROM api_tokens WHERE id = $1::bigint AND user_id = $2::bigint",
        &[id.to_string(), user.to_string()],
    ));
    if n == 0 {
        return not_found();
    }
    see_other("/account/tokens/")
}
