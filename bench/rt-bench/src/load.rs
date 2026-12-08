//! Generador de peticiones reproducible para los perfiles de benchmark (PLAN, sección 7).
//!
//! El perfil `prodmix` imita el de GlitchTip (`benchmarks/bench_ingest_ab.py`, MIT): 55 % errores, 20 %
//! transacciones, 10 % logs, 15 % ítems ignorados; tamaños log-normales con mediana de 25 KB y cola hasta 2 MiB;
//! gzip a partir de 4 KiB. El perfil `small` imita el tráfico real de una API chica en producción: eventos de ~1 KB por `store`.

use crate::rng::SplitMix64;
use serde_json::{Value, json};

pub const GZIP_THRESHOLD: usize = 4096;
pub const SIZE_MIN: usize = 2 * 1024;
pub const SIZE_MAX: usize = 2 * 1024 * 1024;
pub const OVERSIZED_BODY: usize = 6 * 1024 * 1024;

/// A quién se le manda la carga.
#[derive(Clone, Debug)]
pub struct Target {
    pub project_id: u64,
    /// Llave pública, 32 hex.
    pub key: String,
    /// Reloj de las marcas de tiempo (segundos Unix). Es un dato y no una lectura del reloj para que la misma
    /// semilla dé exactamente las mismas peticiones.
    pub now: f64,
}

/// Qué representa la petición, para contar aceptados por categoría.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Error,
    Transaction,
    Log,
    Ignored,
    Junk,
    Oversized,
}

impl Kind {
    /// Cuenta como evento aceptado para la métrica "CPU por 10,000 eventos".
    pub fn is_event(self) -> bool {
        matches!(self, Kind::Error | Kind::Transaction | Kind::Log)
    }
}

#[derive(Clone, Debug)]
pub struct Req {
    pub kind: Kind,
    /// Ruta con query, relativa a la URL base.
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// 32 hex aleatorios.
pub fn event_id(rng: &mut SplitMix64) -> String {
    format!("{:016x}{:016x}", rng.next_u64(), rng.next_u64())
}

/// Texto pseudoaleatorio de exactamente `n` bytes ASCII, que gzip no colapsa del todo.
pub fn text(rng: &mut SplitMix64, n: usize) -> String {
    const WORDS: [&str; 32] = [
        "error", "request", "user", "timeout", "database", "query", "token", "invoice", "signal", "render", "cache",
        "retry", "upstream", "session", "payload", "parser", "worker", "queue", "batch", "socket", "header", "stream",
        "buffer", "index", "schema", "model", "agent", "prompt", "report", "client", "server", "handler",
    ];
    let mut s = String::with_capacity(n + 16);
    while s.len() < n {
        let w = WORDS[rng.below(WORDS.len() as u64) as usize];
        s.push_str(w);
        // Números en medio para que el texto no se repita en bloques y gzip no lo colapse.
        s.push_str(&format!("{} ", rng.below(100_000)));
    }
    s.truncate(n);
    s
}

/// Muestra log-normal con la mediana dada, recortada a [SIZE_MIN, SIZE_MAX].
pub fn lognormal_size(rng: &mut SplitMix64, median: f64, sigma: f64) -> usize {
    // Box-Muller; 1 - u evita ln(0).
    let (u1, u2) = (1.0 - rng.next_f64(), rng.next_f64());
    let z = (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos();
    let size = (median.ln() + sigma * z).exp();
    (size as usize).clamp(SIZE_MIN, SIZE_MAX)
}

/// Arma un envelope: cabecera, y por cada ítem su cabecera y su payload, separados por `\n`.
pub fn envelope(header: &Value, items: &[(Value, Vec<u8>)]) -> Vec<u8> {
    let mut out = serde_json::to_vec(header).expect("json");
    out.push(b'\n');
    for (item_header, payload) in items {
        out.extend(serde_json::to_vec(item_header).expect("json"));
        out.push(b'\n');
        out.extend(payload);
        out.push(b'\n');
    }
    out
}

/// Evento de error como los que manda un cliente propio que usa `/store/` (~1 KB). `groups` acota cuántas
/// issues distintas salen.
pub fn store_client_event(rng: &mut SplitMix64, groups: u64, now: f64) -> Value {
    const TYPES: [&str; 6] = [
        "Error",
        "TypeError",
        "AxiosError",
        "ValidationError",
        "PrismaClientKnownRequestError",
        "RangeError",
    ];
    const MESSAGES: [&str; 7] = [
        "Request failed with status code 500",
        "Cannot read properties of undefined (reading 'id')",
        "LLM provider returned an empty completion",
        "Document not found",
        "Invalid signature payload",
        "Unique constraint failed on the fields: (`email`)",
        "Rate limit exceeded for model",
    ];
    const ROUTES: [&str; 10] = [
        "/documents/:id/sign",
        "/documents",
        "/auth/login",
        "/webhooks/stripe",
        "/ai/summarize",
        "/users/me",
        "/templates/:id",
        "/envelopes/:id/send",
        "/billing/portal",
        "/health",
    ];
    let g = rng.below(groups.max(1));
    let ty = TYPES[(g % TYPES.len() as u64) as usize];
    let route = ROUTES[((g / TYPES.len() as u64) % ROUTES.len() as u64) as usize];
    let value = format!("{} [{}]", MESSAGES[(g % MESSAGES.len() as u64) as usize], g);
    let method = ["GET", "POST", "PUT"][(g % 3) as usize];
    let frames: Vec<Value> = (0..3 + rng.below(4))
        .map(|i| {
            json!({
                "function": format!("handler{}", (g + i) % 17),
                "filename": format!("file:///app/src/{}.js", ["routes/documents", "services/ai", "lib/db", "controllers/auth"][(i % 4) as usize]),
                "lineno": 10 + rng.below(400),
                "colno": 1 + rng.below(80),
                "in_app": i != 0,
            })
        })
        .collect();
    let crumbs: Vec<Value> = (0..1 + rng.below(3))
        .map(|i| json!({"timestamp": now - 1.0 - i as f64, "category": "http", "message": format!("{method} {route}"), "level": "info"}))
        .collect();
    let mut e = json!({
        "event_id": event_id(rng),
        "timestamp": now,
        "platform": "node",
        "level": "error",
        "server_name": "web-api",
        "environment": "production",
        "release": "web-api@1.0.0",
        "transaction": format!("{method} {route}"),
        "tags": {
            "http.method": method,
            "http.route": route,
            "http.path": route.replace(":id", &rng.below(10_000).to_string()),
            "requestId": event_id(rng),
            "component": "api",
        },
        "user": {"id": format!("user-{}", rng.below(500))},
        "extra": {},
        "breadcrumbs": {"values": crumbs},
        "sdk": {"name": "custom-store-client", "version": "1.0.0"},
        "exception": {"values": [{"type": ty, "value": value, "stacktrace": {"frames": frames}}]},
    });
    let base = serde_json::to_vec(&e).expect("json").len();
    let wanted = 800 + rng.below(900) as usize;
    if wanted > base + 20 {
        e["extra"]["detail"] = Value::String(text(rng, wanted - base - 20));
    }
    e
}

/// `POST /api/{id}/store/` con `X-Sentry-Auth`, sin compresión, como un cliente propio que usa `/store/`.
pub fn store_request(t: &Target, event: &Value) -> Req {
    Req {
        kind: Kind::Error,
        path: format!("/api/{}/store/", t.project_id),
        headers: vec![
            ("Content-Type".into(), "application/json".into()),
            (
                "X-Sentry-Auth".into(),
                format!(
                    "Sentry sentry_version=7, sentry_key={}, sentry_client=custom-store/1.0",
                    t.key
                ),
            ),
        ],
        body: serde_json::to_vec(event).expect("json"),
    }
}

fn envelope_path(t: &Target, key: &str) -> String {
    format!(
        "/api/{}/envelope/?sentry_key={key}&sentry_version=7&sentry_client=rt-bench%2F0.1",
        t.project_id
    )
}

fn finish(t: &Target, kind: Kind, header: Value, item_header: Value, payload: Vec<u8>) -> Req {
    let body = envelope(&header, &[(item_header, payload)]);
    let mut headers = vec![("Content-Type".into(), "application/x-sentry-envelope".into())];
    let body = if body.len() > GZIP_THRESHOLD {
        use std::io::Write;
        let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::new(6));
        enc.write_all(&body).expect("gzip");
        headers.push(("Content-Encoding".into(), "gzip".into()));
        enc.finish().expect("gzip")
    } else {
        body
    };
    Req {
        kind,
        path: envelope_path(t, &t.key),
        headers,
        body,
    }
}

const ERROR_KINDS: [(&str, &str); 10] = [
    ("TypeError", "unsupported operand type(s) for +: 'int' and 'str'"),
    ("ValueError", "invalid literal for int() with base 10: 'abc'"),
    ("KeyError", "'user_id'"),
    ("ConnectionError", "Connection refused by upstream"),
    ("TimeoutError", "Request timed out after 30s"),
    ("AttributeError", "'NoneType' object has no attribute 'save'"),
    ("RuntimeError", "Event loop is closed"),
    ("PermissionError", "Access denied to resource"),
    ("ZeroDivisionError", "division by zero"),
    ("LookupError", "Row not found in partition"),
];

fn error_envelope(rng: &mut SplitMix64, t: &Target, size: usize) -> Req {
    let id = event_id(rng);
    let (ty, value) = ERROR_KINDS[rng.below(ERROR_KINDS.len() as u64) as usize];
    let frames: Vec<Value> = (0..8)
        .map(|i| json!({"filename": format!("app/module_{i}.py"), "function": format!("handler_{i}"), "in_app": true, "lineno": 10 + i}))
        .collect();
    let payload = json!({
        "event_id": id, "timestamp": t.now, "platform": "python", "level": "error", "environment": "benchmark",
        "release": "bench@1.0.0", "server_name": format!("bench-host-{:02}", 1 + rng.below(16)),
        "sdk": {"name": "sentry.python", "version": "2.0.0"},
        "exception": {"values": [{"type": ty, "value": value, "stacktrace": {"frames": frames}}]},
        "request": {"url": "http://bench.example.com/api/test/", "method": "POST", "headers": {"User-Agent": "BenchmarkClient/1.0"}},
        "extra": {"payload_padding": text(rng, size)},
    });
    finish(
        t,
        Kind::Error,
        json!({"event_id": id}),
        json!({"type": "event", "content_type": "application/json"}),
        serde_json::to_vec(&payload).expect("json"),
    )
}

/// El mismo evento de [`store_client_event`] mandado por `envelope` con autenticación por query, como un SDK de JS.
pub fn store_client_envelope_request(t: &Target, event: &Value) -> Req {
    finish(
        t,
        Kind::Error,
        json!({"event_id": event["event_id"]}),
        json!({"type": "event"}),
        serde_json::to_vec(event).expect("json"),
    )
}

/// Una petición del perfil `prodmix`.
pub fn prodmix_request(rng: &mut SplitMix64, t: &Target) -> Req {
    let roll = rng.below(100);
    let size = lognormal_size(rng, 25_000.0, 1.5);
    if roll < 55 {
        error_envelope(rng, t, size)
    } else if roll < 75 {
        let id = event_id(rng);
        let payload = json!({
            "event_id": id, "type": "transaction",
            "transaction": format!("GET /api/resource-{}/", rng.below(10)),
            "contexts": {"trace": {"trace_id": event_id(rng), "span_id": "aaaabbbbccccdddd", "op": "http.server"}},
            "start_timestamp": t.now - 0.25, "timestamp": t.now, "spans": [],
            "extra": {"payload_padding": text(rng, size)},
        });
        finish(
            t,
            Kind::Transaction,
            json!({"event_id": id}),
            json!({"type": "transaction"}),
            serde_json::to_vec(&payload).expect("json"),
        )
    } else if roll < 85 {
        let records: Vec<Value> = (0..(size / 400).clamp(1, 100))
            .map(|_| {
                json!({
                    "timestamp": t.now, "level": (["info", "warn", "error"][rng.below(3) as usize]),
                    "body": format!("bench log record: {}", text(rng, 300)),
                    "attributes": {"sentry.service": {"value": "bench", "type": "string"}},
                })
            })
            .collect();
        let n = records.len();
        let payload = serde_json::to_vec(&json!({"items": records})).expect("json");
        finish(
            t,
            Kind::Log,
            json!({}),
            json!({"type": "log", "item_count": n, "content_type": "application/vnd.sentry.items.log+json"}),
            payload,
        )
    } else if rng.below(2) == 0 {
        let payload = json!({"sid": event_id(rng), "init": true, "started": t.now, "timestamp": t.now, "status": "ok", "attrs": {"release": "bench@1.0.0"}});
        finish(
            t,
            Kind::Ignored,
            json!({}),
            json!({"type": "session"}),
            serde_json::to_vec(&payload).expect("json"),
        )
    } else {
        let payload = json!({"timestamp": t.now, "discarded_events": [{"reason": "queue_overflow", "category": "error", "quantity": 2}]});
        finish(
            t,
            Kind::Ignored,
            json!({}),
            json!({"type": "client_report"}),
            serde_json::to_vec(&payload).expect("json"),
        )
    }
}

/// Cuerpo de 6 MiB sin comprimir; debe dar 413.
pub fn oversized_request(rng: &mut SplitMix64, t: &Target) -> Req {
    let id = event_id(rng);
    let payload = json!({"event_id": id, "timestamp": t.now, "platform": "python", "message": "oversized", "extra": {"payload_padding": text(rng, OVERSIZED_BODY)}});
    let body = envelope(
        &json!({"event_id": id}),
        &[(json!({"type": "event"}), serde_json::to_vec(&payload).expect("json"))],
    );
    Req {
        kind: Kind::Oversized,
        path: envelope_path(t, &t.key),
        headers: vec![("Content-Type".into(), "application/x-sentry-envelope".into())],
        body,
    }
}

/// Peticiones inválidas: ítem desconocido, envelope mal formado y llave equivocada.
pub fn junk_request(rng: &mut SplitMix64, t: &Target) -> Req {
    let roll = rng.below(10);
    let mut req = if roll < 4 {
        finish(
            t,
            Kind::Junk,
            json!({}),
            json!({"type": "quantum_report"}),
            b"{\"data\": \"junk\"}".to_vec(),
        )
    } else if roll < 7 {
        Req {
            kind: Kind::Junk,
            path: envelope_path(t, &t.key),
            headers: vec![("Content-Type".into(), "application/x-sentry-envelope".into())],
            body: b"{\"event_id\": not json\ngarbage\n".to_vec(),
        }
    } else {
        let mut r = error_envelope(rng, t, 2048);
        r.path = envelope_path(t, "ffffffffffffffffffffffffffffffff");
        r
    };
    req.kind = Kind::Junk;
    req
}

/// Instantes de llegada (segundos desde el inicio) del perfil `small` multiplicado por `scale`: 10 minutos con
/// 4 eventos por minuto, salvo el minuto 5, que trae el pico real de 164 eventos.
pub fn small_arrivals(scale: u32) -> Vec<f64> {
    let mut out = Vec::new();
    for minute in 0..10u32 {
        let n = if minute == 5 { 164 } else { 4 } * scale;
        let start = f64::from(minute) * 60.0;
        out.extend((0..n).map(|i| start + 60.0 * f64::from(i) / f64::from(n)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{HashMap, HashSet};
    use std::io::Read;

    fn target() -> Target {
        Target {
            project_id: 1,
            key: "0123456789abcdef0123456789abcdef".into(),
            now: 1_765_000_000.0,
        }
    }

    fn gunzip(b: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        flate2::read::GzDecoder::new(b).read_to_end(&mut out).unwrap();
        out
    }

    fn header<'a>(r: &'a Req, name: &str) -> Option<&'a str> {
        r.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    #[test]
    fn event_id_is_32_hex() {
        let id = event_id(&mut SplitMix64::new(1));
        assert_eq!(id.len(), 32);
        assert!(id.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
    }

    #[test]
    fn text_has_exact_length() {
        let mut r = SplitMix64::new(3);
        for n in [0, 1, 17, 4096] {
            assert_eq!(text(&mut r, n).len(), n);
        }
    }

    #[test]
    fn lognormal_median_and_clamp() {
        let mut r = SplitMix64::new(9);
        let mut v: Vec<usize> = (0..4001).map(|_| lognormal_size(&mut r, 25_000.0, 1.5)).collect();
        v.sort();
        let median = v[2000];
        assert!((20_000..31_000).contains(&median), "mediana {median}");
        assert!(*v.first().unwrap() >= SIZE_MIN);
        assert!(*v.last().unwrap() <= SIZE_MAX);
    }

    #[test]
    fn envelope_framing() {
        let body = envelope(
            &json!({"event_id": "ab"}),
            &[(json!({"type": "event"}), b"{\"x\":1}".to_vec())],
        );
        assert_eq!(body, b"{\"event_id\":\"ab\"}\n{\"type\":\"event\"}\n{\"x\":1}\n");
    }

    #[test]
    fn store_client_event_shape_and_size() {
        let mut r = SplitMix64::new(5);
        for _ in 0..200 {
            let e = store_client_event(&mut r, 300, 1_765_000_000.0);
            let size = serde_json::to_vec(&e).unwrap().len();
            assert!((700..=1900).contains(&size), "tamaño {size}");
            assert_eq!(e["event_id"].as_str().unwrap().len(), 32);
            assert_eq!(e["platform"], "node");
            assert_eq!(e["sdk"]["name"], "custom-store-client");
            let exc = &e["exception"]["values"][0];
            assert!(exc["type"].is_string() && exc["value"].is_string());
            assert!(exc["stacktrace"]["frames"].as_array().unwrap().len() >= 3);
            assert!(e["breadcrumbs"]["values"].is_array());
            assert!(e["tags"]["http.route"].is_string());
        }
    }

    #[test]
    fn store_client_event_groups_are_bounded() {
        let mut r = SplitMix64::new(11);
        let keys: HashSet<String> = (0..20_000)
            .map(|_| {
                let e = store_client_event(&mut r, 300, 1_765_000_000.0);
                let x = &e["exception"]["values"][0];
                format!("{}|{}|{}", x["type"], x["value"], e["transaction"])
            })
            .collect();
        assert!((250..=300).contains(&keys.len()), "grupos {}", keys.len());
    }

    #[test]
    fn store_request_like_a_custom_client() {
        let mut r = SplitMix64::new(2);
        let e = store_client_event(&mut r, 10, 1_765_000_000.0);
        let req = store_request(&target(), &e);
        assert_eq!(req.kind, Kind::Error);
        assert_eq!(req.path, "/api/1/store/");
        assert_eq!(header(&req, "content-type"), Some("application/json"));
        assert_eq!(
            header(&req, "x-sentry-auth"),
            Some(
                "Sentry sentry_version=7, sentry_key=0123456789abcdef0123456789abcdef, sentry_client=custom-store/1.0"
            )
        );
        assert!(header(&req, "content-encoding").is_none());
        let back: Value = serde_json::from_slice(&req.body).unwrap();
        assert_eq!(back, e);
    }

    #[test]
    fn store_client_event_as_envelope() {
        let e = store_client_event(&mut SplitMix64::new(3), 10, 1_765_000_000.0);
        let req = store_client_envelope_request(&target(), &e);
        assert_eq!(req.kind, Kind::Error);
        assert!(
            req.path
                .starts_with("/api/1/envelope/?sentry_key=0123456789abcdef0123456789abcdef")
        );
        let mut lines = req.body.split(|b| *b == b'\n');
        let h: Value = serde_json::from_slice(lines.next().unwrap()).unwrap();
        assert_eq!(h["event_id"], e["event_id"]);
        let ih: Value = serde_json::from_slice(lines.next().unwrap()).unwrap();
        assert_eq!(ih["type"], "event");
        let back: Value = serde_json::from_slice(lines.next().unwrap()).unwrap();
        assert_eq!(back, e);
    }

    #[test]
    fn prodmix_proportions() {
        let mut r = SplitMix64::new(21);
        let mut n: HashMap<Kind, u32> = HashMap::new();
        for _ in 0..4000 {
            *n.entry(prodmix_request(&mut r, &target()).kind).or_default() += 1;
        }
        let pct = |k| n.get(&k).copied().unwrap_or(0) as f64 / 40.0;
        assert!((pct(Kind::Error) - 55.0).abs() < 3.0);
        assert!((pct(Kind::Transaction) - 20.0).abs() < 3.0);
        assert!((pct(Kind::Log) - 10.0).abs() < 3.0);
        assert!((pct(Kind::Ignored) - 15.0).abs() < 3.0);
    }

    #[test]
    fn prodmix_is_envelope_with_query_auth_and_gzip_over_threshold() {
        let mut r = SplitMix64::new(4);
        let mut saw_gzip = false;
        for _ in 0..300 {
            let req = prodmix_request(&mut r, &target());
            assert!(
                req.path
                    .starts_with("/api/1/envelope/?sentry_key=0123456789abcdef0123456789abcdef")
            );
            let raw = if header(&req, "content-encoding") == Some("gzip") {
                saw_gzip = true;
                gunzip(&req.body)
            } else {
                assert!(req.body.len() <= GZIP_THRESHOLD);
                req.body.clone()
            };
            let mut lines = raw.split(|b| *b == b'\n');
            let _env_header: Value = serde_json::from_slice(lines.next().unwrap()).unwrap();
            let item_header: Value = serde_json::from_slice(lines.next().unwrap()).unwrap();
            let expected = match req.kind {
                Kind::Error => "event",
                Kind::Transaction => "transaction",
                Kind::Log => "log",
                Kind::Ignored => item_header["type"].as_str().unwrap(),
                other => panic!("tipo inesperado {other:?}"),
            };
            assert_eq!(item_header["type"], expected);
            let _payload: Value = serde_json::from_slice(lines.next().unwrap()).unwrap();
        }
        assert!(saw_gzip);
    }

    #[test]
    fn same_seed_same_requests() {
        let a = prodmix_request(&mut SplitMix64::new(77), &target());
        let b = prodmix_request(&mut SplitMix64::new(77), &target());
        assert_eq!(a.body, b.body);
        assert_eq!(a.path, b.path);
    }

    #[test]
    fn oversized_is_six_mib_uncompressed() {
        let req = oversized_request(&mut SplitMix64::new(1), &target());
        assert_eq!(req.kind, Kind::Oversized);
        assert!(req.body.len() >= OVERSIZED_BODY);
        assert!(header(&req, "content-encoding").is_none());
    }

    #[test]
    fn junk_covers_three_shapes() {
        let mut r = SplitMix64::new(8);
        let mut unknown_item = false;
        let mut malformed = false;
        let mut bad_key = false;
        for _ in 0..200 {
            let req = junk_request(&mut r, &target());
            assert_eq!(req.kind, Kind::Junk);
            if !req.path.contains("0123456789abcdef0123456789abcdef") {
                bad_key = true;
            } else if serde_json::from_slice::<Value>(req.body.split(|b| *b == b'\n').next().unwrap()).is_err() {
                malformed = true;
            } else {
                unknown_item = true;
            }
        }
        assert!(unknown_item && malformed && bad_key);
    }

    #[test]
    fn small_arrivals_have_real_peak() {
        let a = small_arrivals(1);
        assert_eq!(a.len(), 9 * 4 + 164);
        assert!(a.windows(2).all(|w| w[0] <= w[1]));
        assert!(*a.last().unwrap() < 600.0);
        let peak = a.iter().filter(|t| (300.0..360.0).contains(*t)).count();
        assert_eq!(peak, 164);
        assert_eq!(small_arrivals(10).len(), 10 * (9 * 4 + 164));
    }
}
