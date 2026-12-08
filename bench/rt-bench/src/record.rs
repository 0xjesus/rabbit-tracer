//! Servidor de grabación: guarda cada petición que recibe, sin tocarla, como caso del corpus. Responde `200`
//! con el JSON que esperan los SDK (`{"id": ...}` o `{}`).

use axum::Router;
use axum::body::Bytes;
use axum::http::{HeaderMap, Method, Uri};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// Un caso del corpus: la petición tal como llegó.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Case {
    pub source: String,
    pub method: String,
    pub path: String,
    pub query: Option<String>,
    /// Cabeceras en minúsculas.
    pub headers: BTreeMap<String, String>,
    /// Cuerpo crudo (comprimido si llegó comprimido), en base64.
    pub body_b64: String,
}

/// Router que graba en `out_dir`. `source` identifica al emisor (por ejemplo `sentry-node-11.23.0`).
pub fn app(out_dir: PathBuf, source: String) -> Router {
    std::fs::create_dir_all(&out_dir).expect("crear directorio del corpus");
    let state = Arc::new((out_dir, source, AtomicU64::new(0)));
    Router::new().fallback(move |method: Method, uri: Uri, headers: HeaderMap, body: Bytes| {
        let state = state.clone();
        async move {
            // CORS como Relay: origen `*`, y el preflight se contesta sin grabarse.
            const CORS: [(&str, &str); 4] = [
                ("access-control-allow-origin", "*"),
                ("access-control-allow-methods", "POST, HEAD, PATCH, OPTIONS"),
                (
                    "access-control-allow-headers",
                    "x-sentry-auth, content-type, content-encoding, authorization",
                ),
                (
                    "access-control-expose-headers",
                    "x-sentry-error, x-sentry-rate-limits, retry-after",
                ),
            ];
            if method == Method::OPTIONS {
                return (CORS, [("content-type", "application/json")], String::new());
            }
            let (dir, source, seq) = &*state;
            let n = seq.fetch_add(1, Ordering::SeqCst);
            let case = Case {
                source: source.clone(),
                method: method.to_string(),
                path: uri.path().to_string(),
                query: uri.query().map(str::to_string),
                headers: headers
                    .iter()
                    .map(|(k, v)| {
                        (
                            k.as_str().to_string(),
                            String::from_utf8_lossy(v.as_bytes()).into_owned(),
                        )
                    })
                    .collect(),
                body_b64: base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &body),
            };
            let slug: String = uri
                .path()
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                .collect();
            let file = dir.join(format!("{n:05}{slug}.json"));
            std::fs::write(&file, serde_json::to_vec_pretty(&case).expect("json")).expect("escribir caso");
            let body = match response_id(uri.path(), &headers, &body) {
                Some(id) => serde_json::json!({ "id": id }).to_string(),
                None => "{}".to_string(),
            };
            (CORS, [("content-type", "application/json")], body)
        }
    })
}

/// `event_id` de la respuesta: de la cabecera del envelope o del JSON de `store`. Lee cuerpos sin comprimir
/// o con gzip; con otra compresión devuelve `None`.
pub fn response_id(path: &str, headers: &HeaderMap, body: &[u8]) -> Option<String> {
    use std::io::Read;
    let raw = match headers.get("content-encoding").and_then(|v| v.to_str().ok()) {
        None | Some("") | Some("identity") => body.to_vec(),
        Some("gzip") => {
            let mut out = Vec::new();
            flate2::read::GzDecoder::new(body).read_to_end(&mut out).ok()?;
            out
        }
        Some(_) => return None,
    };
    let json = if path.contains("/envelope") {
        raw.split(|b| *b == b'\n').next()?
    } else {
        &raw[..]
    };
    let v: serde_json::Value = serde_json::from_slice(json).ok()?;
    v.get("event_id")?.as_str().map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;
    use std::io::Write;

    #[test]
    fn id_from_plain_and_gzip_envelope_and_store() {
        let env = b"{\"event_id\":\"abc\"}\n{\"type\":\"event\"}\n{}\n";
        assert_eq!(
            response_id("/api/1/envelope/", &HeaderMap::new(), env).as_deref(),
            Some("abc")
        );
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gz.write_all(env).unwrap();
        let mut h = HeaderMap::new();
        h.insert("content-encoding", "gzip".parse().unwrap());
        assert_eq!(
            response_id("/api/1/envelope/", &h, &gz.finish().unwrap()).as_deref(),
            Some("abc")
        );
        assert_eq!(
            response_id("/api/1/store/", &HeaderMap::new(), b"{\"event_id\":\"def\"}").as_deref(),
            Some("def")
        );
        assert_eq!(
            response_id("/api/1/envelope/", &HeaderMap::new(), b"{}\n").as_deref(),
            None
        );
    }

    #[tokio::test]
    async fn answers_cors_like_relay_and_does_not_record_preflight() {
        let dir = std::env::temp_dir().join(format!("rt-bench-cors-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let router = app(dir.clone(), "cors".into());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let c = crate::http_client().build().unwrap();
        let pre = c
            .request(reqwest::Method::OPTIONS, format!("http://{addr}/api/1/envelope/"))
            .header("Origin", "http://ejemplo.localhost")
            .header("Access-Control-Request-Method", "POST")
            .send()
            .await
            .unwrap();
        assert_eq!(pre.status().as_u16(), 200);
        assert_eq!(pre.headers()["access-control-allow-origin"], "*");
        let post = c
            .post(format!("http://{addr}/api/1/envelope/"))
            .body("{}\n")
            .send()
            .await
            .unwrap();
        assert_eq!(post.headers()["access-control-allow-origin"], "*");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn records_request_verbatim_and_answers_like_sentry() {
        let dir = std::env::temp_dir().join(format!("rt-bench-rec-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let router = app(dir.clone(), "prueba".into());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

        let body = b"{\"event_id\":\"0123\"}\n{\"type\":\"event\"}\n{\"message\":\"hola\"}\n".to_vec();
        let resp = crate::http_client()
            .build()
            .unwrap()
            .post(format!("http://{addr}/api/7/envelope/?sentry_key=k&sentry_version=7"))
            .header("X-Sentry-Auth", "Sentry sentry_key=k")
            .body(body.clone())
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        assert_eq!(resp.text().await.unwrap(), "{\"id\":\"0123\"}");

        let files: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).collect();
        assert_eq!(files.len(), 1);
        let case: Case = serde_json::from_slice(&std::fs::read(&files[0]).unwrap()).unwrap();
        assert_eq!(case.source, "prueba");
        assert_eq!(case.method, "POST");
        assert_eq!(case.path, "/api/7/envelope/");
        assert_eq!(case.query.as_deref(), Some("sentry_key=k&sentry_version=7"));
        assert_eq!(
            case.headers.get("x-sentry-auth").map(String::as_str),
            Some("Sentry sentry_key=k")
        );
        assert_eq!(
            base64::engine::general_purpose::STANDARD.decode(case.body_b64).unwrap(),
            body
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
