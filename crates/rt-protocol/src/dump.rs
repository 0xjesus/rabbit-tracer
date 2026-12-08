//! `data` del evento como lo guarda GlitchTip 6.2.6: `event.model_dump(mode="json", include={...},
//! exclude_none=True, exclude_defaults=True)` (`apps/event_ingest/process_event.py:920-937`). Recibe el evento ya
//! pasado por [`crate::event::normalize`] (validado y con los tipos corregidos) y deja solo los campos de cada esquema,
//! sin los nulos de los modelos ni los valores por omisión. Los diccionarios libres (`extra`, `data`, `vars`, `meta`,
//! `env`, ...) se copian tal cual, con sus nulos: pydantic no los toca.

use serde_json::{Map, Value};

use crate::py;

const FRAME: &[&str] = &[
    "filename",
    "function",
    "raw_function",
    "function_id",
    "symbol",
    "module",
    "lineno",
    "colno",
    "abs_path",
    "context_line",
    "pre_context",
    "post_context",
    "source_link",
    "in_app",
    "stack_start",
    "lock",
    "vars",
    "instruction_addr",
    "addr_mode",
    "symbol_addr",
    "image_addr",
    "package",
    "platform",
];
const LOCK: &[&str] = &["type", "address", "package_name", "class_name", "thread_id"];
const MECHANISM: &[&str] = &[
    "type",
    "description",
    "help_link",
    "handled",
    "synthetic",
    "is_exception_group",
    "parent_id",
    "source",
    "meta",
    "data",
];
const REQUEST: &[&str] = &[
    "api_target",
    "body_size",
    "cookies",
    "data",
    "env",
    "fragment",
    "method",
    "protocol",
    "url",
    "headers",
    "query_string",
];
const USER: &[&str] = &["id", "username", "email", "ip_address", "data"];
const GEO: &[&str] = &["city", "country_code", "region", "subdivision"];

/// Copia de `fields` los que existen y no son null.
fn pick(v: &Value, fields: &[&str]) -> Map<String, Value> {
    let mut out = Map::new();
    if let Some(o) = v.as_object() {
        for f in fields {
            if let Some(x) = o.get(*f).filter(|x| !x.is_null()) {
                out.insert((*f).to_string(), x.clone());
            }
        }
    }
    out
}

fn stacktrace(v: &Value) -> Option<Value> {
    let o = v.as_object()?;
    let mut out = Map::new();
    let frames = o.get("frames")?.as_array()?;
    let frames = frames
        .iter()
        .map(|f| {
            let mut m = pick(f, FRAME);
            if let Some(l) = m.get("lock").cloned() {
                m.insert("lock".into(), Value::Object(pick(&l, LOCK)));
            }
            Value::Object(m)
        })
        .collect();
    out.insert("frames".into(), Value::Array(frames));
    if let Some(r) = o.get("registers").filter(|r| !r.is_null()) {
        out.insert("registers".into(), r.clone());
    }
    Some(Value::Object(out))
}

fn with_stacktraces(mut m: Map<String, Value>, src: &Value) -> Map<String, Value> {
    for key in ["stacktrace", "raw_stacktrace"] {
        m.remove(key);
        if let Some(st) = src.get(key).and_then(stacktrace) {
            m.insert(key.into(), st);
        }
    }
    m
}

/// El tipo de evento ya se decidió; al volver a validarse en la tarea, `{"values": []}` pasa a None
/// (`normalize_values_format`) y no se guarda.
fn exception(v: &Value) -> Option<Value> {
    let values = v.get("values")?.as_array().filter(|v| !v.is_empty())?;
    let values: Vec<Value> = values
        .iter()
        .map(|e| {
            let mut m = pick(e, &["type", "value", "module", "thread_id", "mechanism"]);
            if let Some(mech) = m.get("mechanism").cloned() {
                m.insert("mechanism".into(), Value::Object(pick(&mech, MECHANISM)));
            }
            Value::Object(with_stacktraces(m, e))
        })
        .collect();
    Some(serde_json::json!({ "values": values }))
}

fn threads(v: &Value) -> Option<Value> {
    let values = v.get("values")?.as_array()?;
    let values: Vec<Value> = values
        .iter()
        .map(|t| Value::Object(with_stacktraces(pick(t, &["id", "current", "crashed", "name"]), t)))
        .collect();
    Some(serde_json::json!({ "values": values }))
}

fn breadcrumbs(v: &Value) -> Option<Value> {
    let values = v.get("values")?.as_array()?;
    let values: Vec<Value> = values
        .iter()
        .map(|b| {
            let mut m = pick(b, &["type", "category", "message", "data", "level", "timestamp"]);
            // `exclude_defaults`: `type="default"` y `level="info"` no se guardan.
            if m.get("type").and_then(Value::as_str) == Some("default") {
                m.remove("type");
            }
            if m.get("level").and_then(Value::as_str) == Some("info") {
                m.remove("level");
            }
            Value::Object(m)
        })
        .collect();
    Some(serde_json::json!({ "values": values }))
}

fn sdk(v: &Value) -> Value {
    let mut m = pick(v, &["integrations", "name", "packages", "version"]);
    if let Some(Value::Array(p)) = m.get("packages").cloned() {
        let p = p.iter().map(|x| Value::Object(pick(x, &["name", "version"]))).collect();
        m.insert("packages".into(), Value::Array(p));
    }
    Value::Object(m)
}

fn user(v: &Value) -> Value {
    let mut m = pick(v, USER);
    if let Some(g) = v.get("geo").filter(|g| !g.is_null()) {
        m.insert("geo".into(), Value::Object(pick(g, GEO)));
    }
    Value::Object(m)
}

/// Los campos de `data` que salen del esquema del evento (sin `metadata`, `logentry`, `message`, `contexts` ni
/// `csp`, que `process_event` agrega aparte).
pub fn event_data(ev: &Value) -> Map<String, Value> {
    let mut out = Map::new();
    let get = |k: &str| ev.get(k).filter(|v| !v.is_null());
    for key in ["platform", "environment"] {
        if let Some(v) = get(key) {
            out.insert(key.into(), v.clone());
        }
    }
    if let Some(Value::Object(m)) = get("modules") {
        let m = m
            .iter()
            .map(|(k, v)| {
                (
                    k.clone(),
                    if v.is_number() {
                        Value::String(py::str_of(v))
                    } else {
                        v.clone()
                    },
                )
            })
            .collect();
        out.insert("modules".into(), Value::Object(m));
    }
    for key in ["extra", "errors"] {
        if let Some(v) = get(key) {
            out.insert(key.into(), v.clone());
        }
    }
    if let Some(v) = get("sdk") {
        out.insert("sdk".into(), sdk(v));
    }
    if let Some(v) = get("request") {
        out.insert("request".into(), Value::Object(pick(v, REQUEST)));
    }
    if let Some(v) = get("user") {
        out.insert("user".into(), user(v));
    }
    for (key, f) in [
        ("exception", exception as fn(&Value) -> Option<Value>),
        ("threads", threads),
        ("breadcrumbs", breadcrumbs),
    ] {
        if let Some(x) = get(key).and_then(f) {
            out.insert(key.into(), x);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::normalize;
    use serde_json::json;

    fn data(ev: Value) -> Value {
        Value::Object(event_data(&normalize(&ev).unwrap()))
    }

    // Casos comprobados contra el pydantic de GlitchTip 6.2.6 (compat/diff, 7-dic-2026).
    #[test]
    fn free_dicts_keep_nulls_and_modules_become_text() {
        assert_eq!(
            data(json!({"extra": {"a": null, "b": {"c": null}}, "modules": {"x": null, "y": 1}})),
            json!({"modules": {"x": null, "y": "1"}, "extra": {"a": null, "b": {"c": null}}})
        );
    }

    #[test]
    fn breadcrumbs_drop_defaults_and_keep_the_time_zone() {
        let ts = [
            json!("2026-12-02T09:15:00+00:00"),
            json!("2026-12-02T09:15:00+02:00"),
            json!("2026-12-02T09:15:00"),
            json!("2026-12-02"),
            json!(1764666900.25),
            json!("1764666900"),
            json!("1764666900123"),
            json!(1764666900.1234567),
        ];
        let crumbs: Vec<Value> = ts
            .iter()
            .map(|t| json!({"timestamp": t, "level": "bogus", "type": "default"}))
            .collect();
        let got = data(json!({"breadcrumbs": crumbs}));
        let want: Vec<Value> = [
            "2026-12-02T09:15:00Z",
            "2026-12-02T09:15:00+02:00",
            "2026-12-02T09:15:00",
            "2026-12-02T00:00:00",
            "2025-12-02T09:15:00.250000Z",
            "2025-12-02T09:15:00Z",
            "2025-12-02T09:15:00.123000Z",
            "2025-12-02T09:15:00.123457Z",
        ]
        .iter()
        .map(|t| json!({"timestamp": t}))
        .collect();
        assert_eq!(got, json!({"breadcrumbs": {"values": want}}));
        assert_eq!(
            data(json!({"breadcrumbs": ["x", {"type": null, "level": null}]})),
            json!({"breadcrumbs": {"values": [{}, {}]}})
        );
    }

    #[test]
    fn protected_fields_record_pydantic_errors() {
        for (ev, ty, name) in [
            (json!({"sdk": {"name": "x"}}), "missing", "sdk"),
            (json!({"sdk": "abc"}), "missing", "sdk"),
            (json!({"user": {"id": true}}), "string_type", "user"),
            (json!({"request": {"body_size": "abc"}}), "int_parsing", "request"),
            (json!({"request": {"env": 3}}), "dict_type", "request"),
            (json!({"breadcrumbs": {"values": "x"}}), "list_type", "breadcrumbs"),
            (
                json!({"breadcrumbs": [{"timestamp": true}]}),
                "datetime_type",
                "breadcrumbs",
            ),
            (
                json!({"breadcrumbs": [{"timestamp": "ayer"}]}),
                "datetime_from_date_parsing",
                "breadcrumbs",
            ),
            (
                json!({"threads": {"values": [{"current": "x"}]}}),
                "bool_parsing",
                "threads",
            ),
            (json!({"threads": {"values": [{"id": [1]}]}}), "int_type", "threads"),
            (json!({"exception": "abc"}), "missing", "exception"),
            (json!({"exception": {"values": "x"}}), "list_type", "exception"),
            (json!({"exception": [{"type": true}]}), "string_type", "exception"),
            (json!({"timestamp": "ayer"}), "datetime_from_date_parsing", "timestamp"),
        ] {
            let value = ev.as_object().unwrap().values().next().unwrap().clone();
            let value = if name == "exception" || name == "breadcrumbs" {
                match value {
                    Value::Array(a) => json!({"values": a}),
                    other => other,
                }
            } else {
                value
            };
            assert_eq!(
                data(ev.clone()),
                json!({"errors": [{"type": ty, "name": name, "value": value}]}),
                "{ev}"
            );
        }
        assert_eq!(
            data(json!({"errors": [{"type": "x", "value": null}, null, 3]}))["errors"],
            json!([{"type": "x", "value": null}, null, 3])
        );
    }

    #[test]
    fn exception_left_without_values_is_not_stored() {
        assert_eq!(data(json!({"exception": [{"module": "m"}]})), json!({}));
    }

    #[test]
    fn non_object_models_become_empty() {
        assert_eq!(data(json!({"user": "abc"})), json!({"user": {}}));
        assert_eq!(data(json!({"user": {"geo": "x"}})), json!({"user": {"geo": {}}}));
        assert_eq!(data(json!({"request": "abc"})), json!({"request": {}}));
        assert_eq!(
            data(json!({"threads": {"values": ["x"]}})),
            json!({"threads": {"values": [{}]}})
        );
    }

    #[test]
    fn request_headers_and_query_strings_become_sorted_pairs() {
        assert_eq!(
            data(
                json!({"request": {"headers": {"b": "2", "a": 1, "Cookie": ""}, "query_string": "x=1&y=2&x=0",
                                    "inferred_content_type": "z", "data": null}})
            ),
            json!({"request": {"headers": [["a", "1"], ["b", "2"]], "query_string": [["x", "0"], ["x", "1"], ["y", "2"]]}})
        );
        assert_eq!(
            data(json!({"request": {"query_string": {"a": {"b": 1}, "c": null}}})),
            json!({"request": {"query_string": [["a", {"b": 1}], ["c", null]]}})
        );
        assert_eq!(
            data(json!({"request": {"query_string": [["a"], ["b", "c", "d"]]}})),
            json!({"request": {"query_string": [["b", "c"]]}})
        );
        assert_eq!(data(json!({"request": {"query_string": ""}})), json!({"request": {}}));
        assert_eq!(
            data(json!({"request": {"headers": []}})),
            json!({"request": {"headers": []}})
        );
    }

    #[test]
    fn frames_with_null_vars_lose_the_stacktrace() {
        assert_eq!(
            data(
                json!({"exception": [{"type": "E", "stacktrace": {"frames": [{"in_app": null, "vars": {"a": null}, "lineno": "3"}]}}]})
            ),
            json!({"exception": {"values": [{"type": "E"}]}})
        );
    }

    #[test]
    fn contexts_are_trimmed_only_when_strictly_valid() {
        let ev = normalize(&json!({"contexts": {
            "app": {"free_memory": 5, "app_memory": "7"}, "device": {"battery_level": 100, "x": 1},
            "os": {"version": 1}, "browser": {"name": 2, "version": 3.5}, "foo": {"type": "os", "name": "N"},
            "bar": {"type": "zzz"}, "trace": {"trace_id": "a"}, "runtime": {"name": null, "version": "1"},
            "app2": {"type": "app", "app_memory": 7, "free_memory": 5}
        }}))
        .unwrap();
        assert_eq!(
            ev["contexts"],
            json!({"app": {"free_memory": 5, "app_memory": "7", "type": "app"}, "device": {"type": "device", "battery_level": 100.0},
                   "os": {"version": 1, "type": "os"}, "browser": {"name": 2, "version": 3.5, "type": "browser"},
                   "foo": {"type": "os", "name": "N"}, "bar": {"type": "zzz"}, "trace": {"trace_id": "a", "type": "trace"},
                   "runtime": {"type": "runtime", "version": "1"}, "app2": {"type": "app", "app_memory": 7}})
        );
        let ev = normalize(&json!({"contexts": {"app": {"in_foreground": "x"}, "k": "texto"}})).unwrap();
        assert_eq!(ev["contexts"], json!({"app": {"in_foreground": "x"}, "k": "texto"}));
        assert!(normalize(&json!({"contexts": "x"})).is_err());
    }
}
