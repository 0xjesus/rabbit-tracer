//! Datos de las pantallas ya preparados para las plantillas: texto plano (Askama lo escapa), sin HTML armado aquí.

use chrono::{DateTime, TimeZone, Utc};
use rt_store::{IssueRow, Store};
use serde_json::Value;

use crate::api::serialize::{base32, key_json};

const LEVELS: [&str; 6] = ["sample", "debug", "info", "warning", "error", "fatal"];
const STATUSES: [&str; 3] = ["unresolved", "resolved", "ignored"];
const MAX_EVENTS: i64 = 20;
const MAX_TAG_VALUES: usize = 5;

fn label(list: &[&'static str], v: i16) -> &'static str {
    usize::try_from(v).ok().and_then(|i| list.get(i)).copied().unwrap_or("")
}

fn when(t: DateTime<Utc>) -> String {
    t.format("%Y-%m-%d %H:%M UTC").to_string()
}

fn text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

pub struct IssueItem {
    pub id: i64,
    pub short_id: String,
    pub title: String,
    pub culprit: String,
    pub level: &'static str,
    pub status: &'static str,
    pub count: i64,
    pub last_seen: String,
    pub project: String,
}

impl From<&IssueRow> for IssueItem {
    fn from(i: &IssueRow) -> Self {
        IssueItem {
            id: i.id,
            short_id: format!("{}-{}", i.project.2.to_uppercase(), base32(i.short_id)),
            title: i.title.clone(),
            culprit: i.culprit.clone().unwrap_or_default(),
            level: label(&LEVELS, i.level),
            status: label(&STATUSES, i.status),
            count: i.count,
            last_seen: when(i.last_seen),
            project: i.project.2.clone(),
        }
    }
}

pub struct Frame {
    pub file: String,
    pub function: String,
    pub line: String,
    pub in_app: bool,
    /// (número de línea, texto, es la línea del error)
    pub context: Vec<(String, String, bool)>,
}

pub struct ExceptionView {
    pub kind: String,
    pub value: String,
    pub frames: Vec<Frame>,
}

pub struct Crumb {
    pub time: String,
    pub category: String,
    pub level: String,
    pub message: String,
}

pub struct TagView {
    pub key: String,
    pub values: Vec<(String, i64)>,
}

pub struct EventItem {
    pub event_id: String,
    pub time: String,
}

pub struct IssueDetail {
    pub issue: IssueItem,
    pub first_seen: String,
    pub exceptions: Vec<ExceptionView>,
    pub message: String,
    pub crumbs: Vec<Crumb>,
    pub tags: Vec<TagView>,
    pub events: Vec<EventItem>,
    /// Motivo de agrupación: de qué salió el hash.
    pub grouping: String,
    pub hashes: Vec<String>,
}

/// `values` de una interfaz de Sentry que puede venir como `{values: [...]}` o como lista.
fn values(v: &Value) -> Vec<Value> {
    match v {
        Value::Array(a) => a.clone(),
        Value::Object(o) => o.get("values").and_then(Value::as_array).cloned().unwrap_or_default(),
        _ => vec![],
    }
}

fn frame(f: &Value) -> Frame {
    let lineno = f["lineno"].as_i64();
    let mut context = Vec::new();
    let pre = f["pre_context"].as_array().cloned().unwrap_or_default();
    let post = f["post_context"].as_array().cloned().unwrap_or_default();
    let num = |offset: i64| lineno.map(|l| (l + offset).to_string()).unwrap_or_default();
    for (i, l) in pre.iter().enumerate() {
        context.push((num(i as i64 - pre.len() as i64), text(l), false));
    }
    if !f["context_line"].is_null() {
        context.push((num(0), text(&f["context_line"]), true));
    }
    for (i, l) in post.iter().enumerate() {
        context.push((num(i as i64 + 1), text(l), false));
    }
    let file = [&f["filename"], &f["abs_path"], &f["module"]]
        .into_iter()
        .map(text)
        .find(|s| !s.is_empty())
        .unwrap_or_default();
    let line = match (lineno, f["colno"].as_i64()) {
        (Some(l), Some(c)) => format!("{l}:{c}"),
        (Some(l), None) => l.to_string(),
        _ => String::new(),
    };
    Frame {
        file,
        function: text(&f["function"]),
        line,
        in_app: f["in_app"].as_bool().unwrap_or(false),
        context,
    }
}

fn crumb_time(v: &Value) -> String {
    match v {
        Value::Number(n) => n
            .as_f64()
            .and_then(|s| Utc.timestamp_millis_opt((s * 1000.0) as i64).single())
            .map(|t| t.format("%H:%M:%S").to_string())
            .unwrap_or_default(),
        other => text(other),
    }
}

pub async fn issue_detail(store: &Store, row: IssueRow) -> Result<IssueDetail, rt_store::Error> {
    let id = row.id.to_string();
    let event = store.latest_event(row.id).await?;
    let data = event.as_ref().map(|e| e.data.clone()).unwrap_or(Value::Null);
    let exceptions = values(&data["exception"])
        .iter()
        .rev()
        .map(|e| ExceptionView {
            kind: text(&e["type"]),
            value: text(&e["value"]),
            // Lo más reciente primero, como lo muestran Sentry y GlitchTip.
            frames: values(&e["stacktrace"]["frames"]).iter().rev().map(frame).collect(),
        })
        .collect();
    let message = match &data["logentry"] {
        Value::Object(l) => text(l.get("formatted").or(l.get("message")).unwrap_or(&Value::Null)),
        _ => text(&data["message"]),
    };
    let crumbs = values(&data["breadcrumbs"])
        .iter()
        .rev()
        .map(|b| Crumb {
            time: crumb_time(&b["timestamp"]),
            category: text(&b["category"]),
            level: text(&b["level"]),
            message: text(&b["message"]),
        })
        .collect();
    let mut tags: Vec<TagView> = Vec::new();
    for t in store
        .rows_json(
            "SELECT key, value, sum(count)::bigint AS n FROM issue_tag_counts WHERE issue_id = $1::bigint
             GROUP BY key, value ORDER BY key, n DESC, value",
            std::slice::from_ref(&id),
        )
        .await?
    {
        let (key, value, n) = (text(&t["key"]), text(&t["value"]), t["n"].as_i64().unwrap_or(0));
        match tags.last_mut() {
            Some(last) if last.key == key => {
                if last.values.len() < MAX_TAG_VALUES {
                    last.values.push((value, n));
                }
            }
            _ => tags.push(TagView {
                key,
                values: vec![(value, n)],
            }),
        }
    }
    let events = store
        .rows_json(
            &format!(
                "SELECT replace(event_id::text, '-', '') AS event_id, timestamp FROM events WHERE issue_id = $1::bigint
                 ORDER BY id DESC LIMIT {MAX_EVENTS}"
            ),
            std::slice::from_ref(&id),
        )
        .await?
        .iter()
        .map(|e| EventItem {
            event_id: text(&e["event_id"]),
            time: text(&e["timestamp"]).replace('T', " "),
        })
        .collect();
    let hashes = store
        .rows_json(
            "SELECT replace(value::text, '-', '') AS h FROM issue_hashes WHERE issue_id = $1::bigint ORDER BY value",
            std::slice::from_ref(&id),
        )
        .await?
        .iter()
        .map(|h| text(&h["h"]))
        .collect();
    let fingerprint: Vec<String> = data["fingerprint"]
        .as_array()
        .map(|f| f.iter().map(text).collect())
        .unwrap_or_default();
    let grouping = if fingerprint.is_empty() || fingerprint == ["{{ default }}"] {
        "Motor gt1 (el de GlitchTip): título, culprit y tipo de evento.".to_string()
    } else {
        format!(
            "Motor gt1 (el de GlitchTip): fingerprint que mandó el SDK, {}.",
            fingerprint.join(" · ")
        )
    };
    Ok(IssueDetail {
        first_seen: when(row.first_seen),
        issue: IssueItem::from(&row),
        exceptions,
        message,
        crumbs,
        tags,
        events,
        grouping,
        hashes,
    })
}

pub struct KeyItem {
    pub name: String,
    pub dsn: String,
    pub public: String,
    pub active: bool,
}

pub async fn project_keys(store: &Store, project: i64, public_url: &str) -> Result<Vec<KeyItem>, rt_store::Error> {
    Ok(store
        .rows_json(
            "SELECT * FROM project_keys WHERE project_id = $1::bigint ORDER BY id",
            &[project.to_string()],
        )
        .await?
        .iter()
        .map(|k| {
            let j = key_json(k, public_url);
            KeyItem {
                name: text(&k["name"]),
                dsn: text(&j["dsn"]["public"]),
                public: text(&j["public"]),
                active: k["is_active"].as_bool().unwrap_or(true),
            }
        })
        .collect())
}
