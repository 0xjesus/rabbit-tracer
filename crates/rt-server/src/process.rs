//! De lo recibido a la fila que se guarda: normalización, agrupación `gt1`, tags y datos del evento
//! (`process_issue_events` de GlitchTip 6.2.6, informe A 5.5).

use chrono::{DateTime, Utc};
use rt_protocol::event::Rejected;
use rt_store::NewEvent;
use serde_json::{Map, Value};
use uuid::Uuid;

/// Qué llegó: un evento (envelope o store) o un informe CSP (`/security/`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Event,
    Csp,
    /// `user_report` o `feedback`, ya convertido a `{event_id, name, email, comments}`.
    UserReport,
}

/// Un ítem aceptado por la capa HTTP y encolado para procesar.
#[derive(Debug, Clone)]
pub struct Incoming {
    pub kind: Kind,
    pub project_id: i64,
    pub organization_id: i64,
    pub received: DateTime<Utc>,
    /// JSON crudo del evento, o del objeto `csp-report`.
    pub payload: Vec<u8>,
    /// `event_id` ya resuelto por la capa HTTP (ítem, cabecera del envelope o generado).
    pub event_id: Uuid,
    /// IP del cliente ya anonimizada si corresponde; solo si es pública.
    pub client_ip: Option<String>,
}

/// Campos del evento que GlitchTip guarda en `data` (`process_event.py:920-936`).
/// `.dict(exclude_none=True)` de un modelo: quita los campos nulos de primer nivel; lo de adentro queda igual.
fn strip_nulls(v: &Value) -> Value {
    match v {
        Value::Object(o) => Value::Object(
            o.iter()
                .filter(|(_, x)| !x.is_null())
                .map(|(k, x)| (k.clone(), x.clone()))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn non_empty_str(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned)
}

fn timestamp_of(event: &Value, received: DateTime<Utc>) -> DateTime<Utc> {
    event
        .get("timestamp")
        .and_then(rt_protocol::header::datetime_micros)
        .and_then(DateTime::from_timestamp_micros)
        .unwrap_or(received)
}

/// Prepara un evento del SDK.
pub fn prepare(i: &Incoming) -> Result<NewEvent, Rejected> {
    match i.kind {
        Kind::Event => prepare_event(i),
        Kind::Csp => prepare_csp(i),
        Kind::UserReport => Err(Rejected("user_report")),
    }
}

fn lax_text(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(rt_protocol::py::number_str(n)),
        _ => None,
    }
}

/// `UserReportPayload` y `FeedbackPayload.to_user_report_data` de GlitchTip: `{event_id, name, email, comments}` con
/// nombre a 128 y correo a 254. `None` si no valida (GlitchTip salta el ítem).
pub fn user_report_data(item_type: &str, payload: &[u8]) -> Option<Value> {
    let v: Value = serde_json::from_slice(payload).ok()?;
    let o = v.as_object()?;
    let text = |src: &serde_json::Map<String, Value>, k: &str| -> Option<String> {
        match src.get(k) {
            None => Some(String::new()),
            other => lax_text(other),
        }
    };
    let (event_id, name, email, comments) = if item_type == "feedback" {
        if let Some(id) = o.get("event_id").filter(|v| !v.is_null()) {
            rt_protocol::header::parse_uuid(id.as_str()?)?;
        }
        let fb = match o.get("contexts")?.as_object()?.get("feedback") {
            None | Some(Value::Null) => serde_json::Map::new(),
            Some(f) => f.as_object()?.clone(),
        };
        let associated = match fb.get("associated_event_id") {
            None | Some(Value::Null) => None,
            other => Some(lax_text(other)?),
        };
        (
            associated,
            text(&fb, "name")?,
            text(&fb, "contact_email")?,
            text(&fb, "message")?,
        )
    } else {
        let id = match o.get("event_id") {
            None | Some(Value::Null) => None,
            Some(id) => Some(rt_protocol::header::parse_uuid(id.as_str()?)?),
        };
        (id, text(o, "name")?, text(o, "email")?, text(o, "comments")?)
    };
    Some(serde_json::json!({
        "event_id": event_id,
        "name": name.chars().take(128).collect::<String>(),
        "email": email.chars().take(254).collect::<String>(),
        "comments": comments,
    }))
}

/// El reporte encolado, listo para guardar. Un `event_id` que no es UUID se descarta, como en GlitchTip.
pub fn prepare_user_report(i: &Incoming) -> Option<rt_store::NewUserReport> {
    let v: Value = serde_json::from_slice(&i.payload).ok()?;
    let event_id = match v.get("event_id").and_then(Value::as_str) {
        None => None,
        Some(id) => Some(Uuid::parse_str(&rt_protocol::header::parse_uuid(id)?).ok()?),
    };
    let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
    Some(rt_store::NewUserReport {
        project_id: i.project_id,
        event_id,
        name: s("name"),
        email: s("email"),
        comments: s("comments"),
    })
}

fn prepare_event(i: &Incoming) -> Result<NewEvent, Rejected> {
    let raw: Value = serde_json::from_slice(&i.payload).map_err(|_| Rejected("json"))?;
    let mut ev = rt_protocol::event::normalize(&raw)?;
    if let (Some(ip), Some(obj)) = (&i.client_ip, ev.as_object_mut()) {
        match obj.get_mut("user") {
            Some(Value::Object(user)) => {
                user.insert("ip_address".into(), Value::String(ip.clone()));
            }
            _ => {
                obj.insert("user".into(), serde_json::json!({"ip_address": ip}));
            }
        }
    }
    let g = rt_grouping::gt1(&ev);
    let contexts = rt_grouping::generate_contexts(&ev);
    let tags = rt_grouping::tags(&ev);

    let mut data = rt_protocol::dump::event_data(&ev);
    if !g.metadata.is_null() {
        data.insert("metadata".into(), g.metadata.clone());
    }
    let message = ev.get("message").filter(|m| rt_protocol::py::truthy(m));
    if let Some(l) = ev.get("logentry").filter(|l| rt_protocol::py::truthy(l)) {
        data.insert("logentry".into(), strip_nulls(l));
    } else if let Some(m) = message {
        let l = match m {
            Value::String(s) => serde_json::json!({"formatted": s}),
            other => strip_nulls(other),
        };
        data.insert("logentry".into(), l);
    }
    match message {
        Some(Value::String(s)) => {
            data.insert("message".into(), Value::String(s.clone()));
        }
        Some(m) => {
            data.insert("message".into(), m.get("formatted").cloned().unwrap_or(Value::Null));
        }
        None if g.title != g.full_title => {
            data.insert("message".into(), Value::String(g.full_title.clone()));
        }
        None => {}
    }
    if !contexts.is_empty() {
        data.insert("contexts".into(), Value::Object(contexts));
    }

    let tag_index = tags
        .iter()
        .filter_map(|(k, v)| Some((rt_grouping::tag_index_text(k), rt_grouping::tag_index_text(v.as_str()?))))
        .collect();
    let search_text = rt_grouping::search_text(&ev, &g.title, &g.culprit);
    Ok(NewEvent {
        project_id: i.project_id,
        organization_id: i.organization_id,
        event_id: i.event_id,
        received: i.received,
        timestamp: timestamp_of(&ev, i.received),
        event_type: g.event_type as i16,
        level: i16::from(g.level),
        title: g.title,
        culprit: Some(g.culprit),
        metadata: g.metadata,
        hash: Uuid::parse_str(&g.hash).map_err(|_| Rejected("hash"))?,
        data: rt_grouping::clean_value(&Value::Object(data)),
        tags: Value::Object(tags),
        tag_index,
        release: non_empty_str(ev.get("release")).map(|r| r.replace('\0', "")),
        environment: non_empty_str(ev.get("environment")).map(|e| e.replace('\0', "")),
        search_text,
    })
}

/// Campos del informe CSP en el orden de `CSPReportSchema`, con su nombre en el JSON del navegador.
pub const CSP_FIELDS: [(&str, &str); 9] = [
    ("blocked_uri", "blocked-uri"),
    ("disposition", "disposition"),
    ("document_uri", "document-uri"),
    ("effective_directive", "effective-directive"),
    ("original_policy", "original-policy"),
    ("script_sample", "script-sample"),
    ("status_code", "status-code"),
    ("line_number", "line_number"),
    ("column_number", "column_number"),
];

fn prepare_csp(i: &Incoming) -> Result<NewEvent, Rejected> {
    let report: Value = serde_json::from_slice(&i.payload).map_err(|_| Rejected("json"))?;
    let mut csp = Map::new();
    for (name, alias) in CSP_FIELDS {
        csp.insert(name.into(), report.get(alias).cloned().unwrap_or(Value::Null));
    }
    let text = |k: &str| csp.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
    let (title, culprit) = rt_grouping::csp_title(&text("effective_directive"), &text("blocked_uri"));
    let hash = rt_grouping::hash(&title, &culprit, rt_grouping::EventType::Csp, None);
    let mut data = Map::new();
    if let Some(ip) = &i.client_ip {
        data.insert("user".into(), serde_json::json!({"ip_address": ip}));
    }
    data.insert("csp".into(), Value::Object(csp));
    let search_text = rt_grouping::search_text(&Value::Null, &title, &culprit);
    Ok(NewEvent {
        project_id: i.project_id,
        organization_id: i.organization_id,
        event_id: i.event_id,
        received: i.received,
        timestamp: i.received,
        event_type: rt_grouping::EventType::Csp as i16,
        level: 4,
        title: title.replace('\0', ""),
        culprit: Some(culprit.replace('\0', "")),
        metadata: Value::Null,
        hash: Uuid::parse_str(&hash).map_err(|_| Rejected("hash"))?,
        data: rt_grouping::clean_value(&Value::Object(data)),
        tags: Value::Object(Map::new()),
        tag_index: Vec::new(),
        release: None,
        environment: None,
        search_text,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn incoming(kind: Kind, payload: Value) -> Incoming {
        Incoming {
            kind,
            project_id: 1,
            organization_id: 1,
            received: DateTime::from_timestamp(1_796_605_323, 0).unwrap(),
            payload: serde_json::to_vec(&payload).unwrap(),
            event_id: Uuid::from_u128(5),
            client_ip: None,
        }
    }

    #[test]
    fn error_event_becomes_a_row() {
        let mut i = incoming(
            Kind::Event,
            json!({
                "timestamp": "2026-12-07T01:00:00Z",
                "level": "warning",
                "release": "app@1.0",
                "environment": "production",
                "platform": "node",
                "user": {"id": "7"},
                "exception": {"values": [{"type": "TypeError", "value": "x is undefined",
                    "stacktrace": {"frames": [{"filename": "/app/src/pagos.js", "function": "cobrar", "in_app": true}]}}]},
                "extra": {"a": null, "b": 1}
            }),
        );
        i.client_ip = Some("203.0.113.0".into());
        let e = prepare(&i).unwrap();
        assert_eq!(e.event_type, 1);
        assert_eq!(e.level, 3);
        assert_eq!(e.title, "TypeError: x is undefined");
        assert_eq!(e.timestamp, DateTime::from_timestamp(1_796_605_200, 0).unwrap());
        assert_eq!(e.release.as_deref(), Some("app@1.0"));
        assert_eq!(e.environment.as_deref(), Some("production"));
        assert_eq!(e.data["user"], json!({"id": "7", "ip_address": "203.0.113.0"}));
        // GlitchTip conserva los nulos dentro de los dict libres (comprobado con su pydantic, 7-dic-2026).
        assert_eq!(e.data["extra"], json!({"a": null, "b": 1}));
        assert_eq!(e.data["metadata"]["type"], "TypeError");
        assert_eq!(e.tags["user.id"], "7");
        assert_eq!(e.tags["release"], "app@1.0");
        assert!(e.search_text.contains("pagos.js"));
        assert!(e.tag_index.contains(&("environment".into(), "production".into())));
    }

    #[test]
    fn long_message_keeps_full_title_and_bad_timestamp_uses_received() {
        let long = "y".repeat(120);
        let e = prepare(&incoming(
            Kind::Event,
            json!({"message": {"formatted": long}, "timestamp": "ayer"}),
        ))
        .unwrap();
        assert_eq!(e.event_type, 0);
        assert_eq!(e.data["message"], json!(long));
        assert_eq!(e.data["logentry"], json!({"formatted": long}));
        assert_eq!(e.timestamp, DateTime::from_timestamp(1_796_605_323, 0).unwrap());

        let short = prepare(&incoming(Kind::Event, json!({"message": "hola"}))).unwrap();
        assert_eq!(short.data["message"], "hola");
        assert_eq!(short.data["logentry"], json!({"formatted": "hola"}));

        let truncated = prepare(&incoming(Kind::Event, json!({}))).unwrap();
        assert_eq!(truncated.title, "<untitled>");
        assert!(truncated.data.get("message").is_none());
    }

    #[test]
    fn invalid_event_is_rejected() {
        assert!(prepare(&incoming(Kind::Event, json!({"tags": [{"a": 1}]}))).is_err());
        assert!(prepare(&incoming(Kind::Event, json!([1, 2]))).is_err());
    }

    #[test]
    fn user_reports_and_feedback() {
        let r = user_report_data(
            "user_report",
            br#"{"event_id":"0123456789abcdef0123456789abcdef","name":"P","comments":"x"}"#,
        );
        assert_eq!(
            r,
            Some(json!({"event_id": "0123456789abcdef0123456789abcdef", "name": "P", "email": "", "comments": "x"}))
        );
        let fb = br#"{"event_id":"0123456789abcdef0123456789abcdef","contexts":{"feedback":{"message":"m","contact_email":"a@b.c","associated_event_id":"12345"}}}"#;
        let r = user_report_data("feedback", fb).unwrap();
        assert_eq!(
            r,
            json!({"event_id": "12345", "name": "", "email": "a@b.c", "comments": "m"})
        );
        let mut i = incoming(Kind::UserReport, r);
        assert!(
            prepare_user_report(&i).is_none(),
            "event_id que no es UUID: se descarta"
        );
        i.payload =
            serde_json::to_vec(&json!({"event_id": null, "name": "n".repeat(10), "email": "", "comments": "c"}))
                .unwrap();
        let rep = prepare_user_report(&i).unwrap();
        assert_eq!((rep.event_id, rep.name.len()), (None, 10));
        assert!(user_report_data("feedback", br#"{"event_id":"x"}"#).is_none());
        assert!(user_report_data("user_report", br#"{"name":[1]}"#).is_none());
        let long = format!(r#"{{"name":"{}"}}"#, "a".repeat(300));
        assert_eq!(
            user_report_data("user_report", long.as_bytes()).unwrap()["name"]
                .as_str()
                .unwrap()
                .len(),
            128
        );
    }

    #[test]
    fn csp_report_becomes_a_security_issue() {
        let e = prepare(&incoming(
            Kind::Csp,
            json!({"blocked-uri": "http://malo.localhost/x.js", "disposition": "enforce",
                   "document-uri": "http://ejemplo.localhost/", "effective-directive": "script-src",
                   "original-policy": "script-src 'self'", "status-code": 200}),
        ))
        .unwrap();
        assert_eq!(e.event_type, 2);
        assert_eq!(e.title, "Blocked 'script' from 'malo.localhost'");
        assert_eq!(e.culprit.as_deref(), Some("script-src"));
        assert_eq!(e.data["csp"]["document_uri"], "http://ejemplo.localhost/");
        assert_eq!(e.data["csp"]["script_sample"], Value::Null);
        assert_eq!(
            e.hash,
            Uuid::parse_str(&rt_grouping::hash(
                &e.title,
                "script-src",
                rt_grouping::EventType::Csp,
                None
            ))
            .unwrap()
        );
    }
}
