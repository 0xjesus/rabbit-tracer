//! `data` guardado: lo que prepara rabbit-tracer contra lo que guardó GlitchTip 6.2.6 para los mismos eventos
//! (`compat/diff/grouping-glitchtip-6.2.6.json`, campo `expected.data`). GlitchTip guarda
//! `model_dump(mode="json", exclude_none=True, exclude_defaults=True)` de su esquema más metadata, logentry,
//! message y contexts (`apps/event_ingest/process_event.py:920-990`). La comparación no mira el orden de las claves:
//! las dos bases guardan `jsonb`, que lo reordena igual.

use std::io::Read;

use chrono::DateTime;
use rt_server::process::{Incoming, Kind, prepare};
use serde_json::Value;
use uuid::Uuid;

fn golden() -> Value {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../compat/diff/grouping-glitchtip-6.2.6.json"
    );
    let mut s = String::new();
    std::fs::File::open(path).unwrap().read_to_string(&mut s).unwrap();
    serde_json::from_str(&s).unwrap()
}

/// Primera ruta donde difieren dos valores (sin mirar el orden de las claves).
fn first_diff(path: &str, a: &Value, b: &Value) -> Option<String> {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            for k in x.keys().chain(y.keys()) {
                let (va, vb) = (x.get(k).unwrap_or(&Value::Null), y.get(k).unwrap_or(&Value::Null));
                if !x.contains_key(k) || !y.contains_key(k) {
                    return Some(format!("{path}.{k}: rabbit={} glitchtip={}", trunc(va), trunc(vb)));
                }
                if let Some(d) = first_diff(&format!("{path}.{k}"), va, vb) {
                    return Some(d);
                }
            }
            None
        }
        (Value::Array(x), Value::Array(y)) if x.len() == y.len() => x
            .iter()
            .zip(y)
            .enumerate()
            .find_map(|(i, (va, vb))| first_diff(&format!("{path}[{i}]"), va, vb)),
        _ if a == b => None,
        _ => Some(format!("{path}: rabbit={} glitchtip={}", trunc(a), trunc(b))),
    }
}

fn trunc(v: &Value) -> String {
    let s = v.to_string();
    if s.len() > 160 {
        format!(
            "{}…",
            &s[..s.char_indices().nth(160).map(|(i, _)| i).unwrap_or(s.len())]
        )
    } else {
        s
    }
}

#[test]
fn stored_data_matches_glitchtip() {
    let g = golden();
    let mut failures = Vec::new();
    let mut checked = 0;
    for case in g["cases"].as_array().unwrap() {
        let expected = &case["expected"];
        if expected.is_null() {
            continue;
        }
        let want = &expected["data"];
        let mut input = case["input"].clone();
        let csp = input.get("csp-report").is_some();
        let payload = if csp { input["csp-report"].take() } else { input };
        let ip = want
            .pointer("/user/ip_address")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let incoming = Incoming {
            kind: if csp { Kind::Csp } else { Kind::Event },
            project_id: 1,
            organization_id: 1,
            received: DateTime::from_timestamp(1_796_605_323, 0).unwrap(),
            payload: serde_json::to_vec(&payload).unwrap(),
            event_id: Uuid::parse_str(expected["event_id"].as_str().unwrap()).unwrap(),
            client_ip: ip,
        };
        checked += 1;
        let got = match prepare(&incoming) {
            Ok(e) => e.data,
            Err(r) => {
                failures.push(format!("{}: rechazado ({})", case["name"], r.0));
                continue;
            }
        };
        if let Some(d) = first_diff("data", &got, want) {
            failures.push(format!("{}: {d}", case["name"]));
        }
    }
    assert!(checked > 200, "solo {checked} casos");
    if !failures.is_empty() {
        let mut by_path = std::collections::BTreeMap::<String, usize>::new();
        for f in &failures {
            let path = f
                .split(": ")
                .nth(1)
                .unwrap_or("")
                .split(':')
                .next()
                .unwrap_or("")
                .to_string();
            let key: String = path.split(['[', '.']).take(3).collect::<Vec<_>>().join(".");
            *by_path.entry(key).or_default() += 1;
        }
        panic!(
            "{} de {checked} casos con `data` distinto.\nPor ruta: {by_path:#?}\nPrimeros:\n{}",
            failures.len(),
            failures.iter().take(25).cloned().collect::<Vec<_>>().join("\n")
        );
    }
}
