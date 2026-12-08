//! Las 17 herramientas (GlitchTip 6.2.6, `apps/mcp/server.py`, `data.py` y `serializers.py`).

use chrono::{DateTime, NaiveDate, NaiveDateTime, TimeZone, Utc};
use rt_protocol::py::json_dumps;
use rt_store::{EventRow, IssueQuery, IssueRow, TokenAuth};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::App;
use crate::api::serialize::base32;

const O: &[&str] = &["org:read", "org:write", "org:admin"];
const P: &[&str] = &["project:read", "project:write", "project:admin"];
const E: &[&str] = &["event:read", "event:write", "event:admin"];
const W: &[&str] = &["event:write", "event:admin"];
const MAX_LIMIT: i64 = 100;

pub(crate) enum CallError {
    /// Resultado con `isError`: herramienta desconocida o argumentos que no validan.
    Tool(String),
    Internal(rt_store::Error),
}

impl From<rt_store::Error> for CallError {
    fn from(e: rt_store::Error) -> Self {
        CallError::Internal(e)
    }
}

/// `json.dumps(...)` de Python con `ensure_ascii`.
fn dumps(v: &Value) -> String {
    json_dumps(v, true)
}

fn error(message: &str) -> String {
    dumps(&json!({"error": message}))
}

/// `datetime.isoformat()` en UTC: microsegundos solo si no son cero, y `+00:00`.
pub(crate) fn isoformat(t: DateTime<Utc>) -> String {
    let micros = t.timestamp_subsec_micros();
    if micros == 0 {
        t.format("%Y-%m-%dT%H:%M:%S+00:00").to_string()
    } else {
        format!("{}.{micros:06}+00:00", t.format("%Y-%m-%dT%H:%M:%S"))
    }
}

// ---------- Argumentos (validación laxa como pydantic) ----------

struct Args<'a> {
    tool: &'a str,
    map: Map<String, Value>,
}

/// `type(v).__name__` de Python para un valor JSON.
fn py_type(v: &Value) -> &'static str {
    match v {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(n) if n.is_f64() => "float",
        Value::Number(_) => "int",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

/// `input_value` de pydantic-core: el `repr` recortado a 25 + `...` + 24 caracteres si pasa de 50.
fn input_repr(v: &Value) -> String {
    let r = rt_protocol::py::repr(v);
    let chars: Vec<char> = r.chars().collect();
    if chars.len() > 50 {
        let head: String = chars[..25].iter().collect();
        let tail: String = chars[chars.len() - 24..].iter().collect();
        format!("{head}...{tail}")
    } else {
        r
    }
}

impl<'a> Args<'a> {
    /// Error de validación de argumentos como lo escribe FastMCP con pydantic 2.13. `input` es el valor que no
    /// validó; `None` = el campo falta (pydantic muestra entonces todos los argumentos).
    fn invalid(&self, field: &str, msg: &str, ty: &str, input: Option<&Value>) -> CallError {
        let whole = Value::Object(self.map.clone());
        let input = input.unwrap_or(&whole);
        CallError::Tool(format!(
            "Error executing tool {tool}: 1 validation error for {tool}Arguments\n{field}\n  {msg} [type={ty}, \
             input_value={}, input_type={}]\n    For further information visit https://errors.pydantic.dev/2.13/v/{ty}",
            input_repr(input),
            py_type(input),
            tool = self.tool,
        ))
    }

    fn missing(&self, field: &str) -> CallError {
        self.invalid(field, "Field required", "missing", None)
    }

    fn raw(&self, field: &str) -> Option<&Value> {
        self.map.get(field).filter(|v| !v.is_null())
    }

    fn not_str(&self, field: &str, v: &Value) -> CallError {
        self.invalid(field, "Input should be a valid string", "string_type", Some(v))
    }

    fn str_req(&self, field: &str) -> Result<String, CallError> {
        match self.map.get(field) {
            None => Err(self.missing(field)),
            Some(Value::String(s)) => Ok(s.clone()),
            Some(v) => Err(self.not_str(field, v)),
        }
    }

    fn str_opt(&self, field: &str) -> Result<Option<String>, CallError> {
        match self.raw(field) {
            None => Ok(None),
            Some(Value::String(s)) => Ok(Some(s.clone())),
            Some(v) => Err(self.not_str(field, v)),
        }
    }

    fn int_value(&self, field: &str, v: &Value) -> Result<i64, CallError> {
        let err = |msg, ty| self.invalid(field, msg, ty, Some(v));
        match v {
            Value::Number(n) => n
                .as_i64()
                .or_else(|| n.as_f64().filter(|f| f.fract() == 0.0).map(|f| f as i64))
                .ok_or_else(|| {
                    err(
                        "Input should be a valid integer, got a number with a fractional part",
                        "int_from_float",
                    )
                }),
            Value::String(s) => s.trim().parse::<i64>().map_err(|_| {
                err(
                    "Input should be a valid integer, unable to parse string as an integer",
                    "int_parsing",
                )
            }),
            Value::Bool(b) => Ok(*b as i64),
            _ => Err(err("Input should be a valid integer", "int_type")),
        }
    }

    fn int_req(&self, field: &str) -> Result<i64, CallError> {
        match self.map.get(field) {
            None => Err(self.missing(field)),
            Some(v) => self.int_value(field, v),
        }
    }

    fn int_opt(&self, field: &str) -> Result<Option<i64>, CallError> {
        self.raw(field).map(|v| self.int_value(field, v)).transpose()
    }

    fn int_or(&self, field: &str, default: i64) -> Result<i64, CallError> {
        Ok(self.int_opt(field)?.unwrap_or(default))
    }

    fn float_or(&self, field: &str, default: f64) -> Result<f64, CallError> {
        match self.raw(field) {
            None => Ok(default),
            Some(Value::Number(n)) => Ok(n.as_f64().unwrap_or(default)),
            Some(v @ Value::String(s)) => s.trim().parse().map_err(|_| {
                self.invalid(
                    field,
                    "Input should be a valid number, unable to parse string as a number",
                    "float_parsing",
                    Some(v),
                )
            }),
            Some(v) => Err(self.invalid(field, "Input should be a valid number", "float_type", Some(v))),
        }
    }

    fn bool_or(&self, field: &str, default: bool) -> Result<bool, CallError> {
        let Some(v) = self.raw(field) else {
            return Ok(default);
        };
        let parsing = || {
            self.invalid(
                field,
                "Input should be a valid boolean, unable to interpret input",
                "bool_parsing",
                Some(v),
            )
        };
        match v {
            Value::Bool(b) => Ok(*b),
            Value::Number(n) => match n.as_f64() {
                Some(0.0) => Ok(false),
                Some(1.0) => Ok(true),
                _ => Err(parsing()),
            },
            Value::String(s) => match s.to_ascii_lowercase().as_str() {
                "1" | "on" | "t" | "true" | "y" | "yes" => Ok(true),
                "0" | "off" | "f" | "false" | "n" | "no" => Ok(false),
                _ => Err(parsing()),
            },
            _ => Err(self.invalid(field, "Input should be a valid boolean", "bool_type", Some(v))),
        }
    }
}

/// `_parse_datetime`: `now` o `now-<N>(m|h|d)`, luego `datetime.fromisoformat`; sin zona, UTC.
fn parse_datetime(value: Option<&str>) -> Result<Option<DateTime<Utc>>, String> {
    let Some(v) = value.filter(|v| !v.is_empty()) else {
        return Ok(None);
    };
    let invalid = || {
        format!(
            "Invalid datetime format: {}. Use ISO 8601 or relative syntax (now, now-10m, now-1h, now-7d).",
            rt_protocol::py::repr_str(v)
        )
    };
    if v == "now" {
        return Ok(Some(Utc::now()));
    }
    if let Some(rest) = v.strip_prefix("now") {
        let compact: String = rest.chars().filter(|c| !c.is_whitespace()).collect();
        if let Some(body) = compact.strip_prefix('-') {
            let unit = body.chars().last();
            let num = &body[..body.len().saturating_sub(1)];
            if let (Some(u @ ('m' | 'h' | 'd')), Ok(n)) = (unit, num.parse::<i64>())
                && !num.is_empty()
                && num.chars().all(|c| c.is_ascii_digit())
            {
                let d = match u {
                    'm' => chrono::Duration::minutes(n),
                    'h' => chrono::Duration::hours(n),
                    _ => chrono::Duration::days(n),
                };
                return Ok(Some(Utc::now() - d));
            }
        }
    }
    if let Ok(t) = DateTime::parse_from_rfc3339(&v.replace(' ', "T")) {
        return Ok(Some(t.with_timezone(&Utc)));
    }
    for fmt in ["%Y-%m-%dT%H:%M:%S%.f%:z", "%Y-%m-%dT%H:%M%:z", "%Y-%m-%dT%H%:z"] {
        if let Ok(t) = DateTime::parse_from_str(&v.replace(' ', "T").replace('Z', "+00:00"), fmt) {
            return Ok(Some(t.with_timezone(&Utc)));
        }
    }
    for fmt in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%dT%H:%M", "%Y-%m-%dT%H"] {
        if let Ok(t) = NaiveDateTime::parse_from_str(&v.replace(' ', "T"), fmt) {
            return Ok(Some(Utc.from_utc_datetime(&t)));
        }
    }
    if let Ok(d) = NaiveDate::parse_from_str(v, "%Y-%m-%d") {
        return Ok(Some(
            Utc.from_utc_datetime(&d.and_hms_opt(0, 0, 0).expect("medianoche")),
        ));
    }
    Err(invalid())
}

// ---------- Serializadores (`apps/mcp/serializers.py`) ----------

const LEVELS: [&str; 6] = ["sample", "debug", "info", "warning", "error", "fatal"];
const STATUSES: [&str; 3] = ["unresolved", "resolved", "ignored"];
const TYPES: [&str; 3] = ["default", "error", "csp"];

fn label(list: &[&'static str], i: i16) -> Value {
    list.get(i as usize).map(|s| json!(s)).unwrap_or(Value::Null)
}

fn serialize_issue(i: &IssueRow, with_comments: bool) -> Value {
    let mut m = Map::new();
    m.insert("id".into(), json!(i.id.to_string()));
    m.insert("title".into(), json!(i.title));
    m.insert("culprit".into(), json!(i.culprit.clone().unwrap_or_default()));
    m.insert("level".into(), label(&LEVELS, i.level));
    m.insert("status".into(), label(&STATUSES, i.status));
    m.insert("type".into(), label(&TYPES, i.kind));
    m.insert("count".into(), json!(i.count));
    m.insert("firstSeen".into(), json!(isoformat(i.first_seen)));
    m.insert("lastSeen".into(), json!(isoformat(i.last_seen)));
    m.insert("metadata".into(), i.metadata.clone());
    m.insert(
        "shortId".into(),
        json!(format!("{}-{}", i.project.2.to_uppercase(), base32(i.short_id))),
    );
    m.insert(
        "project".into(),
        json!({"id": i.project.0.to_string(), "name": i.project.1, "slug": i.project.2}),
    );
    if with_comments {
        m.insert("numComments".into(), json!(i.num_comments));
    }
    let details = match (&i.resolved_in_release, i.status) {
        (Some(v), 1) => json!({"inRelease": v}),
        _ => json!({}),
    };
    m.insert("statusDetails".into(), details);
    Value::Object(m)
}

/// `get_context` de Sentry (`sentry/interfaces/stacktrace.py`).
fn get_context(lineno: &Value, context_line: Option<&Value>, pre: Option<Value>, post: Option<Value>) -> Value {
    let Some(lineno) = lineno.as_i64().or_else(|| lineno.as_f64().map(|f| f as i64)) else {
        return json!([]);
    };
    let pre = pre.and_then(|v| v.as_array().cloned()).filter(|a| !a.is_empty());
    let post = post.and_then(|v| v.as_array().cloned()).filter(|a| !a.is_empty());
    let context_line = context_line.filter(|v| !v.is_null());
    if context_line.is_none() && pre.is_none() && post.is_none() {
        return json!([]);
    }
    let mut out = Vec::new();
    let mut at = lineno;
    if let Some(pre) = &pre {
        at = lineno - pre.len() as i64;
        for line in pre {
            out.push(json!([at, line]));
            at += 1;
        }
    }
    out.push(json!([at, context_line.cloned().unwrap_or(Value::Null)]));
    at += 1;
    if let Some(post) = &post {
        for line in post {
            out.push(json!([at, line]));
            at += 1;
        }
    }
    Value::Array(out)
}

/// `get_entries` de `apps/issue_events/utils.py`.
pub(crate) fn get_entries(data: &Value) -> Vec<Value> {
    let mut entries = Vec::new();
    if let Some(exc) = data.get("exception").filter(|v| truthy(v)) {
        let mut exception = match exc {
            Value::Array(values) => json!({"values": values, "hasSystemFrames": false}),
            other => other.clone(),
        };
        if let Value::Object(m) = &mut exception {
            m.insert("hasSystemFrames".into(), json!(false));
        }
        let mut has_system = false;
        if let Some(values) = exception.get_mut("values").and_then(Value::as_array_mut) {
            for value in values {
                let Some(frames) = value
                    .get_mut("stacktrace")
                    .filter(|s| !s.is_null())
                    .and_then(|s| s.get_mut("frames"))
                    .and_then(Value::as_array_mut)
                else {
                    continue;
                };
                for frame in frames {
                    let Some(f) = frame.as_object_mut() else { continue };
                    if f.get("in_app") == Some(&Value::Bool(true)) {
                        has_system = true;
                    }
                    for (from, to) in [("in_app", "inApp"), ("abs_path", "absPath"), ("colno", "colNo")] {
                        if let Some(v) = f.shift_remove(from) {
                            f.insert(to.into(), v);
                        }
                    }
                    if let Some(lineno) = f.shift_remove("lineno") {
                        f.insert("lineNo".into(), lineno.clone());
                        let pre = f.shift_remove("pre_context");
                        let post = f.shift_remove("post_context");
                        if !f.contains_key("context") {
                            let ctx = get_context(&lineno, f.get("context_line"), pre, post);
                            f.insert("context".into(), ctx);
                        }
                    }
                }
            }
        }
        if let Value::Object(m) = &mut exception {
            m.insert("hasSystemFrames".into(), json!(has_system));
        }
        entries.push(json!({"type": "exception", "data": exception}));
    }
    if let Some(b) = data.get("breadcrumbs").filter(|v| truthy(v)) {
        let b = match b {
            Value::Array(values) => json!({"values": values}),
            other => other.clone(),
        };
        entries.push(json!({"type": "breadcrumbs", "data": b}));
    }
    if let Some(l) = data.get("logentry").filter(|v| truthy(v)) {
        entries.push(json!({"type": "message", "data": l}));
    } else if let Some(m) = data.get("message").filter(|v| truthy(v)) {
        entries.push(json!({"type": "message", "data": {"formatted": m}}));
    }
    if let Some(r) = data.get("request").filter(|v| truthy(v)) {
        entries.push(json!({"type": "request", "data": r}));
    }
    if let Some(c) = data.get("csp").filter(|v| truthy(v)) {
        entries.push(json!({"type": "csp", "data": c}));
    }
    entries
}

/// Verdad de Python: vacío, cero, `False` y `None` son falsos.
fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

fn serialize_event(e: &EventRow) -> Value {
    let mut m = Map::new();
    m.insert("id".into(), json!(e.id.simple().to_string()));
    m.insert("eventId".into(), json!(e.event_id.simple().to_string()));
    m.insert("issueId".into(), json!(e.issue_id.to_string()));
    m.insert("title".into(), json!(e.title));
    m.insert("type".into(), label(&TYPES, e.kind));
    m.insert("level".into(), label(&LEVELS, e.level));
    m.insert("timestamp".into(), json!(isoformat(e.timestamp)));
    m.insert("transaction".into(), json!(e.transaction));
    let tags: Vec<Value> = e
        .tags
        .as_object()
        .map(|t| t.iter().map(|(k, v)| json!({"key": k, "value": v})).collect())
        .unwrap_or_default();
    m.insert("tags".into(), Value::Array(tags));
    if truthy(&e.data) {
        let entries = get_entries(&e.data);
        if !entries.is_empty() {
            m.insert("entries".into(), Value::Array(entries));
        }
        for k in ["contexts", "user", "sdk"] {
            if let Some(v) = e.data.get(k).filter(|v| truthy(v)) {
                m.insert(k.into(), v.clone());
            }
        }
    }
    Value::Object(m)
}

// ---------- Herramientas ----------

fn check(auth: TokenAuth, scopes: &[&str]) -> Result<i64, String> {
    if auth.scopes.any(scopes) {
        Ok(auth.user_id)
    } else {
        Err(error("Token lacks required scope"))
    }
}

macro_rules! scoped {
    ($auth:expr, $scopes:expr) => {
        match check($auth, $scopes) {
            Ok(u) => u,
            Err(text) => return Ok(text),
        }
    };
}

pub(crate) async fn call(app: &App, auth: TokenAuth, name: &str, args: &Value) -> Result<String, CallError> {
    let a = Args {
        tool: name,
        map: args.as_object().cloned().unwrap_or_default(),
    };
    let store = &app.store;
    match name {
        "list_organizations" => {
            let user = scoped!(auth, O);
            let orgs = store.organizations_for_user(user).await?;
            Ok(dumps(&Value::Array(
                orgs.iter()
                    .map(|o| {
                        json!({"id": o.id.to_string(), "name": o.name, "slug": o.slug,
                               "dateCreated": isoformat(o.created), "isAcceptingEvents": o.is_accepting_events})
                    })
                    .collect(),
            )))
        }
        "list_projects" => {
            let org = a.str_req("organization_slug")?;
            let user = scoped!(auth, P);
            let projects = store.projects_for_user(user, &org).await?;
            Ok(dumps(&Value::Array(
                projects
                    .iter()
                    .map(|p| {
                        json!({"id": p.id.to_string(), "name": p.name, "slug": p.slug, "platform": p.platform,
                               "dateCreated": isoformat(p.created),
                               "organization": {"id": p.organization.0.to_string(), "slug": p.organization.1,
                                                "name": p.organization.2}})
                    })
                    .collect(),
            )))
        }
        "list_issues" => {
            let org = a.str_req("organization_slug")?;
            let project = a.str_opt("project_slug")?;
            let query = a.str_opt("query")?;
            let sort = a.str_opt("sort")?;
            let environment = a.str_opt("environment")?;
            let start = a.str_opt("start")?;
            let end = a.str_opt("end")?;
            let limit = a.int_or("limit", 25)?;
            let user = scoped!(auth, E);
            if limit < 1 {
                return Ok(error("limit must be at least 1"));
            }
            let start = match parse_datetime(start.as_deref()) {
                Ok(t) => t,
                Err(m) => return Ok(error(&m)),
            };
            let end = match parse_datetime(end.as_deref()) {
                Ok(t) => t,
                Err(m) => return Ok(error(&m)),
            };
            let Some(o) = store.organization_for_user(user, &org).await? else {
                return Ok(error(&format!("Organization '{org}' not found")));
            };
            if let Some(s) = sort.as_deref().filter(|s| !rt_store::SORTS.contains(s)) {
                return Ok(error(&format!("Invalid sort field: {s}")));
            }
            let issues = store
                .list_issues(&IssueQuery {
                    organization_id: o.id,
                    project_slug: project.as_deref(),
                    query: query.as_deref().filter(|q| !q.is_empty()),
                    sort: sort.as_deref().filter(|s| !s.is_empty()),
                    environment: environment.as_deref().filter(|e| !e.is_empty()),
                    start,
                    end,
                    limit: limit.min(MAX_LIMIT),
                    offset: 0,
                })
                .await?;
            Ok(dumps(&Value::Array(
                issues.iter().map(|i| serialize_issue(i, true)).collect(),
            )))
        }
        "get_issue" => {
            let id = a.int_req("issue_id")?;
            let user = scoped!(auth, E);
            match store.issue_for_user(user, id).await? {
                Some(i) => Ok(dumps(&serialize_issue(&i, false))),
                None => Ok(error("Issue not found")),
            }
        }
        "get_latest_event" => {
            let id = a.int_req("issue_id")?;
            let user = scoped!(auth, E);
            if store.issue_for_user(user, id).await?.is_none() {
                return Ok(error("No events found for this issue"));
            }
            match store.latest_event(id).await? {
                Some(e) => Ok(dumps(&serialize_event(&e))),
                None => Ok(error("No events found for this issue")),
            }
        }
        "get_event" => {
            let event_id = a.str_req("event_id")?;
            let org = a.str_opt("organization_slug")?;
            let user = scoped!(auth, E);
            let Some(uuid) = parse_python_uuid(&event_id) else {
                return Ok(error("Event not found"));
            };
            let Some(e) = store.event_for_user(user, uuid, org.as_deref()).await? else {
                return Ok(error("Event not found"));
            };
            let Some(issue) = store.issue_for_user(user, e.issue_id).await? else {
                return Ok(error("Event not found"));
            };
            let mut v = serialize_event(&e);
            if let Value::Object(m) = &mut v {
                m.insert("issue".into(), serialize_issue(&issue, false));
            }
            Ok(dumps(&v))
        }
        "update_issue" => {
            let id = a.int_req("issue_id")?;
            let status = a.str_req("status")?;
            let in_next = a.bool_or("in_next_release", false)?;
            let in_release = a.str_opt("in_release")?;
            let user = scoped!(auth, W);
            let Some(new_status) = rt_store::search::status_from_label(&status) else {
                return Ok(error(&format!(
                    "Invalid status: {}. Must be one of: resolved, unresolved, ignored",
                    rt_protocol::py::repr_str(&status)
                )));
            };
            let Some(issue) = store.issue_for_user(user, id).await? else {
                return Ok(error("Issue not found"));
            };
            let release = if new_status == 1 {
                if let Some(v) = in_release.as_deref().filter(|v| !v.is_empty()) {
                    store.release_id(issue.organization_id, v).await?.map(Some)
                } else if in_next {
                    store.latest_project_release(issue.project.0).await?.map(Some)
                } else {
                    None
                }
            } else {
                Some(None)
            };
            store.set_issue_status(id, new_status, release).await?;
            let issue = store.issue_for_user(user, id).await?.expect("recién leída");
            Ok(dumps(&serialize_issue(&issue, false)))
        }
        "list_alerts" => {
            a.str_req("organization_slug")?;
            a.str_opt("project_slug")?;
            scoped!(auth, P);
            // Las reglas de alerta llegan en la fase 5 (subconjunto) y 6; hasta entonces no hay ninguna.
            Ok(dumps(&json!([])))
        }
        "list_monitors" => {
            a.str_req("organization_slug")?;
            scoped!(auth, P);
            Ok(dumps(&json!([])))
        }
        "list_transaction_groups" => {
            let org = a.str_req("organization_slug")?;
            a.int_opt("project_id")?;
            a.str_opt("query")?;
            a.str_opt("sort")?;
            a.int_or("limit", 25)?;
            let user = scoped!(auth, E);
            if store.organization_for_user(user, &org).await?.is_none() {
                return Ok(error(&format!("Organization '{org}' not found")));
            }
            Ok(dumps(&json!([])))
        }
        "get_transaction_group" => {
            let org = a.str_req("organization_slug")?;
            a.int_req("group_id")?;
            let user = scoped!(auth, E);
            if store.organization_for_user(user, &org).await?.is_none() {
                return Ok(error(&format!("Organization '{org}' not found")));
            }
            Ok(error("Transaction group not found"))
        }
        "list_transaction_spans" | "get_transaction_trend" => {
            let org = a.str_req("organization_slug")?;
            a.int_req("group_id")?;
            let (s, e) = (a.str_opt("start")?, a.str_opt("end")?);
            let user = scoped!(auth, E);
            for v in [s, e] {
                if let Err(m) = parse_datetime(v.as_deref()) {
                    return Ok(error(&m));
                }
            }
            if store.organization_for_user(user, &org).await?.is_none() {
                return Ok(error(&format!("Organization '{org}' not found")));
            }
            Ok(dumps(&json!([])))
        }
        "list_span_groups" | "detect_n_plus_one" => {
            let org = a.str_req("organization_slug")?;
            a.int_opt("project_id")?;
            a.str_opt("op")?;
            a.str_opt("sort")?;
            a.float_or("threshold", 5.0)?;
            a.int_or("limit", 50)?;
            let (s, e) = (a.str_opt("start")?, a.str_opt("end")?);
            let user = scoped!(auth, E);
            for v in [s, e] {
                if let Err(m) = parse_datetime(v.as_deref()) {
                    return Ok(error(&m));
                }
            }
            if store.organization_for_user(user, &org).await?.is_none() {
                return Ok(error(&format!("Organization '{org}' not found")));
            }
            Ok(dumps(&json!([])))
        }
        "list_logs" => {
            let org = a.str_req("organization_slug")?;
            a.int_opt("project_id")?;
            for f in ["level", "service", "environment", "host", "query", "trace_id"] {
                a.str_opt(f)?;
            }
            let (s, e) = (a.str_opt("start")?, a.str_opt("end")?);
            a.int_or("limit", 50)?;
            let user = scoped!(auth, E);
            for v in [s, e] {
                if let Err(m) = parse_datetime(v.as_deref()) {
                    return Ok(error(&m));
                }
            }
            if store.organization_for_user(user, &org).await?.is_none() {
                return Ok(error(&format!("Organization '{org}' not found")));
            }
            Ok(dumps(&json!([])))
        }
        "get_log" => {
            let org = a.str_req("organization_slug")?;
            a.str_req("log_id")?;
            let user = scoped!(auth, E);
            if store.organization_for_user(user, &org).await?.is_none() {
                return Ok(error(&format!("Organization '{org}' not found")));
            }
            Ok(error("Log event not found"))
        }
        _ => Err(CallError::Tool(format!("Unknown tool: {name}"))),
    }
}

/// `uuid.UUID(str)` de Python: 32 hex con o sin guiones, llaves y prefijo `urn:uuid:`.
fn parse_python_uuid(s: &str) -> Option<Uuid> {
    let t = s.trim().trim_start_matches("urn:").trim_start_matches("uuid:");
    let hex: String = t.chars().filter(|c| !matches!(c, '{' | '}' | '-')).collect();
    if hex.len() != 32 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    Uuid::parse_str(&hex).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isoformat_like_python() {
        let t = Utc.with_ymd_and_hms(2026, 12, 1, 10, 0, 0).unwrap();
        assert_eq!(isoformat(t), "2026-12-01T10:00:00+00:00");
        assert_eq!(
            isoformat(t + chrono::Duration::microseconds(123000)),
            "2026-12-01T10:00:00.123000+00:00"
        );
    }

    #[test]
    fn base32_like_glitchtip() {
        assert_eq!(base32(1), "1");
        assert_eq!(base32(10), "A");
        assert_eq!(base32(32), "10");
        assert_eq!(base32(42), "1A");
    }

    #[test]
    fn datetimes_like_glitchtip() {
        assert!(parse_datetime(Some("now-7d")).unwrap().is_some());
        assert!(parse_datetime(Some("now - 10 m")).unwrap().is_some());
        assert_eq!(
            parse_datetime(Some("2026-12-02T00:00:00Z")).unwrap(),
            Some(Utc.with_ymd_and_hms(2026, 12, 2, 0, 0, 0).unwrap())
        );
        assert_eq!(
            parse_datetime(Some("2026-12-05")).unwrap(),
            Some(Utc.with_ymd_and_hms(2026, 12, 5, 0, 0, 0).unwrap())
        );
        assert_eq!(
            parse_datetime(Some("ayer")).unwrap_err(),
            "Invalid datetime format: 'ayer'. Use ISO 8601 or relative syntax (now, now-10m, now-1h, now-7d)."
        );
        assert!(parse_datetime(Some("now+1h")).is_err());
        assert_eq!(parse_datetime(None).unwrap(), None);
    }

    #[test]
    fn context_like_sentry() {
        let c = get_context(
            &json!(42),
            Some(&json!("b")),
            Some(json!(["a"])),
            Some(json!(["c", "d"])),
        );
        assert_eq!(c, json!([[41, "a"], [42, "b"], [43, "c"], [44, "d"]]));
        assert_eq!(get_context(&json!(55), None, None, None), json!([]));
    }
}
