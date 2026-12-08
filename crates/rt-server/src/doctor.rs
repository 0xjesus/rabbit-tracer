//! `rabbit-tracer doctor`: revisa la instalación y dice qué falta, sin cambiar nada.

use std::time::Duration;

use rt_store::Store;

use crate::Config;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Ok,
    Warning,
    Failure,
}

pub type Finding = (Level, String);

fn ok(s: impl Into<String>) -> Finding {
    (Level::Ok, s.into())
}
fn warn(s: impl Into<String>) -> Finding {
    (Level::Warning, s.into())
}
fn bad(s: impl Into<String>) -> Finding {
    (Level::Failure, s.into())
}

async fn scalar(store: &Store, sql: &str) -> Result<i64, String> {
    let c = store.pool().get().await.map_err(|e| e.to_string())?;
    c.query_one(sql, &[])
        .await
        .map(|r| r.get::<_, i64>(0))
        .map_err(|e| e.to_string())
}

pub async fn run(store: &Store, config: &Config, listen: &str) -> Vec<Finding> {
    let mut out = Vec::new();
    // Base de datos.
    match store.pool().get().await {
        Ok(c) => match c
            .query_one(
                "SELECT current_setting('server_version'), pg_database_size(current_database())",
                &[],
            )
            .await
        {
            Ok(r) => out.push(ok(format!(
                "Postgres {} responde; la base ocupa {} MB",
                r.get::<_, String>(0),
                r.get::<_, i64>(1) / (1 << 20)
            ))),
            Err(e) => out.push(bad(format!("Postgres no responde a consultas: {e}"))),
        },
        Err(e) => {
            out.push(bad(format!("no hay conexión con Postgres (RT_DATABASE_URL): {e}")));
            return out;
        }
    }
    let want = rt_store::backup::schema_version();
    match scalar(store, "SELECT coalesce(max(version), 0)::bigint FROM schema_migrations").await {
        Ok(v) if v == i64::from(want) => out.push(ok(format!("esquema al día (versión {v})"))),
        Ok(v) => out.push(bad(format!(
            "el esquema está en la versión {v} y este binario usa la {want}: corre `rabbit-tracer migrate`"
        ))),
        Err(_) => out.push(bad("la base no tiene esquema: corre `rabbit-tracer migrate`")),
    }
    match scalar(
        store,
        // Particiones semanales `events_pAAAAMMDD` que empiezan el lunes 00:00 UTC.
        "SELECT (to_regclass('events_p' || to_char(date_trunc('week', (now() + interval '7 days') AT TIME ZONE 'UTC'),
                 'YYYYMMDD')) IS NOT NULL)::int::bigint",
    )
    .await
    {
        Ok(n) if n > 0 => out.push(ok("hay partición de eventos para la semana que viene")),
        Ok(_) => out.push(warn(
            "falta la partición de eventos de la semana que viene; el servidor la crea al arrancar y cada hora",
        )),
        Err(e) => out.push(warn(format!("no pude revisar las particiones: {e}"))),
    }
    match scalar(store, "SELECT count(*) FROM organizations").await {
        Ok(0) => out.push(warn(
            "no hay organizaciones: crea una con `rabbit-tracer org create` o importa GlitchTip",
        )),
        Ok(n) => out.push(ok(format!("{n} organizaciones"))),
        Err(e) => out.push(bad(e)),
    }
    // Disco: spool.
    match std::fs::create_dir_all(&config.spool_dir).and_then(|_| {
        let probe = config.spool_dir.join(".doctor");
        std::fs::write(&probe, b"ok")?;
        std::fs::remove_file(probe)
    }) {
        Ok(()) => {
            let files = std::fs::read_dir(&config.spool_dir)
                .map(|d| {
                    d.filter_map(Result::ok)
                        .filter(|e| e.file_name().to_string_lossy().ends_with(".jsonl"))
                        .count()
                })
                .unwrap_or(0);
            if files == 0 {
                out.push(ok(format!(
                    "el spool ({}) se puede escribir y está vacío",
                    config.spool_dir.display()
                )));
            } else {
                out.push(warn(format!(
                    "hay {files} lotes en el spool ({}): el servidor los reintenta solo cuando Postgres responde",
                    config.spool_dir.display()
                )));
            }
        }
        Err(e) => out.push(bad(format!(
            "no se puede escribir en el spool {}: {e} (revisa RT_DATA_DIR y permisos)",
            config.spool_dir.display()
        ))),
    }
    // Red.
    let public_local = config.public_url.contains("127.0.0.1") || config.public_url.contains("localhost");
    if public_local {
        out.push(warn(format!(
            "RT_PUBLIC_URL es {}; los DSN y las ligas de las alertas usan esa dirección. Ponle la URL pública",
            config.public_url
        )));
    } else {
        out.push(ok(format!("URL pública: {}", config.public_url)));
    }
    if !listen.starts_with("127.0.0.1:") && !listen.starts_with("[::1]:") && !listen.starts_with("localhost:") {
        out.push(warn(format!(
            "RT_LISTEN es {listen}: escucha fuera de la máquina. Lo normal es 127.0.0.1 detrás de nginx"
        )));
    }
    if config.metrics_token.is_none() {
        out.push(ok(
            "/metrics solo responde a peticiones locales directas (sin RT_METRICS_TOKEN)",
        ));
    }
    // Alertas.
    match scalar(store, "SELECT count(*) FROM alert_rules WHERE is_active").await {
        Ok(0) => out.push(warn("no hay reglas de alerta activas")),
        Ok(n) => out.push(ok(format!("{n} reglas de alerta activas"))),
        Err(e) => out.push(warn(e)),
    }
    let uses_email = scalar(store, "SELECT count(*) FROM alert_recipients WHERE kind = 'email'")
        .await
        .unwrap_or(0);
    match (&config.smtp_url, uses_email) {
        (None, n) if n > 0 => out.push(bad(format!(
            "{n} destinatarios de alertas por correo y no hay RT_SMTP_URL: esas alertas no van a salir"
        ))),
        (Some(u), _) => match lettre::AsyncSmtpTransport::<lettre::Tokio1Executor>::from_url(u) {
            Ok(_) => out.push(ok("RT_SMTP_URL se entiende")),
            Err(e) => out.push(bad(format!("RT_SMTP_URL inválida: {e}"))),
        },
        _ => {}
    }
    match scalar(
        store,
        "SELECT count(*) FROM deliveries WHERE status = 'abandoned' AND created > now() - interval '7 days'",
    )
    .await
    {
        Ok(0) => {}
        Ok(n) => out.push(warn(format!(
            "{n} alertas abandonadas en los últimos 7 días (ver la tabla deliveries)"
        ))),
        Err(e) => out.push(warn(e)),
    }
    // Espejo.
    if let Some(up) = &config.mirror_upstream {
        let client = crate::http_client::client(Duration::from_secs(5));
        match client
            .get(format!("{}/_health/", up.trim_end_matches('/')))
            .send()
            .await
        {
            Ok(r) => out.push(ok(format!("el espejo {up} responde ({})", r.status()))),
            Err(e) => out.push(bad(format!("el espejo {up} no responde: {e}"))),
        }
    }
    out
}
