//! Seguridad de la cuenta: activar y quitar TOTP, con QR para la app de autenticación.

use std::sync::Arc;

use askama::Template;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::Response;
use rt_store::totp;

use super::{csrf_token, message, post_ctx_user, render, require_user, see_other, set_cookies};
use crate::App;
use crate::oauth::server_error;

const ISSUER: &str = "rabbit-tracer";

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// QR en SVG del URI `otpauth://` (se inserta tal cual: lo genera el servidor, no viene del usuario).
fn qr_svg(data: &str) -> String {
    qrcode::QrCode::new(data.as_bytes())
        .map(|c| {
            c.render::<qrcode::render::svg::Color>()
                .min_dimensions(200, 200)
                .quiet_zone(true)
                .build()
        })
        .unwrap_or_default()
}

#[derive(Template)]
#[template(path = "security.html")]
struct SecurityPage {
    csrf: String,
    enabled: bool,
    secret: String,
    uri: String,
    qr: String,
    /// Códigos de recuperación recién creados: se muestran solo en esta respuesta.
    codes: Vec<String>,
}

async fn email(app: &App, user: i64) -> Result<String, Response> {
    app.store
        .row_json("SELECT email FROM users WHERE id = $1::bigint", &[user.to_string()])
        .await
        .map_err(server_error)
        .map(|r| {
            r.and_then(|r| r["email"].as_str().map(str::to_string))
                .unwrap_or_default()
        })
}

async fn page(app: &App, headers: &HeaderMap, user: i64, codes: Vec<String>) -> Response {
    let enabled = match app.store.totp(user).await {
        Ok(t) => t.is_some(),
        Err(e) => return server_error(e),
    };
    let (secret, uri, qr) = if enabled {
        Default::default()
    } else {
        let account = match email(app, user).await {
            Ok(e) => e,
            Err(r) => return r,
        };
        let secret = totp::new_secret();
        let uri = totp::otpauth_uri(ISSUER, &account, &secret);
        let qr = qr_svg(&uri);
        (secret, uri, qr)
    };
    let (csrf, cookies) = csrf_token(app, headers);
    let mut r = render(
        StatusCode::OK,
        &SecurityPage {
            csrf,
            enabled,
            secret,
            uri,
            qr,
            codes,
        },
    );
    set_cookies(&mut r, cookies);
    r
}

pub(super) async fn security(State(app): State<Arc<App>>, headers: HeaderMap, uri: Uri) -> Response {
    match require_user(&app, &headers, &uri).await {
        Ok(user) => page(&app, &headers, user, vec![]).await,
        Err(r) => r,
    }
}

/// Alta: el secreto viaja en el formulario y se confirma con un código de la app.
pub(super) async fn enable(State(app): State<Arc<App>>, headers: HeaderMap, uri: Uri, body: Bytes) -> Response {
    let (user, form) = match post_ctx_user(&app, &headers, &uri, &body).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    let secret = form.get("secret").unwrap_or("").trim().to_uppercase();
    if totp::base32_decode(&secret).is_none_or(|b| b.len() < 16) {
        return message(
            StatusCode::BAD_REQUEST,
            "Secreto no válido",
            "Recarga la página y vuelve a escanear el código.",
        );
    }
    let Some(step) = totp::verify(&secret, form.get("code").unwrap_or(""), unix_now(), 0) else {
        return message(
            StatusCode::BAD_REQUEST,
            "Código incorrecto",
            "Revisa la hora del teléfono y prueba con el código nuevo.",
        );
    };
    match app.store.enable_totp(user, &secret, step).await {
        Ok(codes) => {
            // Las sesiones abiertas en otros lados no pasaron por el segundo factor: se cierran.
            if let Err(e) = crate::oauth::end_sessions(&app, user, Some(&headers)).await {
                return server_error(e);
            }
            page(&app, &headers, user, codes).await
        }
        Err(e) => server_error(e),
    }
}

/// Baja: pide un código vigente (TOTP o de recuperación).
pub(super) async fn disable(State(app): State<Arc<App>>, headers: HeaderMap, uri: Uri, body: Bytes) -> Response {
    let (user, form) = match post_ctx_user(&app, &headers, &uri, &body).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    match app
        .store
        .check_second_factor(user, form.get("code").unwrap_or(""), unix_now())
        .await
    {
        Ok(true) => {}
        Ok(false) => {
            return message(
                StatusCode::BAD_REQUEST,
                "Código incorrecto",
                "Escribe un código vigente de tu app.",
            );
        }
        Err(e) => return server_error(e),
    }
    match app.store.disable_totp(user).await {
        Ok(()) => match crate::oauth::end_sessions(&app, user, Some(&headers)).await {
            Ok(()) => see_other("/account/security/"),
            Err(e) => server_error(e),
        },
        Err(e) => server_error(e),
    }
}
