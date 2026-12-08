//! Normalización del evento como `WebIngestIssueEvent` de GlitchTip 6.2.6 (`apps/event_ingest/schema.py`,
//! `apps/shared/schema/*`). Reproduce lo que cambia el agrupamiento y decide si el evento se guarda:
//!
//! - Un campo de primer nivel sin protección que no valida (por ejemplo `tags` como lista de objetos) descarta el
//!   evento entero: [`Rejected`].
//! - Los campos protegidos con `report_error_on_fail` (`exception`, `threads`, `request`, ...) se anulan si no validan.
//! - Dentro de una excepción, `value`, `mechanism` y `stacktrace` se anulan si no validan (`invalid_to_none`).
//!
//! La salida es un objeto JSON con los mismos nombres de campo que el evento de entrada. Los campos que gt1 no usa se
//! copian tal cual.

use serde_json::{Map, Value};

use crate::py::{self, lax_bool, lax_int, lax_str};

/// GlitchTip descarta el evento (la respuesta HTTP sigue siendo 200). El texto dice qué campo falló.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rejected(pub &'static str);

type R<T> = Result<T, Rejected>;

/// Tipo del primer error de pydantic (`e.errors()[0]["type"]`) cuando un campo anidado no valida.
pub type E = &'static str;

/// Campo `str | None` de primer nivel: si el tipo no vale, el evento se descarta.
fn opt_str_field(o: &Map<String, Value>, key: &'static str) -> R<Option<Value>> {
    match o.get(key) {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(Value::Null)),
        Some(v) => lax_str(v).map(|s| Some(Value::String(s))).ok_or(Rejected(key)),
    }
}

/// `str | None` en un modelo anidado: `Ok(None)` si falta o es null, `Err` si el tipo no vale.
fn nested_str(o: &Map<String, Value>, key: &str) -> Result<Option<String>, E> {
    match o.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => lax_str(v).map(Some).ok_or("string_type"),
    }
}

/// Tipo de error de pydantic para un `int` que no valida.
fn int_error(v: &Value) -> E {
    match v {
        Value::String(_) => "int_parsing",
        Value::Number(_) => "int_from_float",
        _ => "int_type",
    }
}

/// Tipo de error de pydantic para un `bool` que no valida.
fn bool_error(v: &Value) -> E {
    match v {
        Value::String(_) | Value::Number(_) => "bool_parsing",
        _ => "bool_type",
    }
}

fn nested_int(o: &Map<String, Value>, key: &str) -> Result<Option<i64>, E> {
    match o.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => lax_int(v).map(Some).ok_or_else(|| int_error(v)),
    }
}

fn nested_bool(o: &Map<String, Value>, key: &str) -> Result<Option<bool>, E> {
    match o.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => lax_bool(v).map(Some).ok_or_else(|| bool_error(v)),
    }
}

/// Un modelo de ninja acepta cualquier valor: si no es objeto, todos sus campos quedan ausentes.
fn as_model(v: &Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

/// `CoercedStr`: cualquier valor que no sea texto ni null pasa por `str()` de Python.
fn coerced(v: &Value) -> Value {
    match v {
        Value::Null | Value::String(_) => v.clone(),
        other => Value::String(py::str_of(other)),
    }
}

/// `list[list[CoercedStr | None]] | dict[str, CoercedStr | None]`.
fn key_value_format(v: &Value) -> Result<Value, E> {
    match v {
        Value::Array(rows) => rows
            .iter()
            .map(|row| {
                row.as_array()
                    .map(|r| Value::Array(r.iter().map(coerced).collect()))
                    .ok_or("list_type")
            })
            .collect::<Result<Vec<_>, _>>()
            .map(Value::Array),
        Value::Object(o) => Ok(Value::Object(o.iter().map(|(k, v)| (k.clone(), coerced(v))).collect())),
        _ => Err("list_type"),
    }
}

/// `EventMessage`: `formatted` (texto, a 8192), `message` y `params`, y el `formatted` calculado si falta.
fn event_message(v: &Value) -> R<Value> {
    let o = as_model(v);
    let formatted = match o.get("formatted") {
        None => String::new(),
        Some(f) => lax_str(f).ok_or(Rejected("message.formatted"))?,
    };
    let mut formatted: String = formatted.chars().take(8192).collect();
    let message = nested_str(&o, "message").map_err(|_| Rejected("message.message"))?;
    let params = match o.get("params") {
        None | Some(Value::Null) => Value::Null,
        Some(Value::Array(a)) => Value::Array(a.iter().map(coerced).collect()),
        Some(Value::Object(m)) => Value::Object(m.iter().map(|(k, v)| (k.clone(), coerced(v))).collect()),
        Some(_) => return Err(Rejected("message.params")),
    };
    if formatted.is_empty()
        && let Some(template) = message.as_deref().filter(|m| !m.is_empty())
    {
        match &params {
            Value::Array(a) if !a.is_empty() => {
                // Los parámetros que son dígitos pasan a entero; un TypeError deja `formatted` vacío.
                let args: Vec<py::Arg> = a.iter().map(percent_arg_digits).collect();
                match py::percent_format(template, &args) {
                    Ok(s) => formatted = s,
                    Err(py::FormatError::Type) => {}
                    Err(_) => return Err(Rejected("message.formatted")),
                }
            }
            Value::Object(kw) => {
                formatted = py::str_format(template, kw).map_err(|_| Rejected("message.formatted"))?;
            }
            _ => {}
        }
    }
    let mut out = Map::new();
    out.insert("formatted".into(), Value::String(formatted));
    out.insert("message".into(), message.map_or(Value::Null, Value::String));
    out.insert("params".into(), params);
    Ok(Value::Object(out))
}

fn percent_arg_digits(v: &Value) -> py::Arg {
    match v {
        Value::String(s) if !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()) => {
            s.parse().map(py::Arg::Int).unwrap_or_else(|_| py::Arg::Str(s.clone()))
        }
        other => percent_arg(other),
    }
}

/// Argumento de `%` a partir de un parámetro ya pasado por `CoercedStr`.
pub fn percent_arg(v: &Value) -> py::Arg {
    match v {
        Value::Null => py::Arg::None,
        Value::String(s) => py::Arg::Str(s.clone()),
        other => py::Arg::Str(py::str_of(other)),
    }
}

/// Un frame (`StackTraceFrame`). `Err` invalida el stacktrace entero.
fn frame(v: &Value) -> Result<Value, E> {
    let mut o = as_model(v);
    for key in [
        "filename",
        "function",
        "raw_function",
        "function_id",
        "symbol",
        "module",
        "abs_path",
        "context_line",
        "source_link",
        "instruction_addr",
        "addr_mode",
        "symbol_addr",
        "image_addr",
        "package",
        "platform",
    ] {
        if let Some(s) = nested_str(&o, key)? {
            o.insert(key.into(), Value::String(s));
        }
    }
    for key in ["lineno", "colno"] {
        if let Some(n) = nested_int(&o, key)? {
            o.insert(key.into(), Value::from(n));
        }
    }
    for key in ["in_app", "stack_start"] {
        if let Some(b) = nested_bool(&o, key)? {
            o.insert(key.into(), Value::Bool(b));
        }
    }
    for key in ["pre_context", "post_context"] {
        match o.get(key) {
            None | Some(Value::Null) => {}
            Some(Value::Array(lines)) => {
                let lines: Vec<Value> = lines
                    .iter()
                    .map(|l| match l {
                        Value::Null => Ok(Value::String(String::new())),
                        other => lax_str(other).map(Value::String).ok_or("string_type"),
                    })
                    .collect::<Result<_, _>>()?;
                o.insert(
                    key.into(),
                    if lines.is_empty() {
                        Value::Null
                    } else {
                        Value::Array(lines)
                    },
                );
            }
            Some(_) => return Err("list_type"),
        }
    }
    match o.get("vars").cloned() {
        None | Some(Value::Null) => {}
        Some(Value::Object(vars))
            if vars.values().all(|x| {
                matches!(
                    x,
                    Value::String(_) | Value::Number(_) | Value::Object(_) | Value::Array(_)
                )
            }) =>
        {
            // Números a texto (`coerce_numbers_to_str`) y `truncate_large_vars`.
            let vars = vars
                .into_iter()
                .map(|(k, x)| {
                    let x = match x {
                        Value::Number(n) => Value::String(py::number_str(&n)),
                        other => other,
                    };
                    (k, truncate_var(x))
                })
                .collect();
            o.insert("vars".into(), Value::Object(vars));
        }
        Some(Value::Object(_)) => return Err("string_type"),
        Some(_) => return Err("dict_type"),
    }
    match o.get("lock").cloned() {
        None | Some(Value::Null) => {}
        Some(l) => {
            let mut l = as_model(&l);
            let ty = nested_int(&l, "type")?.ok_or("missing")?;
            l.insert("type".into(), Value::from(ty));
            for key in ["address", "package_name", "class_name", "thread_id"] {
                if let Some(s) = nested_str(&l, key)? {
                    l.insert(key.into(), Value::String(s));
                }
            }
            o.insert("lock".into(), Value::Object(l));
        }
    }
    // normalize_files: `abs_path` toma `filename` si falta; un `filename` que es URL se queda con su ruta.
    let filename = o.get("filename").and_then(Value::as_str).map(str::to_owned);
    if let Some(f) = filename.filter(|f| !f.is_empty()) {
        if !o.get("abs_path").is_some_and(py::truthy) {
            o.insert("abs_path".into(), Value::String(f.clone()));
        }
        if ["file:", "http:", "https:", "applewebdata:"]
            .iter()
            .any(|p| f.starts_with(p))
        {
            o.insert("filename".into(), Value::String(url_path(&f)));
        }
    }
    Ok(Value::Object(o))
}

/// `_truncate_var_value`: más de 16 KiB (en caracteres, o en el `json.dumps` de un dict o lista) se cambia por un aviso.
fn truncate_var(v: Value) -> Value {
    const MAX: usize = 16 * 1024;
    let len = match &v {
        Value::String(s) => s.chars().count(),
        other => py::json_dumps(other, true).chars().count(),
    };
    if len > MAX {
        Value::String(format!("[Truncated: {len} bytes]"))
    } else {
        v
    }
}

/// `urlparse(url).path` para los esquemas que trata GlitchTip.
fn url_path(url: &str) -> String {
    let (scheme, rest) = url.split_once(':').unwrap_or(("", url));
    let rest = rest.split(['?', '#']).next().unwrap_or("");
    let path = match rest.strip_prefix("//") {
        Some(after) => after.find('/').map_or("", |i| &after[i..]),
        None => rest,
    };
    // `urlparse` separa `;params` del último segmento en los esquemas que los usan.
    if matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https") {
        let last = path.rfind('/').map_or(0, |i| i + 1);
        if let Some(semi) = path[last..].find(';') {
            return path[..last + semi].to_string();
        }
    }
    path.to_string()
}

/// `StackTrace`: `frames` obligatorio. `Err` = inválido (el campo que lo contiene pasa a null).
fn stacktrace(v: &Value) -> Result<Value, E> {
    let mut o = v.as_object().cloned().ok_or("missing")?;
    let frames = match o.get("frames") {
        None => return Err("missing"),
        Some(f) => f.as_array().ok_or("list_type")?,
    };
    let frames: Vec<Value> = frames.iter().map(frame).collect::<Result<_, _>>()?;
    o.insert("frames".into(), Value::Array(frames));
    match o.get("registers") {
        None | Some(Value::Null) => {}
        Some(Value::Object(r)) if r.values().all(|x| lax_str(x).is_some()) => {}
        Some(Value::Object(_)) => return Err("string_type"),
        Some(_) => return Err("dict_type"),
    }
    Ok(Value::Object(o))
}

fn mechanism(v: &Value) -> Result<Value, E> {
    let mut o = v.as_object().cloned().ok_or("missing")?;
    let ty = nested_str(&o, "type")?.ok_or("missing")?;
    o.insert("type".into(), Value::String(ty));
    for key in ["description", "help_link", "source"] {
        if let Some(s) = nested_str(&o, key)? {
            o.insert(key.into(), Value::String(s));
        }
    }
    for key in ["handled", "synthetic", "is_exception_group"] {
        if let Some(b) = nested_bool(&o, key)? {
            o.insert(key.into(), Value::Bool(b));
        }
    }
    if let Some(n) = nested_int(&o, "parent_id")? {
        o.insert("parent_id".into(), Value::from(n));
    }
    for key in ["meta", "data"] {
        if !matches!(o.get(key), None | Some(Value::Null) | Some(Value::Object(_))) {
            return Err("dict_type");
        }
    }
    Ok(Value::Object(o))
}

/// Una excepción: `Ok(None)` si queda sin `type` ni `value` (se elimina), `Err` si invalida toda la lista.
fn exception_value(v: &Value) -> Result<Option<Value>, E> {
    let mut o = as_model(v);
    let ty = nested_str(&o, "type")?;
    let value = match o.get("value") {
        None | Some(Value::Null) => None,
        Some(x) => lax_str(x),
    };
    for key in ["module", "thread_id"] {
        if let Some(s) = nested_str(&o, key)? {
            o.insert(key.into(), Value::String(s));
        }
    }
    if ty.is_none() && value.is_none() {
        return Ok(None);
    }
    o.insert("type".into(), ty.map_or(Value::Null, Value::String));
    o.insert("value".into(), value.map_or(Value::Null, Value::String));
    for (key, f) in [
        ("mechanism", mechanism as fn(&Value) -> Result<Value, E>),
        ("stacktrace", stacktrace),
        ("raw_stacktrace", stacktrace),
    ] {
        if let Some(x) = o.get(key).filter(|x| !x.is_null()) {
            let fixed = f(x).unwrap_or(Value::Null);
            o.insert(key.into(), fixed);
        }
    }
    Ok(Some(Value::Object(o)))
}

/// `exception` y `breadcrumbs`: una lista se envuelve en `{"values": [...]}`; vacía o sin `values`, null.
fn values_format(v: &Value) -> Value {
    match v {
        Value::Array(a) if a.is_empty() => Value::Null,
        Value::Array(a) => serde_json::json!({ "values": a }),
        Value::Object(o) if o.contains_key("values") && !o.get("values").is_some_and(py::truthy) => Value::Null,
        other => other.clone(),
    }
}

/// `IngestValueEventException`. `Err` lleva el tipo de error de pydantic (el campo queda en null).
fn exception(v: &Value) -> Result<Value, E> {
    let wrapped = values_format(v);
    let values = match &wrapped {
        Value::Null => return Ok(Value::Null),
        Value::Object(o) => match o.get("values") {
            None => return Err("missing"),
            Some(Value::Array(a)) => a,
            Some(_) => return Err("list_type"),
        },
        _ => return Err("missing"),
    };
    let mut out = Vec::new();
    for item in values {
        if let Some(e) = exception_value(item)? {
            out.push(e);
        }
    }
    Ok(serde_json::json!({ "values": out }))
}

/// `ValueEventThread`.
fn threads(v: &Value) -> Result<Value, E> {
    let values = match v.as_object().map(|o| o.get("values")) {
        Some(Some(Value::Array(a))) => a,
        Some(Some(_)) => return Err("list_type"),
        _ => return Err("missing"),
    };
    let mut out = Vec::new();
    for t in values {
        let mut o = as_model(t);
        match o.get("id") {
            None | Some(Value::Null) | Some(Value::Number(_)) | Some(Value::String(_)) => {}
            Some(_) => return Err("int_type"),
        }
        nested_bool(&o, "current")?;
        nested_bool(&o, "crashed")?;
        if let Some(n) = nested_str(&o, "name")? {
            o.insert("name".into(), Value::String(n));
        }
        for key in ["current", "crashed"] {
            if let Some(b) = nested_bool(&o, key)? {
                o.insert(key.into(), Value::Bool(b));
            }
        }
        for key in ["stacktrace", "raw_stacktrace"] {
            if let Some(x) = o.get(key).filter(|x| !x.is_null()) {
                let fixed = stacktrace(x).unwrap_or(Value::Null);
                o.insert(key.into(), fixed);
            }
        }
        out.push(Value::Object(o));
    }
    Ok(serde_json::json!({ "values": out }))
}

/// `datetime | None` de pydantic: el valor tal como lo serializa `model_dump(mode="json")`.
fn datetime_field(o: &Map<String, Value>, key: &str) -> Result<Option<Value>, E> {
    match o.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v @ (Value::String(_) | Value::Number(_))) => crate::header::datetime_json(v)
            .map(|s| Some(Value::String(s)))
            .ok_or(if v.is_string() {
                "datetime_from_date_parsing"
            } else {
                "datetime_parsing"
            }),
        Some(_) => Err("datetime_type"),
    }
}

/// `ValueEventBreadcrumb`: `values` obligatorio, cada uno un `EventBreadcrumb`.
fn breadcrumbs(v: &Value) -> Result<Value, E> {
    let wrapped = values_format(v);
    let values = match &wrapped {
        Value::Null => return Ok(Value::Null),
        Value::Object(o) => match o.get("values") {
            None => return Err("missing"),
            Some(Value::Array(a)) => a,
            Some(_) => return Err("list_type"),
        },
        _ => return Err("missing"),
    };
    let mut out = Vec::new();
    for b in values {
        let mut o = as_model(b);
        for key in ["type", "category", "message"] {
            if let Some(s) = nested_str(&o, key)? {
                o.insert(key.into(), Value::String(s));
            }
        }
        if !matches!(o.get("data"), None | Some(Value::Null) | Some(Value::Object(_))) {
            return Err("dict_type");
        }
        // `level` inválido pasa a None (`invalid_to_none`); falta = "info".
        let level = match o.get("level") {
            None => Value::String("info".into()),
            Some(Value::String(l)) if ["fatal", "error", "warning", "info", "debug"].contains(&l.as_str()) => {
                Value::String(l.clone())
            }
            Some(_) => Value::Null,
        };
        o.insert("level".into(), level);
        if !o.contains_key("type") {
            o.insert("type".into(), Value::String("default".into()));
        }
        if let Some(t) = datetime_field(&o, "timestamp")? {
            o.insert("timestamp".into(), t);
        }
        out.push(Value::Object(o));
    }
    Ok(serde_json::json!({ "values": out }))
}

/// `ClientSDKInfo`: `name` y `version` obligatorios (pueden ser null), `packages` acepta un solo objeto.
fn sdk(v: &Value) -> Result<Value, E> {
    let mut o = as_model(v);
    for key in ["name", "version"] {
        if !o.contains_key(key) {
            return Err("missing");
        }
    }
    match o.get("integrations") {
        None | Some(Value::Null) => {}
        Some(Value::Array(items)) => {
            let items = items
                .iter()
                .map(|x| {
                    if x.is_null() {
                        Ok(Value::Null)
                    } else {
                        lax_str(x).map(Value::String).ok_or("string_type")
                    }
                })
                .collect::<Result<Vec<_>, _>>()?;
            o.insert("integrations".into(), Value::Array(items));
        }
        Some(_) => return Err("list_type"),
    }
    for key in ["name", "version"] {
        if let Some(s) = nested_str(&o, key)? {
            o.insert(key.into(), Value::String(s));
        }
    }
    match o.get("packages").cloned() {
        None | Some(Value::Null) => {}
        Some(p) => {
            let list = match p {
                Value::Object(_) => vec![p],
                Value::Array(a) => a,
                _ => return Err("list_type"),
            };
            let mut out = Vec::new();
            for pkg in list {
                let mut m = as_model(&pkg);
                for key in ["name", "version"] {
                    if let Some(s) = nested_str(&m, key)? {
                        m.insert(key.into(), Value::String(s));
                    }
                }
                out.push(Value::Object(m));
            }
            o.insert("packages".into(), Value::Array(out));
        }
    }
    Ok(Value::Object(o))
}

/// `list[list[str | None]]` o `dict[str, str | None]` con números pasados a texto.
fn str_rows_or_dict(v: &Value) -> Result<Value, E> {
    let item = |x: &Value| {
        if x.is_null() {
            Ok(Value::Null)
        } else {
            lax_str(x).map(Value::String).ok_or("string_type")
        }
    };
    match v {
        Value::Array(rows) => rows
            .iter()
            .map(|r| match r {
                Value::Array(r) => r.iter().map(item).collect::<Result<Vec<_>, _>>().map(Value::Array),
                _ => Err("list_type"),
            })
            .collect::<Result<Vec<_>, _>>()
            .map(Value::Array),
        Value::Object(m) => m
            .iter()
            .map(|(k, x)| item(x).map(|x| (k.clone(), x)))
            .collect::<Result<Map<_, _>, _>>()
            .map(Value::Object),
        _ => Err("list_type"),
    }
}

/// `IngestRequest`.
fn request(v: &Value) -> Result<Value, E> {
    let mut o = as_model(v);
    for key in ["api_target", "fragment", "method", "protocol", "url"] {
        if let Some(s) = nested_str(&o, key)? {
            o.insert(key.into(), Value::String(s));
        }
    }
    if let Some(n) = nested_int(&o, "body_size")? {
        o.insert("body_size".into(), Value::from(n));
    }
    if !matches!(o.get("env"), None | Some(Value::Null) | Some(Value::Object(_))) {
        return Err("dict_type");
    }
    match o.get("cookies").cloned() {
        None | Some(Value::Null) | Some(Value::String(_)) => {}
        Some(c) => {
            o.insert("cookies".into(), str_rows_or_dict(&c)?);
        }
    }
    if let Some(h) = o.get("headers").filter(|h| !h.is_null()) {
        // Formato de PHP: {"K": ["v"]} -> {"K": "v"}.
        let h = match h {
            Value::Object(m) => Value::Object(
                m.iter()
                    .map(|(k, v)| {
                        (
                            k.clone(),
                            v.as_array()
                                .map_or(v.clone(), |a| a.first().cloned().unwrap_or(Value::Null)),
                        )
                    })
                    .collect(),
            ),
            other => other.clone(),
        };
        let h = key_value_format(&h)?;
        o.insert("headers".into(), prefer_list_key_value(&h));
    }
    match o.get("query_string").cloned() {
        None | Some(Value::Null) => {}
        Some(q @ Value::String(_)) => {
            o.insert("query_string".into(), prefer_list_key_value(&q));
        }
        Some(Value::Object(m)) => {
            let mut fixed = Map::new();
            for (k, x) in m {
                let x = match x {
                    Value::Null | Value::Object(_) => x,
                    other => Value::String(lax_str(&other).ok_or("string_type")?),
                };
                fixed.insert(k, x);
            }
            o.insert("query_string".into(), prefer_list_key_value(&Value::Object(fixed)));
        }
        Some(q) => {
            let rows = str_rows_or_dict(&q)?;
            o.insert("query_string".into(), prefer_list_key_value(&rows));
        }
    }
    Ok(Value::Object(o))
}

/// `prefer_list_key_value`: texto (se parsea como query string), dict o lista pasan a una lista de pares ordenada, sin
/// la entrada `["Cookie", ""]`.
fn prefer_list_key_value(v: &Value) -> Value {
    let result: Option<Vec<Vec<Value>>> = match v {
        Value::String(s) if !s.is_empty() => Some(
            parse_qs(s)
                .into_iter()
                .map(|(k, val)| vec![Value::String(k), Value::String(val)])
                .collect(),
        ),
        Value::Object(m) => Some(
            m.iter()
                .map(|(k, x)| vec![Value::String(k.clone()), x.clone()])
                .collect(),
        ),
        Value::Array(rows) => Some(
            rows.iter()
                .filter_map(Value::as_array)
                .filter(|r| r.len() >= 2)
                .map(|r| r[..2].to_vec())
                .collect(),
        ),
        _ => None,
    };
    match result {
        None => Value::Null,
        Some(rows) if rows.is_empty() => Value::Array(vec![]),
        Some(mut rows) => {
            rows.retain(|r| !(r[0] == "Cookie" && r[1] == ""));
            rows.sort_by(|a, b| py_cmp(&a[0], &b[0]).then_with(|| py_cmp(&a[1], &b[1])));
            Value::Array(rows.into_iter().map(Value::Array).collect())
        }
    }
}

/// Orden de Python entre textos (por punto de código, igual que por bytes en UTF-8); null queda primero.
fn py_cmp(a: &Value, b: &Value) -> std::cmp::Ordering {
    match (a.as_str(), b.as_str()) {
        (Some(x), Some(y)) => x.cmp(y),
        (None, Some(_)) => std::cmp::Ordering::Less,
        (Some(_), None) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    }
}

/// `urllib.parse.parse_qs` con sus valores por defecto, aplanado: agrupa por clave en orden de aparición.
fn parse_qs(s: &str) -> Vec<(String, String)> {
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    for (k, v) in py::parse_qsl(s, false) {
        match groups.iter_mut().find(|(g, _)| *g == k) {
            Some((_, vals)) => vals.push(v),
            None => groups.push((k, vec![v])),
        }
    }
    groups
        .into_iter()
        .flat_map(|(k, vals)| vals.into_iter().map(move |v| (k.clone(), v)))
        .collect()
}

/// `EventUser`. Los números en `id`, `username`, `email` e `ip_address` pasan a texto.
fn user(v: &Value) -> Result<Value, E> {
    let mut o = as_model(v);
    for key in ["id", "username", "email", "ip_address"] {
        if let Some(s) = nested_str(&o, key)? {
            o.insert(key.into(), Value::String(s));
        }
    }
    if !matches!(o.get("data"), None | Some(Value::Null) | Some(Value::Object(_))) {
        return Err("dict_type");
    }
    match o.get("geo") {
        None | Some(Value::Null) => {}
        Some(g) => {
            let mut g = as_model(g);
            for key in ["city", "country_code", "region", "subdivision"] {
                if let Some(s) = nested_str(&g, key)? {
                    g.insert(key.into(), Value::String(s));
                }
            }
            o.insert("geo".into(), Value::Object(g));
        }
    }
    Ok(Value::Object(o))
}

/// Tipos de contexto que GlitchTip conoce (`type_strings` de `apps/shared/schema/contexts.py`).
pub const CONTEXT_TYPES: [&str; 12] = [
    "device",
    "os",
    "runtime",
    "app",
    "browser",
    "gpu",
    "state",
    "culture",
    "cloud_resource",
    "trace",
    "replay",
    "response",
];

/// Tipo de un campo de contexto en validación estricta de pydantic.
#[derive(Clone, Copy)]
enum K {
    Str,
    Int,
    Float,
    Bool,
    Dict,
    DictOrList,
}

/// Campos de cada esquema de contexto (`apps/shared/schema/contexts.py`); `true` = obligatorio.
fn context_schema(ty: &str) -> Option<&'static [(&'static str, K, bool)]> {
    use K::*;
    Some(match ty {
        "device" => &[
            ("name", Str, false),
            ("family", Str, false),
            ("model", Str, false),
            ("model_id", Str, false),
            ("arch", Str, false),
            ("battery_level", Float, false),
            ("orientation", Str, false),
            ("manufacturer", Str, false),
            ("brand", Str, false),
            ("screen_resolution", Str, false),
            ("screen_height_pixels", Int, false),
            ("screen_width_pixels", Int, false),
            ("screen_density", Float, false),
            ("screen_dpi", Float, false),
            ("online", Bool, false),
            ("charging", Bool, false),
            ("low_memory", Bool, false),
            ("simulator", Bool, false),
            ("memory_size", Int, false),
            ("free_memory", Int, false),
            ("usable_memory", Int, false),
            ("storage_size", Int, false),
            ("free_storage", Int, false),
            ("external_storage_size", Int, false),
            ("external_free_storage", Int, false),
            ("boot_time", Str, false),
            ("timezone", Str, false),
            ("language", Str, false),
            ("processor_count", Int, false),
            ("cpu_description", Str, false),
            ("processor_frequency", Float, false),
            ("device_type", Str, false),
            ("battery_status", Str, false),
            ("device_unique_identifier", Str, false),
            ("supports_vibration", Bool, false),
            ("supports_accelerometer", Bool, false),
            ("supports_gyroscope", Bool, false),
            ("supports_audio", Bool, false),
            ("supports_location_service", Bool, false),
        ],
        "os" => &[
            ("name", Str, true),
            ("version", Str, false),
            ("build", Str, false),
            ("kernel_version", Str, false),
            ("rooted", Bool, false),
            ("theme", Str, false),
            ("raw_description", Str, false),
        ],
        "runtime" => &[
            ("name", Str, false),
            ("version", Str, false),
            ("raw_description", Str, false),
        ],
        "app" => &[
            ("app_start_time", Str, false),
            ("device_app_hash", Str, false),
            ("build_type", Str, false),
            ("app_identifier", Str, false),
            ("app_name", Str, false),
            ("app_version", Str, false),
            ("app_build", Str, false),
            ("app_memory", Int, false),
            ("in_foreground", Bool, false),
        ],
        "browser" => &[("name", Str, true), ("version", Str, false)],
        "gpu" => &[
            ("name", Str, true),
            ("version", Str, false),
            ("id", Str, false),
            ("vendor_id", Str, false),
            ("vendor_name", Str, false),
            ("memory_size", Int, false),
            ("api_type", Str, false),
            ("multi_threaded_rendering", Bool, false),
            ("npot_support", Str, false),
            ("max_texture_size", Int, false),
            ("graphics_shader_level", Str, false),
            ("supports_draw_call_instancing", Bool, false),
            ("supports_ray_tracing", Bool, false),
            ("supports_compute_shaders", Bool, false),
            ("supports_geometry_shaders", Bool, false),
        ],
        "state" => &[("state", Dict, true)],
        "culture" => &[
            ("calendar", Str, false),
            ("display_name", Str, false),
            ("locale", Str, false),
            ("is_24_hour_format", Bool, false),
            ("timezone", Str, false),
        ],
        "cloud_resource" => &[("cloud", Dict, true), ("host", Dict, true)],
        "trace" => &[
            ("trace_id", Str, true),
            ("span_id", Str, true),
            ("parent_span_id", Str, false),
            ("op", Str, false),
            ("status", Str, false),
            ("exclusive_time", Float, false),
            ("client_sample_rate", Float, false),
            ("tags", DictOrList, false),
            ("dynamic_sampling_context", Dict, false),
            ("origin", Str, false),
        ],
        "replay" => &[("replay_id", Str, true)],
        "response" => &[("status_code", Int, true)],
        _ => return None,
    })
}

/// Un contexto validado contra su esquema en modo estricto, como lo deja `.dict(exclude_none=True)`. `None` si no
/// valida: entonces la unión `ContextsUnion | Any` se queda con el valor crudo.
pub fn strict_context(v: &Map<String, Value>) -> Option<Value> {
    let ty = v.get("type")?.as_str()?;
    let schema = context_schema(ty)?;
    let mut out = Map::new();
    out.insert("type".into(), Value::String(ty.into()));
    for (name, kind, required) in schema {
        let x = match v.get(*name) {
            None if *required => return None,
            None | Some(Value::Null) => continue,
            Some(x) => x,
        };
        let ok = match kind {
            K::Str => x.is_string(),
            K::Int => x.is_i64() || x.is_u64(),
            K::Float => x.is_number(),
            K::Bool => x.is_boolean(),
            K::Dict => x.is_object(),
            K::DictOrList => x.is_object() || x.is_array(),
        };
        if !ok {
            return None;
        }
        let x = match kind {
            K::Float => serde_json::Number::from_f64(x.as_f64()?).map(Value::Number)?,
            _ => x.clone(),
        };
        out.insert((*name).into(), x);
    }
    Some(Value::Object(out))
}

/// `Contexts`: un objeto; si todos sus valores son objetos, los de nombre conocido sin `type` lo reciben
/// (`default_types`). Cada contexto que valida en modo estricto contra su esquema queda recortado a él (sin campos
/// desconocidos ni nulos); los demás se guardan tal cual. Un `contexts` que no es objeto hace fallar `default_types`
/// con una excepción que no es de validación: GlitchTip descarta el evento.
fn contexts(v: &Value) -> R<Value> {
    let Some(mut o) = v.as_object().cloned() else {
        return Err(Rejected("contexts"));
    };
    if o.values().all(Value::is_object) {
        for (key, value) in o.iter_mut() {
            if let Value::Object(ctx) = value
                && CONTEXT_TYPES.contains(&key.as_str())
                && !ctx.contains_key("type")
            {
                ctx.insert("type".into(), Value::String(key.clone()));
            }
        }
    }
    for value in o.values_mut() {
        if let Some(fixed) = value.as_object().and_then(strict_context) {
            *value = fixed;
        }
    }
    Ok(Value::Object(o))
}

/// `hydrate_stacktrace` (`process_event.py:561`): una excepción sin stacktrace toma el del hilo con el mismo id
/// (`str(t.id) == str(exception.thread_id)`) o, si no hay, el del primer hilo `current`.
fn hydrate_stacktrace(o: &mut Map<String, Value>) {
    let Some(threads) = o
        .get("threads")
        .and_then(|t| t.get("values"))
        .and_then(Value::as_array)
        .filter(|t| !t.is_empty())
        .cloned()
    else {
        return;
    };
    let Some(Value::Array(values)) = o.get_mut("exception").and_then(|e| e.get_mut("values")) else {
        return;
    };
    let py_str = |v: Option<&Value>| match v {
        None | Some(Value::Null) => "None".to_string(),
        Some(v) => py::str_of(v),
    };
    for exc in values.iter_mut() {
        if exc.get("stacktrace").is_some_and(|s| !s.is_null()) {
            continue;
        }
        let mut found = None;
        if let Some(tid) = exc.get("thread_id").filter(|t| !t.is_null()) {
            let tid = py_str(Some(tid));
            found = threads.iter().find(|t| py_str(t.get("id")) == tid);
        }
        if found.is_none() {
            found = threads.iter().find(|t| t.get("current").is_some_and(py::truthy));
        }
        if let Some(st) = found.and_then(|t| t.get("stacktrace")).filter(|s| !s.is_null())
            && let Some(e) = exc.as_object_mut()
        {
            e.insert("stacktrace".into(), st.clone());
        }
    }
}

/// Normaliza un evento de error o mensaje. `Err` si GlitchTip lo descartaría.
pub fn normalize(raw: &Value) -> Result<Value, Rejected> {
    let Some(src) = raw.as_object() else {
        return Err(Rejected("event"));
    };
    let mut o = src.clone();
    // `stacktrace` de primer nivel no está en el esquema de GlitchTip: se pierde y no cuenta para el culprit.
    o.remove("stacktrace");
    match src.get("event_id") {
        None | Some(Value::Null) => {}
        Some(Value::String(s)) => {
            let id = crate::header::parse_uuid(s).ok_or(Rejected("event_id"))?;
            o.insert("event_id".into(), Value::String(id));
        }
        Some(_) => return Err(Rejected("event_id")),
    }
    for key in ["platform", "logger", "server_name", "release", "dist", "environment"] {
        if let Some(v) = opt_str_field(src, key)? {
            o.insert(key.into(), v);
        }
    }
    // `level: str | None = "error"`.
    let level = match src.get("level") {
        None => Value::String("error".into()),
        Some(Value::Null) => Value::Null,
        Some(v) => Value::String(lax_str(v).ok_or(Rejected("level"))?),
    };
    o.insert("level".into(), level);
    // `transaction` acepta el alias `culprit`; gana el primero presente.
    let transaction = match src.get("transaction").or_else(|| src.get("culprit")) {
        None | Some(Value::Null) => Value::Null,
        Some(v) => Value::String(lax_str(v).ok_or(Rejected("transaction"))?),
    };
    o.remove("culprit");
    o.insert("transaction".into(), transaction);
    if let Some(t) = src.get("tags").filter(|t| !t.is_null()) {
        let kv = key_value_format(t).map_err(|_| Rejected("tags"))?;
        let dict = match kv {
            Value::Array(rows) => {
                let mut m = Map::new();
                for row in rows {
                    let r = row.as_array().cloned().unwrap_or_default();
                    // `{key: value for key, value in v}`: cada fila debe tener exactamente dos elementos.
                    let [k, v] = r.as_slice() else {
                        return Err(Rejected("tags"));
                    };
                    if let Value::String(k) = k {
                        m.insert(k.clone(), v.clone());
                    }
                }
                Value::Object(m)
            }
            other => other,
        };
        o.insert("tags".into(), dict);
    }
    match src.get("modules") {
        None | Some(Value::Null) => {}
        Some(Value::Object(m)) if m.values().all(|v| v.is_null() || lax_str(v).is_some()) => {}
        Some(_) => return Err(Rejected("modules")),
    }
    for key in ["extra"] {
        if !matches!(src.get(key), None | Some(Value::Null) | Some(Value::Object(_))) {
            return Err(Rejected("extra"));
        }
    }
    if !matches!(src.get("errors"), None | Some(Value::Null) | Some(Value::Array(_))) {
        return Err(Rejected("errors"));
    }
    match src.get("fingerprint") {
        None | Some(Value::Null) => {}
        Some(Value::Array(parts)) => {
            let parts = parts.iter().map(|p| Value::String(py::str_of(p))).collect();
            o.insert("fingerprint".into(), Value::Array(parts));
        }
        Some(_) => return Err(Rejected("fingerprint")),
    }
    match src.get("message") {
        None | Some(Value::Null) => {}
        Some(Value::String(_)) => {}
        Some(Value::Number(n)) => {
            o.insert("message".into(), Value::String(py::number_str(n)));
        }
        Some(m @ Value::Object(_)) => {
            o.insert("message".into(), event_message(m)?);
        }
        Some(_) => return Err(Rejected("message")),
    }
    if let Some(l) = src.get("logentry").filter(|l| !l.is_null()) {
        o.insert("logentry".into(), event_message(l)?);
    }
    if let Some(t) = src.get("template").filter(|t| !t.is_null()) {
        let t = as_model(t);
        if nested_int(&t, "lineno").ok().flatten().is_none() {
            return Err(Rejected("template"));
        }
    }
    // Campos protegidos (`report_error_on_fail`): si no validan quedan en null y se anota el error en `errors`, en el
    // orden de los campos del esquema.
    let mut errors: Vec<Value> = Vec::new();
    let mut protect = |o: &mut Map<String, Value>, key: &str, f: fn(&Value) -> Result<Value, E>| {
        if let Some(v) = src.get(key).filter(|v| !v.is_null()) {
            let fixed = f(v).unwrap_or_else(|t| {
                // El error guarda el valor ya pasado por los validadores `mode="before"` (`normalize_values_format`).
                let seen = if matches!(key, "exception" | "breadcrumbs") {
                    values_format(v)
                } else {
                    v.clone()
                };
                errors.push(serde_json::json!({"type": t, "name": key, "value": seen}));
                Value::Null
            });
            o.insert(key.into(), fixed);
        }
    };
    protect(&mut o, "timestamp", |v| match v {
        Value::Object(_) => Ok(v.clone()),
        Value::String(_) | Value::Number(_) if crate::header::datetime_micros(v).is_some() => Ok(v.clone()),
        Value::String(_) => Err("datetime_from_date_parsing"),
        Value::Number(_) => Err("datetime_parsing"),
        _ => Err("datetime_type"),
    });
    protect(&mut o, "exception", exception);
    protect(&mut o, "threads", threads);
    hydrate_stacktrace(&mut o);
    protect(&mut o, "breadcrumbs", breadcrumbs);
    protect(&mut o, "sdk", sdk);
    protect(&mut o, "request", request);
    if let Some(c) = src.get("contexts").filter(|c| !c.is_null()) {
        o.insert("contexts".into(), contexts(c)?);
    }
    protect(&mut o, "user", user);
    if !errors.is_empty() {
        let mut all = src.get("errors").and_then(Value::as_array).cloned().unwrap_or_default();
        all.extend(errors);
        o.insert("errors".into(), Value::Array(all));
    }
    Ok(Value::Object(o))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn tags_as_list_of_objects_reject_the_event() {
        assert_eq!(
            normalize(&json!({"tags": [{"key": "a", "value": "b"}]})),
            Err(Rejected("tags"))
        );
        assert_eq!(normalize(&json!({"tags": [["a", "b", "c"]]})), Err(Rejected("tags")));
        let ok = normalize(&json!({"tags": [["a", 1], [null, "x"]]})).unwrap();
        assert_eq!(ok["tags"], json!({"a": "1"}));
    }

    #[test]
    fn invalid_exception_becomes_null_not_rejection() {
        let ev = normalize(&json!({"exception": {"type": "Bare"}})).unwrap();
        assert_eq!(ev["exception"], Value::Null);
        let ev = normalize(&json!({"exception": [{"type": true, "value": "x"}]})).unwrap();
        assert_eq!(ev["exception"], Value::Null);
    }

    #[test]
    fn frames_get_abs_path_and_url_filenames_become_paths() {
        let ev = normalize(&json!({"exception": [{"type": "E", "stacktrace": {"frames": [
            {"filename": "https://cdn.example.com/a/b.js?v=1", "function": "f"}
        ]}}]}))
        .unwrap();
        let f = &ev["exception"]["values"][0]["stacktrace"]["frames"][0];
        assert_eq!(f["filename"], "/a/b.js");
        assert_eq!(f["abs_path"], "https://cdn.example.com/a/b.js?v=1");
    }

    #[test]
    fn user_and_contexts_like_glitchtip() {
        let ev = normalize(
            &json!({"user": {"id": 42, "email": "a@b.c"}, "contexts": {"browser": {"name": "X"}, "os": {"name": "Y"}}}),
        )
        .unwrap();
        assert_eq!(ev["user"]["id"], "42");
        assert_eq!(ev["contexts"]["browser"]["type"], "browser");
        let ev = normalize(&json!({"user": {"id": true}, "contexts": {"browser": {"name": "X"}, "extra": "texto"}}))
            .unwrap();
        assert_eq!(ev["user"], Value::Null);
        assert_eq!(ev["contexts"]["browser"].get("type"), None);
    }

    #[test]
    fn exception_without_stacktrace_takes_the_thread_one() {
        let st = json!({"frames": [{"function": "hilo"}]});
        let ev = normalize(&json!({
            "exception": [{"type": "A", "thread_id": 2}, {"type": "B"}, {"type": "C", "stacktrace": {"frames": []}}],
            "threads": {"values": [{"id": 1, "current": true, "stacktrace": {"frames": [{"function": "actual"}]}},
                                   {"id": "2", "stacktrace": st}]}
        }))
        .unwrap();
        let values = &ev["exception"]["values"];
        assert_eq!(values[0]["stacktrace"]["frames"][0]["function"], "hilo");
        assert_eq!(values[1]["stacktrace"]["frames"][0]["function"], "actual");
        assert_eq!(values[2]["stacktrace"]["frames"], json!([]));
    }

    #[test]
    fn message_params_are_interpolated() {
        let ev = normalize(&json!({"logentry": {"message": "%s tiene %s", "params": ["ana", "3"]}})).unwrap();
        assert_eq!(ev["logentry"]["formatted"], "ana tiene 3");
        assert!(normalize(&json!({"logentry": {"message": "{falta}", "params": {}}})).is_err());
    }
}
