//! Formas de las respuestas REST: los esquemas de GlitchTip 6.2.6 (`apps/*/schema.py`) sobre filas JSON de
//! Postgres (`to_jsonb`). Las fechas salen como `DjangoJSONEncoder`: milisegundos truncados y `Z`.

use chrono::{DateTime, Utc};
use rt_protocol::py;
use serde_json::{Map, Value, json};
use uuid::Uuid;

const LEVELS: [&str; 6] = ["sample", "debug", "info", "warning", "error", "fatal"];
const STATUSES: [&str; 3] = ["unresolved", "resolved", "ignored"];
const TYPES: [&str; 3] = ["default", "error", "csp"];

fn label(list: &[&'static str], v: &Value) -> Value {
    v.as_i64()
        .and_then(|i| list.get(i as usize))
        .map_or(Value::Null, |s| json!(s))
}

/// `DjangoJSONEncoder` para un `datetime` UTC: `isoformat()` con milisegundos (si hay fracción) y `Z`.
pub fn dj(t: DateTime<Utc>) -> String {
    let micros = t.timestamp_subsec_micros();
    let base = t.format("%Y-%m-%dT%H:%M:%S");
    if micros == 0 {
        format!("{base}Z")
    } else {
        format!("{base}.{:03}Z", micros / 1000)
    }
}

/// Fecha de una fila (`to_jsonb` de un `timestamptz`) en el formato de Django; `null` sigue siendo `null`.
pub fn dj_value(v: &Value) -> Value {
    match v.as_str().and_then(|s| DateTime::parse_from_rfc3339(s).ok()) {
        Some(t) => json!(dj(t.with_timezone(&Utc))),
        None => Value::Null,
    }
}

/// Una fecha guardada con el formato JSON de pydantic, pasada al de Django: la fracción queda en milisegundos.
fn dj_from_pydantic(s: &str) -> String {
    let Some(dot) = s.find('.').filter(|&i| s[..i].contains('T')) else {
        return s.to_string();
    };
    let digits = s[dot + 1..].chars().take_while(char::is_ascii_digit).count();
    format!("{}{}", &s[..dot + 1 + digits.min(3)], &s[dot + 1 + digits..])
}

/// `str(datetime)` de Python para un `datetime` UTC (la posición de los cursores).
pub fn py_str_datetime(t: DateTime<Utc>) -> String {
    let micros = t.timestamp_subsec_micros();
    let base = t.format("%Y-%m-%d %H:%M:%S");
    if micros == 0 {
        format!("{base}+00:00")
    } else {
        format!("{base}.{micros:06}+00:00")
    }
}

/// `uuid.hex` de un UUID de una fila (o `null`).
pub fn uuid_hex(v: &Value) -> Value {
    match v.as_str().and_then(|s| Uuid::parse_str(s).ok()) {
        Some(u) => json!(u.simple().to_string()),
        None => Value::Null,
    }
}

fn id_str(v: &Value) -> Value {
    json!(py::str_of(v))
}

// ---------- Organizaciones ----------

pub const ORG_COLUMNS: &str = "o.id, o.name, o.slug, o.created, o.is_accepting_events, o.event_throttle_rate";

/// `OrganizationSchema`.
pub fn org_json(o: &Value) -> Value {
    json!({
        "name": o["name"],
        "id": id_str(&o["id"]),
        "dateCreated": dj_value(&o["created"]),
        "status": {"id": "active", "name": "active"},
        "avatar": {"avatarType": "", "avatarUuid": null},
        "isEarlyAdopter": false,
        "require2fa": false,
        "slug": o["slug"],
        "isAcceptingEvents": o["is_accepting_events"],
        "eventThrottleRate": o["event_throttle_rate"],
    })
}

/// Scopes del rol (`ROLES` de `apps/organizations_ext/constants.py`): 0 member, 1 admin, 2 manager, 3 owner.
pub fn role_scopes(role: i64) -> Vec<&'static str> {
    let member = [
        "event:read",
        "event:write",
        "event:admin",
        "project:releases",
        "project:read",
        "org:read",
        "member:read",
        "team:read",
    ];
    let admin = [
        "project:write",
        "project:admin",
        "team:write",
        "team:admin",
        "org:integrations",
    ];
    let manager = ["member:write", "member:admin", "org:write"];
    let mut out: Vec<&str> = member.to_vec();
    if role >= 1 {
        out.extend(admin);
    }
    if role >= 2 {
        out.extend(manager);
    }
    if role >= 3 {
        out.push("org:admin");
    }
    out
}

// ---------- Proyectos ----------

/// Columnas del proyecto; `is_member` necesita al usuario en `$1`.
pub const PROJECT_COLUMNS: &str = "p.id, p.name, p.slug, p.platform, p.created, p.first_event, p.event_throttle_rate,
    p.scrub_ip_addresses,
    EXISTS (SELECT 1 FROM team_projects tp JOIN team_members tm ON tm.team_id = tp.team_id
            JOIN organization_users ou ON ou.id = tm.organization_user_id
            WHERE tp.project_id = p.id AND ou.user_id = $1::bigint) AS is_member";

pub const PROJECT_TEAMS: &str =
    "coalesce((SELECT jsonb_agg(jsonb_build_object('id', t.id::text, 'slug', t.slug) ORDER BY t.id)
    FROM team_projects tp JOIN teams t ON t.id = tp.team_id WHERE tp.project_id = p.id), '[]'::jsonb) AS teams";

pub const PROJECT_ORG: &str = "jsonb_build_object('id', o.id, 'name', o.name, 'slug', o.slug, 'created', o.created,
    'is_accepting_events', o.is_accepting_events, 'event_throttle_rate', o.event_throttle_rate) AS organization";

#[derive(Clone, Copy)]
pub enum ProjectExtra {
    Teams,
    Organization,
}

/// `ProjectSchema` más `teams` (`ProjectTeamSchema`) u `organization` (`ProjectOrganizationSchema`).
pub fn project_json(p: &Value, extra: ProjectExtra) -> Value {
    let mut v = json!({
        "name": p["name"],
        "slug": p["slug"],
        "id": id_str(&p["id"]),
        "avatar": {"avatarType": "", "avatarUuid": null},
        "color": "",
        "features": [],
        "hasAccess": true,
        "isBookmarked": false,
        "isInternal": false,
        "isMember": p["is_member"],
        "isPublic": false,
        "scrubIPAddresses": p["scrub_ip_addresses"],
        "dateCreated": dj_value(&p["created"]),
        "platform": p["platform"],
        "firstEvent": dj_value(&p["first_event"]),
        "eventThrottleRate": p["event_throttle_rate"],
    });
    let m = v.as_object_mut().expect("objeto");
    match extra {
        ProjectExtra::Teams => {
            m.insert("teams".into(), p["teams"].clone());
        }
        ProjectExtra::Organization => {
            let mut o = p["organization"].clone();
            // `to_jsonb` dentro de `jsonb_build_object` no pasa por la fila: la fecha ya viene como texto ISO.
            if let Some(c) = o.get("created").cloned() {
                o["created"] = c;
            }
            m.insert("organization".into(), org_json(&o));
        }
    }
    v
}

// ---------- Llaves ----------

/// `ProjectKeySchema`; el DSN usa la URL pública del servidor (`GLITCHTIP_URL`).
pub fn key_json(k: &Value, public_url: &str) -> Value {
    let key = Uuid::parse_str(k["public_key"].as_str().unwrap_or("")).unwrap_or_default();
    let hex = key.simple().to_string();
    let pid = py::str_of(&k["project_id"]);
    let (scheme, host) = public_url
        .trim_end_matches('/')
        .split_once("://")
        .unwrap_or(("http", public_url));
    let dsn = format!("{scheme}://{hex}@{host}/{pid}");
    let rate = match k["rate_limit_count"].as_i64().filter(|c| *c != 0) {
        Some(count) => json!({"window": k["rate_limit_window"], "count": count}),
        None => Value::Null,
    };
    json!({
        "name": k["name"],
        "rateLimit": rate,
        "dateCreated": dj_value(&k["created"]),
        "id": key.hyphenated().to_string(),
        "dsn": {
            "public": dsn,
            "secret": dsn,
            "security": format!("{scheme}://{host}/api/{pid}/security/?glitchtip_key={hex}"),
        },
        "label": k["name"],
        "public": key.hyphenated().to_string(),
        "projectID": k["project_id"],
    })
}

// ---------- Issues ----------

pub const ISSUE_COLUMNS: &str = "i.id, i.title, i.culprit, i.level, i.status, i.type, i.count, i.first_seen, i.last_seen,
    i.metadata, i.short_id, i.project_id, p.slug AS project_slug, p.name AS project_name, p.platform AS project_platform,
    (SELECT count(*) FROM comments c WHERE c.issue_id = i.id) AS num_comments, rr.version AS resolved_version,
    CASE WHEN fr.id IS NULL THEN NULL ELSE jsonb_build_object('version', fr.version, 'created', fr.created) END AS first_release,
    CASE WHEN lr.id IS NULL THEN NULL ELSE jsonb_build_object('version', lr.version, 'created', lr.created) END AS last_release";

pub const ISSUE_FROM: &str = "FROM issues i JOIN projects p ON p.id = i.project_id
    LEFT JOIN releases rr ON rr.id = i.resolved_in_release_id
    LEFT JOIN releases fr ON fr.id = i.first_release_id
    LEFT JOIN releases lr ON lr.id = i.last_release_id";

fn release_json(r: &Value) -> Value {
    if r.is_null() {
        return Value::Null;
    }
    json!({
        "shortVersion": r["version"],
        "dateCreated": dj_value(&r["created"]),
        "dateReleased": null,
        "version": r["version"],
    })
}

/// `base32_encode` de GlitchTip (`int2base(x, 32)`: dígitos y luego A a V).
pub(crate) fn base32(mut x: i64) -> String {
    const ALPHABET: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUV";
    if x == 0 {
        return "0".into();
    }
    let neg = x < 0;
    x = x.abs();
    let mut out = Vec::new();
    while x > 0 {
        out.push(ALPHABET[(x % 32) as usize]);
        x /= 32;
    }
    if neg {
        out.push(b'-');
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

/// `IssueSchema` (y `IssueDetailSchema` con `detail`).
pub fn issue_json(i: &Value, public_url: &str, matching: Option<Uuid>, detail: bool) -> Value {
    let id = py::str_of(&i["id"]);
    let slug = i["project_slug"].as_str().unwrap_or("");
    let status_details = match (i["status"].as_i64(), i["resolved_version"].as_str()) {
        (Some(1), Some(v)) => json!({"inRelease": v}),
        _ => json!({}),
    };
    let mut v = json!({
        "id": id,
        "count": py::str_of(&i["count"]),
        "type": label(&TYPES, &i["type"]),
        "level": label(&LEVELS, &i["level"]),
        "status": label(&STATUSES, &i["status"]),
        "metadata": i["metadata"],
        "project": {
            "id": py::str_of(&i["project_id"]),
            "platform": i["project_platform"],
            "slug": slug,
            "name": i["project_name"],
        },
        "shortId": format!("{}-{}", slug.to_uppercase(), base32(i["short_id"].as_i64().unwrap_or(0))),
        "numComments": i["num_comments"],
        "stats": {"24h": []},
        "shareId": null,
        "logger": null,
        "permalink": format!("{}/{slug}/issues/{id}", public_url.trim_end_matches('/')),
        "statusDetails": status_details,
        "subscriptionDetails": null,
        "userCount": 0,
        "matchingEventId": matching.map(|u| u.simple().to_string()),
        "firstRelease": release_json(&i["first_release"]),
        "lastRelease": release_json(&i["last_release"]),
        "firstSeen": dj_value(&i["first_seen"]),
        "lastSeen": dj_value(&i["last_seen"]),
        "assignedTo": null,
        "title": i["title"],
        "culprit": i["culprit"].as_str().unwrap_or(""),
    });
    if detail {
        v["userReportCount"] = i["user_report_count"].clone();
    }
    v
}

// ---------- Eventos ----------

pub const EVENT_COLUMNS: &str =
    "e.id, e.event_id, e.project_id, e.issue_id, e.title, e.type, e.timestamp, e.transaction, e.tags, e.data";

pub const EVENT_FROM: &str =
    "FROM events e JOIN projects p ON p.id = e.project_id JOIN organizations o ON o.id = p.organization_id";

/// `received` de GlitchTip: la marca de tiempo en milisegundos del UUIDv7.
fn received(id: &Value) -> Value {
    let Some(u) = id.as_str().and_then(|s| Uuid::parse_str(s).ok()) else {
        return Value::Null;
    };
    let Some(ts) = u.get_timestamp() else {
        return Value::Null;
    };
    let (secs, nanos) = ts.to_unix();
    match DateTime::from_timestamp(secs as i64, nanos / 1_000_000 * 1_000_000) {
        Some(t) => json!(dj(t)),
        None => Value::Null,
    }
}

fn data_field(data: &Value, key: &str) -> Value {
    data.get(key).cloned().unwrap_or(Value::Null)
}

/// `get_entries` con la validación de los esquemas REST: migas con todos sus campos (`APIEventBreadcrumb`) y la
/// petición como `Request` (`snake_case` en las listas, `camelCase` con `by_alias`).
fn entries(data: &Value, camel: bool) -> Vec<Value> {
    crate::mcp::get_entries(data)
        .into_iter()
        .map(|mut e| {
            match e["type"].as_str() {
                Some("breadcrumbs") => {
                    if let Some(values) = e["data"].get_mut("values").and_then(Value::as_array_mut) {
                        for b in values.iter_mut() {
                            *b = breadcrumb(b);
                        }
                    }
                }
                Some("request") => e["data"] = request(&e["data"], camel),
                _ => {}
            }
            e
        })
        .collect()
}

fn breadcrumb(b: &Value) -> Value {
    let get = |k: &str, default: Value| b.get(k).cloned().unwrap_or(default);
    let level = match b.get("level") {
        None => json!("info"),
        Some(Value::String(s)) if LEVELS.contains(&s.as_str()) || s == "critical" || s == "log" => json!(s),
        Some(_) => Value::Null,
    };
    let timestamp = match b.get("timestamp") {
        Some(Value::String(s)) => json!(dj_from_pydantic(s)),
        _ => Value::Null,
    };
    json!({
        "type": get("type", json!("default")),
        "category": get("category", Value::Null),
        "message": get("message", Value::Null),
        "data": get("data", Value::Null),
        "level": level,
        "timestamp": timestamp,
        "event_id": get("event_id", Value::Null),
    })
}

fn request(r: &Value, camel: bool) -> Value {
    let get = |k: &str| r.get(k).cloned().unwrap_or(Value::Null);
    let headers = get("headers");
    let inferred = headers
        .as_array()
        .and_then(|hs| {
            hs.iter().find_map(|h| {
                let pair = h.as_array()?;
                (pair.first()?.as_str()? == "Content-Type").then(|| pair.get(1).cloned().unwrap_or(Value::Null))
            })
        })
        .unwrap_or(Value::Null);
    let mut m = Map::new();
    let names: [(&str, &str); 12] = [
        ("api_target", "apiTarget"),
        ("body_size", "bodySize"),
        ("cookies", "cookies"),
        ("data", "data"),
        ("env", "env"),
        ("fragment", "fragment"),
        ("method", "method"),
        ("protocol", "protocol"),
        ("url", "url"),
        ("headers", "headers"),
        ("query_string", "query"),
        ("inferred_content_type", "inferredContentType"),
    ];
    for (snake, alias) in names {
        let v = if snake == "inferred_content_type" {
            inferred.clone()
        } else {
            get(snake)
        };
        m.insert(if camel { alias } else { snake }.into(), v);
    }
    Value::Object(m)
}

/// `IssueEventSchema`: `snake_case` en las listas por issue y `camelCase` (`by_alias`) en el resto.
pub fn event_json(e: &Value, camel: bool) -> Value {
    let data = &e["data"];
    let k = |snake: &'static str, alias: &'static str| if camel { alias } else { snake };
    let event_id = uuid_hex(if e["event_id"].is_null() {
        &e["id"]
    } else {
        &e["event_id"]
    });
    let tags: Vec<Value> = e["tags"]
        .as_object()
        .map(|t| t.iter().map(|(k, v)| json!({"key": k, "value": v})).collect())
        .unwrap_or_default();
    let mut m = Map::new();
    m.insert("platform".into(), data_field(data, "platform"));
    m.insert("errors".into(), Value::Null);
    m.insert("id".into(), uuid_hex(&e["id"]));
    m.insert(k("event_id", "eventID").into(), event_id);
    m.insert(k("project_id", "projectID").into(), e["project_id"].clone());
    m.insert(k("group_id", "groupID").into(), id_str(&e["issue_id"]));
    m.insert(k("date_created", "dateCreated").into(), dj_value(&e["timestamp"]));
    m.insert(k("date_received", "dateReceived").into(), received(&e["id"]));
    m.insert("dist".into(), Value::Null);
    m.insert("culprit".into(), e["transaction"].clone());
    m.insert("packages".into(), data_field(data, "modules"));
    m.insert("type".into(), label(&TYPES, &e["type"]));
    m.insert(
        "message".into(),
        data.get("message").cloned().unwrap_or_else(|| e["title"].clone()),
    );
    m.insert(
        "metadata".into(),
        data.get("metadata")
            .cloned()
            .unwrap_or_else(|| json!({"title": e["title"]})),
    );
    m.insert("tags".into(), Value::Array(tags));
    m.insert("entries".into(), Value::Array(entries(data, camel)));
    m.insert("contexts".into(), data_field(data, "contexts"));
    m.insert("context".into(), data_field(data, "extra"));
    m.insert("user".into(), data_field(data, "user"));
    m.insert("sdk".into(), data_field(data, "sdk"));
    m.insert("title".into(), e["title"].clone());
    Value::Object(m)
}

/// `IssueEventJsonSchema` con `exclude_none`: los datos crudos del SDK, como el `event.json` de Sentry.
pub fn event_json_raw(e: &Value) -> Value {
    let data = &e["data"];
    let ts = e["timestamp"]
        .as_str()
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|t| t.with_timezone(&Utc));
    let event_id = uuid_hex(if e["event_id"].is_null() {
        &e["id"]
    } else {
        &e["event_id"]
    });
    let user = match data.get("user") {
        Some(Value::Object(u)) => Value::Object(
            u.iter()
                .filter(|(_, v)| !v.is_null())
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        ),
        _ => Value::Null,
    };
    let fields: Vec<(&str, Value)> = vec![
        ("platform", data_field(data, "platform")),
        ("errors", Value::Null),
        ("event_id", event_id),
        (
            "timestamp",
            ts.map_or(Value::Null, |t| json!(t.timestamp_micros() as f64 / 1e6)),
        ),
        ("datetime", ts.map_or(Value::Null, |t| json!(dj(t)))),
        ("breadcrumbs", data_field(data, "breadcrumbs")),
        ("project", e["project_id"].clone()),
        ("level", label(&LEVELS, &e["level"])),
        ("exception", data_field(data, "exception")),
        (
            "modules",
            data.get("modules")
                .filter(|v| !v.is_null())
                .cloned()
                .unwrap_or_else(|| json!({})),
        ),
        ("contexts", data_field(data, "contexts")),
        (
            "sdk",
            data.get("sdk")
                .filter(|v| !v.is_null())
                .cloned()
                .unwrap_or_else(|| json!({})),
        ),
        ("type", label(&TYPES, &e["type"])),
        ("request", data_field(data, "request")),
        ("environment", data_field(data, "environment")),
        ("extra", data_field(data, "extra")),
        ("user", user),
        ("hashes", e.get("hashes").cloned().unwrap_or_else(|| json!([]))),
        ("title", e["title"].clone()),
        ("transaction", e["transaction"].clone()),
        ("tags", e["tags"].clone()),
    ];
    Value::Object(
        fields
            .into_iter()
            .filter(|(_, v)| !v.is_null())
            .map(|(k, v)| (k.into(), v))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_like_django() {
        let t = DateTime::parse_from_rfc3339("2026-12-07T08:01:51.715123+00:00")
            .unwrap()
            .with_timezone(&Utc);
        assert_eq!(dj(t), "2026-12-07T08:01:51.715Z");
        assert_eq!(py_str_datetime(t), "2026-12-07 08:01:51.715123+00:00");
        let t = DateTime::parse_from_rfc3339("2026-12-03T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        assert_eq!(dj(t), "2026-12-03T12:00:00Z");
        assert_eq!(py_str_datetime(t), "2026-12-03 12:00:00+00:00");
        assert_eq!(
            dj_from_pydantic("2026-12-02T11:30:00.250000Z"),
            "2026-12-02T11:30:00.250Z"
        );
        assert_eq!(
            dj_from_pydantic("2026-12-02T11:30:00+02:00"),
            "2026-12-02T11:30:00+02:00"
        );
    }

    #[test]
    fn short_id_base32() {
        // `int2base(x, 32)` de GlitchTip: dígitos y luego A a V (incluye I, L, O y U).
        assert_eq!(base32(0), "0");
        assert_eq!(base32(1), "1");
        assert_eq!(base32(10), "A");
        assert_eq!(base32(31), "V");
        assert_eq!(base32(32), "10");
        assert_eq!(base32(18), "I");
        assert_eq!(base32(21), "L");
        assert_eq!(base32(24), "O");
        assert_eq!(base32(30), "U");
        assert_eq!(base32(32 * 25 + 25), "PP");
    }
}
