//! Alertas mínimas (PLAN fase 5): issue nueva, regresión y pico, por webhook, con reintentos.

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Bytes;
use axum::http::StatusCode;
use common::{Server, eid, envelope};
use rt_server::Config;
use serde_json::Value;

const Q: &str = "?sentry_key=0123456789abcdef0123456789abcdef&sentry_version=7";

type Seen = Arc<Mutex<Vec<Value>>>;

/// Receptor de webhooks: guarda cada JSON y contesta con los status de `script` en orden (después, 200).
async fn receiver(script: Vec<StatusCode>) -> (String, Seen) {
    let seen: Seen = Arc::default();
    let s = seen.clone();
    let script = Arc::new(Mutex::new(script.into_iter()));
    let app = axum::Router::new().fallback(move |body: Bytes| {
        let (s, script) = (s.clone(), script.clone());
        async move {
            s.lock()
                .unwrap()
                .push(serde_json::from_slice(&body).unwrap_or(Value::Null));
            script.lock().unwrap().next().unwrap_or(StatusCode::OK)
        }
    });
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    (format!("http://{addr}/hook"), seen)
}

fn config() -> Config {
    Config {
        batch_wait: Duration::from_millis(20),
        alerts_poll: Duration::from_millis(100),
        alerts_allow_private: true,
        ..Config::default()
    }
}

fn error(n: u128, kind: &str, release: &str) -> String {
    let ev = format!(
        r#"{{"event_id":"{}","level":"error","platform":"node","release":"{release}","environment":"production","exception":{{"values":[{{"type":"{kind}","value":"falló"}}]}}}}"#,
        eid(n)
    );
    envelope(
        &format!(r#"{{"event_id":"{}"}}"#, eid(n)),
        &[(r#"{"type":"event"}"#, &ev)],
    )
}

async fn send(s: &Server, n: u128, kind: &str, release: &str) {
    let r = s
        .post(&format!("/api/1/envelope/{Q}"), &[], error(n, kind, release))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

async fn wait_seen(seen: &Seen, n: usize) -> Vec<Value> {
    for _ in 0..100 {
        if seen.lock().unwrap().len() >= n {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    seen.lock().unwrap().clone()
}

/// Espera hasta 10 s a que la consulta devuelva `want` (la máquina de pruebas puede estar muy cargada).
async fn wait_scalar(s: &Server, sql: &str, want: i64) -> i64 {
    let mut got = s.scalar(sql).await;
    for _ in 0..200 {
        if got == want {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        got = s.scalar(sql).await;
    }
    got
}

async fn rule(s: &Server, kind: &str, threshold: i32, window: i32, url: &str) -> i64 {
    let id = s
        .store
        .create_alert_rule(1, &format!("regla {kind}"), kind, threshold, window)
        .await
        .unwrap();
    s.store.add_alert_recipient(id, "webhook", url).await.unwrap();
    id
}

#[tokio::test]
async fn new_issue_and_regression_reach_the_webhook() {
    let s = Server::start(config()).await;
    let (url, seen) = receiver(vec![]).await;
    rule(&s, "new_issue", 0, 0, &url).await;
    rule(&s, "regression", 0, 0, &url).await;
    send(&s, 1, "PagoError", "tienda@1.4.0").await;
    let got = wait_seen(&seen, 1).await;
    assert_eq!(got.len(), 1, "{got:?}");
    let a = &got[0];
    assert_eq!(a["rabbit_tracer"]["reason"], "new_issue");
    assert_eq!(a["rabbit_tracer"]["issue"]["environment"], "production");
    assert_eq!(a["rabbit_tracer"]["issue"]["release"], "tienda@1.4.0");
    assert_eq!(a["rabbit_tracer"]["issue"]["project"], "bench");
    // Forma de webhook compatible con Slack (la de GlitchTip): texto y adjunto con título, liga y campos.
    assert!(a["text"].as_str().unwrap().contains("Issue nueva"), "{a}");
    let att = &a["attachments"][0];
    assert!(att["title"].as_str().unwrap().contains("PagoError"), "{a}");
    assert!(
        att["title_link"].as_str().unwrap().ends_with("/o/bench/issues/1/"),
        "{a}"
    );
    // El segundo evento de la misma issue no avisa.
    send(&s, 2, "PagoError", "tienda@1.4.0").await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(seen.lock().unwrap().len(), 1);
    // Resuelta y vuelve a pasar: regresión.
    s.store
        .exec_text("UPDATE issues SET status = 1 WHERE id = 1", &[])
        .await
        .unwrap();
    send(&s, 3, "PagoError", "tienda@1.4.0").await;
    let got = wait_seen(&seen, 2).await;
    assert_eq!(got.len(), 2, "{got:?}");
    assert_eq!(got[1]["rabbit_tracer"]["reason"], "regression");
    assert!(got[1]["text"].as_str().unwrap().contains("Regresión"), "{}", got[1]);
    s.finish().await;
}

/// En `new_issue` y `regression`, umbral y minutos son un tope: como mucho `umbral` avisos por ventana, para que un
/// despliegue roto que abre muchas issues a la vez no inunde el correo. Con 0 no hay tope (como antes).
#[tokio::test]
async fn new_issue_alerts_are_capped_per_window() {
    let s = Server::start(config()).await;
    let (url, seen) = receiver(vec![]).await;
    rule(&s, "new_issue", 2, 60, &url).await;
    for (n, kind) in [(1, "UnoError"), (2, "DosError"), (3, "TresError"), (4, "CuatroError")] {
        send(&s, n, kind, "x").await;
    }
    let issues = wait_scalar(&s, "SELECT count(*) FROM issues", 4).await;
    assert_eq!(issues, 4);
    tokio::time::sleep(Duration::from_millis(600)).await;
    let got = seen.lock().unwrap().clone();
    assert_eq!(got.len(), 2, "tope de 2 por ventana: {got:?}");
    s.finish().await;
}

#[tokio::test]
async fn new_issue_cap_counts_issues_in_the_same_batch() {
    let s = Server::start(config()).await;
    let (url, seen) = receiver(vec![]).await;
    rule(&s, "new_issue", 1, 60, &url).await;
    // Tres issues nuevas a la vez (caen en el mismo lote de escritura): solo un aviso.
    tokio::join!(send(&s, 1, "AError", "x"), send(&s, 2, "BError", "x"),);
    send(&s, 3, "CError", "x").await;
    wait_scalar(&s, "SELECT count(*) FROM issues", 3).await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(seen.lock().unwrap().len(), 1);
    s.finish().await;
}

#[tokio::test]
async fn spike_fires_once_per_window() {
    let s = Server::start(config()).await;
    let (url, seen) = receiver(vec![]).await;
    rule(&s, "spike", 3, 5, &url).await;
    for n in 1..=2 {
        send(&s, n, "Lento", "x").await;
    }
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(seen.lock().unwrap().len(), 0, "dos eventos no son pico");
    send(&s, 3, "Lento", "x").await;
    let got = wait_seen(&seen, 1).await;
    assert_eq!(got.len(), 1);
    assert_eq!(got[0]["rabbit_tracer"]["reason"], "spike");
    assert!(
        got[0]["text"].as_str().unwrap().contains("3 eventos en 5 minutos"),
        "{}",
        got[0]
    );
    for n in 4..=8 {
        send(&s, n, "Lento", "x").await;
    }
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(seen.lock().unwrap().len(), 1, "un solo aviso por ventana");
    s.finish().await;
}

#[tokio::test]
async fn failed_deliveries_are_retried_and_then_abandoned() {
    let s = Server::start(config()).await;
    let (url, seen) = receiver(vec![StatusCode::INTERNAL_SERVER_ERROR]).await;
    rule(&s, "new_issue", 0, 0, &url).await;
    send(&s, 1, "Caída", "x").await;
    wait_seen(&seen, 1).await;
    assert_eq!(
        wait_scalar(&s, "SELECT count(*) FROM deliveries WHERE status = 'pending' AND attempts = 1 AND next_attempt > now() + interval '20 seconds'", 1)
            .await,
        1,
        "tras el 500 queda pendiente con espera"
    );
    // Llega la hora del reintento: esta vez el receptor contesta 200.
    s.store
        .exec_text("UPDATE deliveries SET next_attempt = now()", &[])
        .await
        .unwrap();
    wait_seen(&seen, 2).await;
    assert_eq!(
        wait_scalar(
            &s,
            "SELECT count(*) FROM deliveries WHERE status = 'sent' AND attempts = 2",
            1
        )
        .await,
        1
    );
    // Un destino que nunca responde bien se abandona tras agotar los reintentos.
    let id = s.store.test_alert_rule(1).await.unwrap();
    assert_eq!(id, 1);
    s.store
        .exec_text("UPDATE alert_recipients SET target = 'http://127.0.0.1:9/nadie'", &[])
        .await
        .unwrap();
    for attempt in 1..=rt_store::alerts::BACKOFF_SECONDS.len() + 1 {
        s.store
            .exec_text(
                "UPDATE deliveries SET next_attempt = now() WHERE status = 'pending'",
                &[],
            )
            .await
            .unwrap();
        let sql = format!("SELECT count(*) FROM deliveries WHERE reason = 'test' AND attempts = {attempt}");
        assert_eq!(wait_scalar(&s, &sql, 1).await, 1, "intento {attempt}");
    }
    assert_eq!(
        wait_scalar(
            &s,
            "SELECT count(*) FROM deliveries WHERE status = 'abandoned' AND attempts = 7 AND last_error <> ''",
            1
        )
        .await,
        1
    );
    s.finish().await;
}

#[tokio::test]
async fn webhooks_to_private_addresses_are_blocked_by_default() {
    let s = Server::start(Config {
        alerts_allow_private: false,
        ..config()
    })
    .await;
    let (url, seen) = receiver(vec![]).await;
    rule(&s, "new_issue", 0, 0, &url).await;
    send(&s, 1, "Interna", "x").await;
    assert_eq!(
        wait_scalar(
            &s,
            "SELECT count(*) FROM deliveries WHERE attempts = 1 AND last_error LIKE '%privada%'",
            1
        )
        .await,
        1
    );
    assert_eq!(seen.lock().unwrap().len(), 0, "no debe llegar a 127.0.0.1");
    s.finish().await;
}

/// Servidor SMTP mínimo que guarda el DATA de cada correo.
async fn smtp() -> (String, Arc<Mutex<Vec<String>>>) {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let mails: Arc<Mutex<Vec<String>>> = Arc::default();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let m = mails.clone();
    tokio::spawn(async move {
        loop {
            let (sock, _) = l.accept().await.unwrap();
            let m = m.clone();
            tokio::spawn(async move {
                let (r, mut w) = sock.into_split();
                let mut lines = BufReader::new(r).lines();
                w.write_all(b"220 prueba ESMTP\r\n").await.unwrap();
                let (mut data, mut body) = (false, String::new());
                while let Ok(Some(line)) = lines.next_line().await {
                    if data {
                        if line == "." {
                            data = false;
                            m.lock().unwrap().push(std::mem::take(&mut body));
                            w.write_all(b"250 ok\r\n").await.unwrap();
                        } else {
                            body.push_str(&line);
                            body.push('\n');
                        }
                        continue;
                    }
                    let cmd = line.to_ascii_uppercase();
                    let reply: &[u8] = if cmd.starts_with("EHLO") {
                        b"250 prueba\r\n"
                    } else if cmd.starts_with("DATA") {
                        data = true;
                        b"354 sigue\r\n"
                    } else if cmd.starts_with("QUIT") {
                        w.write_all(b"221 adios\r\n").await.unwrap();
                        break;
                    } else {
                        b"250 ok\r\n"
                    };
                    w.write_all(reply).await.unwrap();
                }
            });
        }
    });
    (format!("smtp://{addr}"), mails)
}

#[tokio::test]
async fn alerts_go_by_email() {
    let (url, mails) = smtp().await;
    let s = Server::start(Config {
        smtp_url: Some(url),
        email_from: "rabbit-tracer <alertas@example.com>".into(),
        ..config()
    })
    .await;
    let r = s
        .store
        .create_alert_rule(1, "nuevas por correo", "new_issue", 0, 0)
        .await
        .unwrap();
    s.store
        .add_alert_recipient(r, "email", "ana@example.com")
        .await
        .unwrap();
    send(&s, 1, "CorreoError", "tienda@2.0.1").await;
    let mut got = vec![];
    for _ in 0..100 {
        got = mails.lock().unwrap().clone();
        if !got.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(got.len(), 1);
    let mail = &got[0];
    assert!(mail.contains("To: ana@example.com"), "{mail}");
    assert!(
        mail.contains("Subject: [rabbit-tracer] Issue nueva en Bench: CorreoError"),
        "{mail}"
    );
    assert!(mail.contains("Release: tienda@2.0.1"), "{mail}");
    assert!(mail.contains("/o/bench/issues/1/"), "{mail}");
    s.finish().await;
}
