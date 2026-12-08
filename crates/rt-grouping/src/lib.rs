//! Agrupación. Motor `gt1`: reproduce a GlitchTip 6.2.6 byte a byte (PLAN 3.6, D-05). Puro, sin E/S.
//!
//! Port de `apps/event_ingest/process_event.py:938-963`, `apps/event_ingest/utils.py` (`generate_hash`,
//! `transform_parameterized_message`), `sentry/eventtypes/error.py`, `sentry/culprit.py` y
//! `sentry/stacktraces/processing.py` de GlitchTip v6.2.6 (MIT; las partes `sentry/` vienen del Sentry BSD de 2019).
//! Ver NOTICE.md.

pub mod ua;

use md5::{Digest, Md5};
use rt_protocol::py;
use serde_json::{Map, Value, json};

/// Tipo de evento de GlitchTip (`IssueEventType`), que entra al hash como número.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventType {
    Default = 0,
    Error = 1,
    Csp = 2,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Grouping {
    pub event_type: EventType,
    pub title: String,
    /// Título sin truncar; GlitchTip lo guarda como `message` del evento si el título se recortó.
    pub full_title: String,
    pub culprit: String,
    /// `LogLevel`: 0 sample, 1 debug, 2 info, 3 warning, 4 error, 5 fatal.
    pub level: u8,
    /// Metadata que guarda GlitchTip en el evento (`null` si no hay).
    pub metadata: Value,
    /// MD5 en hex de la entrada de agrupación.
    pub hash: String,
}

const MAX_CULPRIT_LENGTH: usize = 200;

/// `get_path(data, *path)`: índices negativos como en Python.
fn path<'a>(v: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    let mut cur = v;
    for k in keys {
        cur = match (cur, *k) {
            (Value::Array(a), "-1") => a.last()?,
            (Value::Object(o), key) => o.get(key)?,
            _ => return None,
        };
    }
    (!cur.is_null()).then_some(cur)
}

fn str_at<'a>(v: &'a Value, keys: &[&str]) -> Option<&'a str> {
    path(v, keys).and_then(Value::as_str)
}

fn is_truthy_at(v: &Value, keys: &[&str]) -> bool {
    path(v, keys).is_some_and(py::truthy)
}

/// `LogLevel.from_string`: etiqueta exacta; cualquier otra cosa es error.
pub fn level_of(level: Option<&str>) -> u8 {
    match level {
        Some("sample") => 0,
        Some("debug") => 1,
        Some("info") => 2,
        Some("warning") => 3,
        Some("fatal") => 5,
        _ => 4,
    }
}

/// `remove_bad_chars`: quita `\u0000`.
fn clean(s: &str) -> String {
    s.replace('\0', "")
}

pub fn clean_value(v: &Value) -> Value {
    match v {
        Value::String(s) => Value::String(clean(s)),
        Value::Array(a) => Value::Array(a.iter().map(clean_value).collect()),
        Value::Object(o) => Value::Object(o.iter().map(|(k, v)| (clean(k), clean_value(v))).collect()),
        other => other.clone(),
    }
}

/// `get_crash_frame_from_event_data` con el filtro de `get_crash_location`.
fn crash_frame(data: &Value) -> Option<&Value> {
    let frames = path(data, &["exception", "values", "-1", "stacktrace", "frames"])
        .filter(|f| py::truthy(f))
        .or_else(|| path(data, &["stacktrace", "frames"]).filter(|f| py::truthy(f)))
        .or_else(|| {
            let threads = path(data, &["threads", "values"])?.as_array()?;
            if threads.len() == 1 {
                path(&threads[0], &["stacktrace", "frames"])
            } else {
                None
            }
        })?
        .as_array()?;
    let mut default = None;
    for f in frames.iter().rev() {
        if f.is_null() {
            continue;
        }
        if matches!(f.get("function"), None | Some(Value::Null))
            || matches!(str_at(f, &["function"]), Some("<redacted>" | "<unknown>"))
        {
            continue;
        }
        if is_truthy_at(f, &["in_app"]) {
            return Some(f);
        }
        default.get_or_insert(f);
    }
    default.filter(|f| py::truthy(f))
}

/// `ErrorEvent.get_metadata`. Vacío si no hay excepción.
fn error_metadata(data: &Value) -> Map<String, Value> {
    let mut rv = Map::new();
    let Some(exc) = path(data, &["exception", "values", "-1"]).filter(|e| py::truthy(e)) else {
        return rv;
    };
    let value = str_at(exc, &["value"]).unwrap_or("");
    rv.insert("value".into(), Value::String(py::truncatechars(value, 1024)));
    if !is_truthy_at(exc, &["mechanism", "synthetic"]) {
        let ty = str_at(exc, &["type"]).unwrap_or("Error");
        rv.insert("type".into(), Value::String(py::truncatechars(ty, 128)));
    }
    if let Some(frame) = crash_frame(data) {
        let filename = str_at(frame, &["filename"])
            .filter(|s| !s.is_empty())
            .or_else(|| str_at(frame, &["abs_path"]));
        if let Some(f) = filename.filter(|s| !s.is_empty()) {
            rv.insert("filename".into(), Value::String(f.into()));
        }
        if let Some(func) = function_name(frame, str_at(data, &["platform"])).filter(|s| !s.is_empty()) {
            rv.insert("function".into(), Value::String(func));
        }
    }
    rv
}

/// `get_function_name_for_frame`. El recorte de nombres nativos (C++, Rust, Swift) aún no está portado: en
/// plataformas nativas se devuelve el nombre sin recortar.
fn function_name(frame: &Value, _platform: Option<&str>) -> Option<String> {
    str_at(frame, &["function"]).map(str::to_owned)
}

/// `ErrorEvent.get_title`.
fn error_title(metadata: &Map<String, Value>) -> String {
    let Some(ty) = metadata.get("type").and_then(Value::as_str) else {
        return metadata
            .get("function")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("<unknown>")
            .to_string();
    };
    match metadata.get("value").and_then(Value::as_str).filter(|v| !v.is_empty()) {
        None => ty.to_string(),
        Some(v) => format!("{ty}: {}", py::truncatechars(py::first_line(v), 100)),
    }
}

/// `get_frame_culprit`.
fn frame_culprit(frame: &Value, platform: Option<&str>) -> String {
    let platform = str_at(frame, &["platform"]).filter(|p| !p.is_empty()).or(platform);
    let function = str_at(frame, &["function"]).filter(|f| !f.is_empty());
    if matches!(platform, Some("objc" | "cocoa" | "native")) {
        return function.unwrap_or("?").to_string();
    }
    let fileloc = str_at(frame, &["module"])
        .filter(|s| !s.is_empty())
        .or_else(|| str_at(frame, &["filename"]).filter(|s| !s.is_empty()));
    match fileloc {
        None => String::new(),
        Some(loc) if matches!(platform, Some("javascript" | "node")) => format!("{}({loc})", function.unwrap_or("?")),
        Some(loc) => format!("{loc} in {}", function.unwrap_or("?")),
    }
}

/// `get_stacktrace_culprit`.
fn stacktrace_culprit(stacktrace: &Value, platform: Option<&str>) -> Option<String> {
    let mut default: Option<String> = None;
    for frame in stacktrace.get("frames")?.as_array()?.iter().rev() {
        if !py::truthy(frame) {
            continue;
        }
        if is_truthy_at(frame, &["in_app"]) {
            let c = frame_culprit(frame, platform);
            if !c.is_empty() {
                return Some(c);
            }
        } else if default.is_none() {
            default = Some(frame_culprit(frame, platform));
        }
    }
    default
}

/// `generate_culprit`.
fn generate_culprit(data: &Value) -> String {
    let platform = str_at(data, &["platform"]);
    let stacktraces: Vec<&Value> = match path(data, &["exception"]).filter(|e| py::truthy(e)) {
        Some(exc) => {
            let values: Vec<&Value> = match exc {
                Value::Object(_) => path(exc, &["values"])
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter(|x| !x.is_null()).collect())
                    .unwrap_or_default(),
                Value::Array(a) => a.iter().filter(|x| !x.is_null()).collect(),
                _ => Vec::new(),
            };
            if values
                .last()
                .is_some_and(|e| is_truthy_at(e, &["mechanism", "synthetic"]))
            {
                return String::new();
            }
            values
                .iter()
                .filter(|e| is_truthy_at(e, &["stacktrace", "frames"]))
                .filter_map(|e| path(e, &["stacktrace"]))
                .collect()
        }
        None => path(data, &["stacktrace"])
            .filter(|s| is_truthy_at(s, &["frames"]))
            .into_iter()
            .collect(),
    };
    let mut culprit = stacktraces
        .last()
        .and_then(|st| stacktrace_culprit(st, platform))
        .filter(|c| !c.is_empty());
    if culprit.is_none() && is_truthy_at(data, &["request"]) {
        culprit = str_at(data, &["request", "url"]).map(str::to_owned);
    }
    py::truncatechars(&culprit.unwrap_or_default(), MAX_CULPRIT_LENGTH)
}

/// `transform_parameterized_message`.
fn message_text(message: &Value) -> String {
    match message {
        Value::String(s) => s.clone(),
        Value::Object(m) => {
            let formatted = m.get("formatted").and_then(Value::as_str).unwrap_or("");
            let template = m.get("message").and_then(Value::as_str).filter(|t| !t.is_empty());
            match template {
                Some(t) if formatted.is_empty() => {
                    let attempt = match m.get("params") {
                        Some(Value::Array(p)) if !p.is_empty() => {
                            py::percent_format(t, &p.iter().map(rt_protocol::event::percent_arg).collect::<Vec<_>>())
                                .ok()
                        }
                        Some(Value::Object(kw)) => py::str_format(t, kw).ok(),
                        _ => None,
                    };
                    attempt.unwrap_or_else(|| t.to_string())
                }
                _ => formatted.to_string(),
            }
        }
        _ => String::new(),
    }
}

/// `generate_hash`: `md5(title + culprit + tipo)`, o las partes del fingerprint unidas sin separador, donde
/// `{{ default }}` vale la entrada por defecto.
pub fn hash(title: &str, culprit: &str, event_type: EventType, fingerprint: Option<&[Value]>) -> String {
    let default = format!("{title}{culprit}{}", event_type as u8);
    let input = match fingerprint {
        Some(parts) if !parts.is_empty() => parts
            .iter()
            .map(|p| match p.as_str() {
                Some("{{ default }}") => default.clone(),
                Some(s) => s.to_string(),
                None => String::new(),
            })
            .collect::<String>(),
        _ => default,
    };
    format!("{:x}", Md5::digest(input.as_bytes()))
}

/// Agrupa un evento ya normalizado con `rt_protocol::event::normalize`.
pub fn gt1(event: &Value) -> Grouping {
    let event_type = if path(event, &["exception"]).is_some() {
        EventType::Error
    } else {
        EventType::Default
    };
    let metadata = error_metadata(event);
    let full_title = if event_type == EventType::Error && !metadata.is_empty() {
        error_title(&metadata)
    } else {
        let message = path(event, &["message"])
            .filter(|m| py::truthy(m))
            .or_else(|| path(event, &["logentry"]).filter(|m| py::truthy(m)));
        match message {
            Some(m) => message_text(m),
            None => "<untitled>".into(),
        }
    };
    // El hash usa título y culprit antes de `remove_bad_chars`; lo guardado va limpio (process_event.py:963, 1100).
    let raw_title = py::truncatechars(&full_title, 100);
    let location = str_at(event, &["transaction"])
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| generate_culprit(event));
    let raw_culprit = py::truncatechars(&location, MAX_CULPRIT_LENGTH);
    let fingerprint = path(event, &["fingerprint"])
        .and_then(Value::as_array)
        .map(Vec::as_slice);
    let hash = hash(&raw_title, &raw_culprit, event_type, fingerprint);
    let (title, culprit) = (clean(&raw_title), clean(&raw_culprit));
    let metadata = if metadata.is_empty() {
        Value::Null
    } else {
        clean_value(&Value::Object(metadata))
    };
    Grouping {
        event_type,
        title,
        full_title: clean(&full_title),
        culprit,
        level: level_of(str_at(event, &["level"])),
        metadata,
        hash,
    }
}

/// Partes de `request.url` como `urlparse` de Python: esquema, `netloc` y ruta (sin query ni fragmento).
fn url_parts(url: &str) -> (&str, &str, &str) {
    let (scheme, rest) = match url.split_once(':') {
        Some((s, r))
            if s.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
                && s.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)) =>
        {
            (s, r)
        }
        _ => ("", url),
    };
    let (netloc, rest) = match rest.strip_prefix("//") {
        Some(r) => r.split_at(r.find(['/', '?', '#']).unwrap_or(r.len())),
        None => ("", rest),
    };
    let path = &rest[..rest.find(['?', '#']).unwrap_or(rest.len())];
    (scheme, netloc, path)
}

fn first_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// Texto para el índice de búsqueda de la issue (`get_search_vector`, `process_event.py:151-228`): título, culprit,
/// URL simplificada y hasta 5 nombres de archivo de los frames más internos, sin repetir, ordenado y a 2048.
pub fn search_text(event: &Value, title: &str, culprit: &str) -> String {
    const PART: usize = 250;
    let mut parts = std::collections::BTreeSet::new();
    parts.insert(first_chars(title, PART));
    parts.insert(first_chars(culprit, PART));
    if let Some(url) = str_at(event, &["request", "url"]).filter(|u| !u.is_empty()) {
        let (scheme, netloc, path) = url_parts(url);
        let path = first_chars(path, PART);
        let base = match (scheme.is_empty(), netloc.is_empty()) {
            (false, false) => format!("{scheme}://{netloc}"),
            (_, false) => netloc.to_string(),
            _ => String::new(),
        };
        if !base.is_empty() || !path.is_empty() {
            parts.insert(first_chars(&format!("{base}{path}"), PART));
        }
    }
    let mut filenames = Vec::new();
    let mut stacktraces = 0;
    for exc in path(event, &["exception", "values"])
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if stacktraces >= 2 {
            break;
        }
        let Some(frames) = path(exc, &["stacktrace", "frames"]).and_then(Value::as_array) else {
            continue;
        };
        let mut taken = 0;
        for frame in frames.iter().rev() {
            if taken >= 3 {
                break;
            }
            if let Some(name) = frame.get("filename").filter(|f| py::truthy(f)) {
                let name = py::str_of(name);
                let base = first_chars(name.rsplit('/').next().unwrap_or_default(), 100);
                if !base.is_empty() {
                    filenames.push(base);
                    taken += 1;
                }
            }
        }
        if taken > 0 {
            stacktraces += 1;
        }
    }
    parts.extend(filenames.into_iter().take(5));
    let joined = parts
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let chars: Vec<char> = joined.chars().collect();
    let text = if chars.len() > 2048 {
        match chars[..2048].iter().rposition(|c| *c == ' ') {
            Some(i) => chars[..i].iter().collect(),
            None => chars[..2048].iter().collect(),
        }
    } else {
        joined
    };
    clean(&text)
}

/// Largo máximo de clave y valor en las tablas de tags (`MAX_TAG_LENGTH` de GlitchTip).
pub const MAX_TAG_LENGTH: usize = 255;

/// Clave o valor de tag para las tablas de estadística (`update_tags`): sin `\0` y a 255 caracteres. Los tags que se
/// guardan en el evento no se recortan.
pub fn tag_index_text(s: &str) -> String {
    clean(s).chars().take(MAX_TAG_LENGTH).collect()
}

/// Contexto que GlitchTip trata como objeto tipado (`isinstance(..., OSContext)` en `generate_tags`): solo si validó
/// en modo estricto contra su esquema; si no, la unión `ContextsUnion | Any` lo dejó como dict crudo.
fn typed_context(v: &Value, ty: &str) -> Option<Map<String, Value>> {
    let o = v.as_object()?;
    if o.get("type")?.as_str()? != ty {
        return None;
    }
    rt_protocol::event::strict_context(o)?.as_object().cloned()
}

/// `BrowserContext`: nombre y versión.
fn browser_context(v: &Value) -> Option<(String, Option<String>)> {
    let o = typed_context(v, "browser")?;
    let name = o.get("name")?.as_str()?.to_string();
    Some((name, o.get("version").and_then(Value::as_str).map(str::to_owned)))
}

/// `OSContext`: nombre.
fn os_context(v: &Value) -> Option<String> {
    Some(typed_context(v, "os")?.get("name")?.as_str()?.to_string())
}

/// `DeviceContext`: modelo.
fn device_context(v: &Value) -> Option<Option<String>> {
    Some(
        typed_context(v, "device")?
            .get("model")
            .and_then(Value::as_str)
            .map(str::to_owned),
    )
}

/// User-Agent de `request.headers` (objeto o lista de pares), como en `generate_contexts`.
fn user_agent_header(event: &Value) -> Option<&str> {
    match path(event, &["request", "headers"])? {
        Value::Object(h) => h.get("User-Agent")?.as_str(),
        Value::Array(rows) => rows
            .iter()
            .filter_map(Value::as_array)
            .find(|r| r.first().and_then(Value::as_str) == Some("User-Agent"))?
            .get(1)?
            .as_str(),
        _ => None,
    }
}

/// `generate_contexts`: los contextos del evento más `browser`, `os` y `device` deducidos del User-Agent si faltan.
pub fn generate_contexts(event: &Value) -> Map<String, Value> {
    let mut contexts = path(event, &["contexts"])
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if let Some(ua) = user_agent_header(event).filter(|ua| !ua.is_empty()) {
        let parsed = ua::parse(ua);
        contexts.entry("browser").or_insert_with(
            || json!({"type": "browser", "name": parsed.browser_family, "version": parsed.browser_version}),
        );
        contexts
            .entry("os")
            .or_insert_with(|| json!({"type": "os", "name": parsed.os_family, "version": parsed.os_version}));
        contexts.entry("device").or_insert_with(|| {
            let mut d = Map::new();
            d.insert("type".into(), "device".into());
            d.insert("family".into(), parsed.device_family.clone().into());
            for (k, v) in [("model", &parsed.device_model), ("brand", &parsed.device_brand)] {
                if let Some(v) = v {
                    d.insert(k.into(), v.clone().into());
                }
            }
            Value::Object(d)
        });
    }
    contexts
}

/// Tags del evento como los guarda GlitchTip (`generate_tags` y `update_tags` de `process_event.py`): los del SDK,
/// más navegador, sistema y dispositivo de los contextos, usuario, entorno, release y servidor; sin valores vacíos y
/// sin `\0`. Así se guardan en el evento; para las tablas de tags, ver [`tag_index_text`].
pub fn tags(event: &Value) -> Map<String, Value> {
    // Lista en orden de inserción: si dos claves chocan al quitar `\0`, gana la última, como en el dict de Python.
    let mut tags: Vec<(String, Option<String>)> = Vec::new();
    let set = |tags: &mut Vec<(String, Option<String>)>, key: &str, value: Option<String>| match tags
        .iter_mut()
        .find(|(k, _)| k == key)
    {
        Some(slot) => slot.1 = value,
        None => tags.push((key.to_string(), value)),
    };
    if let Some(Value::Object(sdk_tags)) = path(event, &["tags"]) {
        for (k, v) in sdk_tags {
            set(&mut tags, k, v.as_str().map(str::to_owned));
        }
    }
    let contexts = generate_contexts(event);
    if let Some((name, version)) = contexts.get("browser").and_then(browser_context) {
        set(&mut tags, "browser.name", Some(name.clone()));
        set(
            &mut tags,
            "browser",
            Some(format!("{name} {}", version.as_deref().unwrap_or("None"))),
        );
    }
    if let Some(name) = contexts.get("os").and_then(os_context) {
        set(&mut tags, "os.name", Some(name));
    }
    if let Some(Some(model)) = contexts
        .get("device")
        .and_then(device_context)
        .filter(|m| m.as_deref().is_some_and(|m| !m.is_empty()))
    {
        set(&mut tags, "device", Some(model));
    }
    if let Some(user) = path(event, &["user"]) {
        for (field, tag) in [
            ("id", "user.id"),
            ("email", "user.email"),
            ("username", "user.username"),
        ] {
            if let Some(v) = str_at(user, &[field]).filter(|v| !v.is_empty()) {
                set(&mut tags, tag, Some(v.to_string()));
            }
        }
    }
    for key in ["environment", "release", "server_name"] {
        if let Some(v) = str_at(event, &[key]).filter(|v| !v.is_empty()) {
            set(&mut tags, key, Some(v.to_string()));
        }
    }
    let mut out = Map::new();
    for (k, v) in tags {
        if let Some(v) = v.filter(|v| !v.is_empty()) {
            out.insert(clean(&k), Value::String(clean(&v)));
        }
    }
    out
}

/// Título y culprit de un informe CSP (`process_event.py:955-960`), sin truncar.
pub fn csp_title(effective_directive: &str, blocked_uri: &str) -> (String, String) {
    let (_, netloc, _) = url_parts(blocked_uri);
    (
        format!("Blocked '{}' from '{netloc}'", effective_directive.replace("-src", "")),
        effective_directive.to_string(),
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn full_title_is_kept_when_truncated() {
        let long = "x".repeat(150);
        let g = super::gt1(&serde_json::json!({"message": long}));
        assert_eq!(g.title.chars().count(), 100);
        assert_eq!(g.full_title, long);
    }

    #[test]
    fn search_text_like_glitchtip() {
        let ev = serde_json::json!({
            "request": {"url": "https://app.example.com/pagos/123?x=1"},
            "exception": {"values": [
                {"type": "A", "stacktrace": {"frames": [
                    {"filename": "/src/a.js"}, {"filename": "/src/b.js"}, {"filename": "/src/c.js"}, {"filename": "/src/d.js"}
                ]}},
                {"type": "B", "stacktrace": {"frames": [{"filename": "e.py"}]}},
                {"type": "C", "stacktrace": {"frames": [{"filename": "f.py"}]}}
            ]}
        });
        assert_eq!(
            super::search_text(&ev, "Zeta: falla", "pagos.cobrar"),
            "Zeta: falla b.js c.js d.js e.py https://app.example.com/pagos/123 pagos.cobrar"
        );
        let big = "palabra ".repeat(400);
        let t = super::search_text(&serde_json::json!({}), &big, "");
        assert!(t.len() <= 2048 && !t.ends_with(' '));
    }
    use super::*;
    use serde_json::json;

    #[test]
    fn hash_matches_glitchtip_formula() {
        assert_eq!(
            hash("ValueError: boom", "", EventType::Error, None),
            "f64af269195a6dc392f337df3ceeb555"
        );
        let fp = [json!("{{ default }}")];
        assert_eq!(
            hash("ValueError: boom", "", EventType::Error, Some(&fp)),
            "f64af269195a6dc392f337df3ceeb555"
        );
        let fp = [json!("None"), json!("x")];
        assert_eq!(
            hash("t", "c", EventType::Error, Some(&fp)),
            "b6d4ec534c2255754fbf815c6c4e586b"
        );
    }

    #[test]
    fn csp_title_like_glitchtip() {
        assert_eq!(
            csp_title("script-src", "http://malo.localhost/x.js"),
            ("Blocked 'script' from 'malo.localhost'".into(), "script-src".into())
        );
    }
}
