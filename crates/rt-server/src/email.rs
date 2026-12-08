//! Correo de las alertas por SMTP (`RT_SMTP_URL`), con rustls.

use std::time::Duration;

use lettre::message::header::ContentType;
use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};

use crate::App;

pub async fn send(app: &App, to: &str, subject: &str, body: &str) -> Result<(), String> {
    let url = app
        .config
        .smtp_url
        .as_deref()
        .ok_or("no hay servidor de correo configurado (RT_SMTP_URL)")?;
    crate::http_client::tls();
    let transport = AsyncSmtpTransport::<Tokio1Executor>::from_url(url)
        .map_err(|e| format!("RT_SMTP_URL inválida: {e}"))?
        .timeout(Some(Duration::from_secs(15)))
        .build();
    let msg = Message::builder()
        .from(
            app.config
                .email_from
                .parse()
                .map_err(|e| format!("RT_EMAIL_FROM inválido: {e}"))?,
        )
        .to(to.parse().map_err(|e| format!("destinatario inválido: {e}"))?)
        .subject(subject)
        .header(ContentType::TEXT_PLAIN)
        .body(body.to_string())
        .map_err(|e| e.to_string())?;
    transport.send(msg).await.map(|_| ()).map_err(|e| format!("SMTP: {e}"))
}
