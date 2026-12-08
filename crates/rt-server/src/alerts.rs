//! Envío de alertas (PLAN fase 5): toma las entregas pendientes y las manda por webhook (forma compatible con Slack,
//! como los webhooks genéricos de GlitchTip) o por correo. Si falla, se reintenta con esperas crecientes.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use rt_store::alerts::Delivery;
use serde_json::{Value, json};

use crate::App;
use crate::metrics::inc;

const BATCH: i64 = 50;
const TIMEOUT: Duration = Duration::from_secs(10);
const LEVELS: [&str; 6] = ["sample", "debug", "info", "warning", "error", "fatal"];

pub async fn run(app: Arc<App>) {
    let mut tick = tokio::time::interval(app.config.alerts_poll);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        let due = match app.store.due_deliveries(BATCH).await {
            Ok(d) => d,
            Err(e) => {
                eprintln!("rabbit-tracer: no pude leer las alertas pendientes: {e}");
                continue;
            }
        };
        for d in due {
            let result = match d.kind.as_str() {
                "webhook" => webhook(&app, &d).await,
                "email" => crate::email::send(&app, &d.target, &subject(&d), &plain_text(&app, &d)).await,
                other => Err(format!("tipo de destinatario desconocido: {other}")),
            };
            let saved = match &result {
                Ok(()) => {
                    inc(&app.metrics.alerts_delivered);
                    app.store.delivery_sent(d.id).await.map(|_| ())
                }
                Err(e) => {
                    inc(&app.metrics.alerts_failed);
                    match app.store.delivery_failed(d.id, d.attempts, e).await {
                        Ok(true) => {
                            inc(&app.metrics.alerts_abandoned);
                            eprintln!(
                                "rabbit-tracer: alerta {} abandonada tras {} intentos: {e}",
                                d.id,
                                d.attempts + 1
                            );
                            Ok(())
                        }
                        Ok(false) => Ok(()),
                        Err(err) => Err(err),
                    }
                }
            };
            if let Err(e) = saved {
                eprintln!("rabbit-tracer: no pude registrar la entrega {}: {e}", d.id);
            }
        }
    }
}

fn short_id(issue: &Value) -> String {
    format!(
        "{}-{}",
        issue["project"].as_str().unwrap_or("").to_uppercase(),
        crate::api::serialize::base32(issue["short_id"].as_i64().unwrap_or(0))
    )
}

fn issue_url(app: &App, issue: &Value) -> String {
    format!(
        "{}/o/{}/issues/{}/",
        app.config.public_url.trim_end_matches('/'),
        issue["organization"].as_str().unwrap_or(""),
        issue["id"]
    )
}

/// Encabezado en una línea: qué pasó y en qué proyecto.
fn headline(d: &Delivery) -> String {
    let project = d.issue["project_name"].as_str().unwrap_or("");
    match d.reason.as_str() {
        "new_issue" => format!("Issue nueva en {project}"),
        "regression" => format!("Regresión en {project}: volvió una issue resuelta"),
        "spike" => format!(
            "Pico en {project}: {} eventos en {} minutos",
            d.threshold, d.window_minutes
        ),
        _ => format!("Prueba de la alerta «{}» de rabbit-tracer", d.rule_name),
    }
}

fn subject(d: &Delivery) -> String {
    match d.issue["title"].as_str() {
        Some(t) => format!("[rabbit-tracer] {}: {t}", headline(d)),
        None => format!("[rabbit-tracer] {}", headline(d)),
    }
}

fn plain_text(app: &App, d: &Delivery) -> String {
    if d.issue.is_null() {
        return format!(
            "{}.\nSi te llegó este correo, la alerta está bien configurada.\n",
            headline(d)
        );
    }
    let i = &d.issue;
    format!(
        "{}\n\n{} ({})\n{}\n\nNivel: {}\nEntorno: {}\nRelease: {}\nEventos: {}\nPrimera vez: {}\nÚltima vez: {}\n\n{}\n\nRegla: {}\n",
        headline(d),
        i["title"].as_str().unwrap_or(""),
        short_id(i),
        i["culprit"].as_str().unwrap_or(""),
        level(i),
        i["environment"].as_str().unwrap_or("-"),
        i["release"].as_str().unwrap_or("-"),
        i["count"],
        i["first_seen"].as_str().unwrap_or(""),
        i["last_seen"].as_str().unwrap_or(""),
        issue_url(app, i),
        d.rule_name,
    )
}

fn level(issue: &Value) -> &'static str {
    usize::try_from(issue["level"].as_i64().unwrap_or(4))
        .ok()
        .and_then(|l| LEVELS.get(l))
        .copied()
        .unwrap_or("error")
}

/// Cuerpo del webhook: `text` y `attachments` como el webhook genérico de GlitchTip (lo entienden Slack, Mattermost,
/// Rocket.Chat y otros), más `rabbit_tracer` con los datos en limpio para quien procese el JSON.
pub fn webhook_body(app: &App, d: &Delivery) -> Value {
    let i = &d.issue;
    let attachments = if i.is_null() {
        vec![]
    } else {
        // Los textos vienen de los eventos (los manda cualquiera con el DSN): se escapan para Slack.
        let text = |k: &str| slack_escape(i[k].as_str().unwrap_or(""));
        let mut fields = vec![json!({"title": "Proyecto", "value": text("project_name"), "short": true})];
        for (title, key) in [("Entorno", "environment"), ("Release", "release")] {
            if i[key].is_string() {
                fields.push(json!({"title": title, "value": text(key), "short": true}));
            }
        }
        fields.push(json!({"title": "Eventos", "value": i["count"].to_string(), "short": true}));
        vec![json!({
            "title": format!("{} ({})", text("title"), short_id(i)),
            "title_link": issue_url(app, i),
            "text": text("culprit"),
            "color": match d.reason.as_str() { "new_issue" => "#e52b50", "regression" => "#ff8c00", _ => "#8b0000" },
            "fields": fields,
        })]
    };
    let mut issue = i.clone();
    if let Some(o) = issue.as_object_mut() {
        o.insert("short_id".into(), json!(short_id(i)));
        o.insert("url".into(), json!(issue_url(app, i)));
        o.insert("level".into(), json!(level(i)));
    }
    json!({
        "text": slack_escape(&headline(d)),
        "attachments": attachments,
        "rabbit_tracer": {"reason": d.reason, "rule": d.rule_name, "issue": issue},
    })
}

/// Direcciones a las que un webhook no debe llegar (red interna, la propia máquina, metadatos de la nube, rangos
/// reservados y de documentación). En IPv6 también se revisa la IPv4 que llevan dentro NAT64 y 6to4.
fn private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            let [a, b, c, _] = v.octets();
            v.is_private()
                || v.is_loopback()
                || v.is_link_local()
                || v.is_unspecified()
                || v.is_broadcast()
                || v.is_multicast()
                || a == 0
                || a >= 240
                || (a == 100 && (64..128).contains(&b))
                || (a == 198 && (b == 18 || b == 19))
                || (a == 192 && b == 0 && (c == 0 || c == 2))
                || (a == 198 && b == 51 && c == 100)
                || (a == 203 && b == 0 && c == 113)
        }
        IpAddr::V6(v) => {
            if let Some(v4) = v.to_ipv4_mapped() {
                return private(IpAddr::V4(v4));
            }
            let s = v.segments();
            let embedded = |hi: u16, lo: u16| {
                IpAddr::V4(std::net::Ipv4Addr::new(
                    (hi >> 8) as u8,
                    hi as u8,
                    (lo >> 8) as u8,
                    lo as u8,
                ))
            };
            if s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
                return private(embedded(s[6], s[7]));
            }
            if s[0] == 0x2002 {
                return private(embedded(s[1], s[2]));
            }
            v.is_loopback()
                || v.is_unspecified()
                || v.is_multicast()
                || (s[0] & 0xfe00) == 0xfc00
                || (s[0] & 0xffc0) == 0xfe80
                || (s[0] & 0xffc0) == 0xfec0
                || (s[0] == 0x2001 && s[1] == 0x0db8)
        }
    }
}

/// Escapa lo que Slack (y compatibles) interpreta como control: `<!channel>`, `<url|texto>`.
fn slack_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

async fn webhook(app: &App, d: &Delivery) -> Result<(), String> {
    let url = reqwest::Url::parse(&d.target).map_err(|e| format!("URL inválida: {e}"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err("el webhook debe ser http o https".into());
    }
    let host = url.host_str().ok_or("URL sin host")?.to_string();
    let port = url.port_or_known_default().unwrap_or(443);
    // Se resuelve aquí y se fija la dirección para que el DNS no pueda cambiarla entre la revisión y la conexión.
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), port))
        .await
        .map_err(|e| format!("no se pudo resolver {host}: {e}"))?
        .collect();
    let addr = addrs
        .iter()
        .find(|a| app.config.alerts_allow_private || !private(a.ip()))
        .copied()
        .ok_or_else(|| format!("{host} apunta a una dirección privada; no se manda"))?;
    let client = crate::http_client::builder(TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        // Con un proxy del entorno (HTTP(S)_PROXY) la dirección fijada no se usaría.
        .no_proxy()
        .resolve(&host, addr)
        .build()
        .map_err(|e| e.to_string())?;
    let r = client
        .post(url)
        .json(&webhook_body(app, d))
        .send()
        .await
        .map_err(|e| format!("sin respuesta: {e}"))?;
    if r.status().is_success() {
        Ok(())
    } else {
        Err(format!("respondió {}", r.status()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_and_special_ranges_are_blocked() {
        for ip in [
            "10.0.0.1",
            "127.0.0.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "198.18.0.1",
            "240.0.0.1",
            "192.0.0.8",
            "192.0.2.1",
            "198.51.100.1",
            "203.0.113.1",
            "::1",
            "fc00::1",
            "fe80::1",
            "fec0::1",
            "::ffff:127.0.0.1",
            "64:ff9b::a9fe:a9fe",
            "2002:7f00:1::1",
            "2001:db8::1",
        ] {
            assert!(private(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["1.1.1.1", "8.8.8.8", "2606:4700::1111", "64:ff9b::101:101"] {
            assert!(!private(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn slack_control_sequences_are_escaped() {
        assert_eq!(
            slack_escape("<!channel> <https://x|clic> & más"),
            "&lt;!channel&gt; &lt;https://x|clic&gt; &amp; más"
        );
    }
}
