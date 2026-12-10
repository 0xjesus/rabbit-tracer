//! Servidor de prueba sobre una base propia en el Postgres de desarrollo (deploy/dev, puerto 7339).
#![allow(dead_code)]

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use http_body_util::BodyExt;
use rt_server::{Config, Running};
use rt_store::Store;
use tower::ServiceExt;
use uuid::Uuid;

/// El Postgres de desarrollo admite 20 conexiones: como mucho 2 bases de prueba a la vez (pool de 4 + admin cada una).
static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

pub const ADMIN_URL: &str = "postgres://rabbit:rabbit@127.0.0.1:7339/rabbit";

/// El Postgres de las pruebas: el de `RT_TEST_DATABASE_URL` o, si no está, el de desarrollo.
pub fn admin_url() -> String {
    std::env::var("RT_TEST_DATABASE_URL").unwrap_or_else(|_| ADMIN_URL.into())
}
pub const KEY: &str = "0123456789abcdef0123456789abcdef";

pub struct Server {
    pub running: Option<Running>,
    pub router: Router,
    pub store: Store,
    pub project: i64,
    db: String,
    _slot: tokio::sync::SemaphorePermit<'static>,
}

pub struct Resp {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: String,
}

impl Server {
    pub async fn start(config: Config) -> Server {
        let slot = SLOTS.acquire().await.unwrap();
        let admin = std::env::var("RT_TEST_DATABASE_URL").unwrap_or_else(|_| ADMIN_URL.into());
        let db = format!("t_{}", Uuid::now_v7().simple());
        let (client, conn) = tokio_postgres::connect(&admin, tokio_postgres::NoTls)
            .await
            .expect("Postgres de desarrollo");
        tokio::spawn(conn);
        client.batch_execute(&format!("CREATE DATABASE {db}")).await.unwrap();
        let store = Store::connect(&format!("{}/{db}", admin.rsplit_once('/').unwrap().0), 4)
            .await
            .unwrap();
        store.migrate().await.unwrap();
        store.ensure_partitions(chrono::Utc::now(), 4).await.unwrap();
        let org = store.create_organization("bench", "Bench").await.unwrap();
        let project = store.create_project(org, "bench", "Bench", Some("node")).await.unwrap();
        assert_eq!(project, 1);
        store.create_key(project, Uuid::parse_str(KEY).unwrap()).await.unwrap();
        let running = rt_server::start(store.clone(), config).await.unwrap();
        Server {
            router: running.router(),
            running: Some(running),
            store,
            project,
            db,
            _slot: slot,
        }
    }

    pub async fn send(&self, req: Request<Body>) -> Resp {
        let resp = self.router.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let headers = resp.headers().clone();
        let body = String::from_utf8(resp.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
        Resp { status, headers, body }
    }

    pub async fn post(&self, uri: &str, headers: &[(&str, &str)], body: impl Into<Body>) -> Resp {
        let mut b = Request::builder().method("POST").uri(uri);
        for (k, v) in headers {
            b = b.header(*k, *v);
        }
        self.send(b.body(body.into()).unwrap()).await
    }

    /// Cierra la cola y espera a que todo lo encolado quede guardado.
    pub async fn drain(&mut self) {
        if let Some(r) = self.running.take() {
            r.shutdown().await;
        }
    }

    pub async fn scalar(&self, sql: &str) -> i64 {
        let c = self.store.pool().get().await.unwrap();
        c.query_one(sql, &[]).await.unwrap().get(0)
    }

    pub async fn finish(mut self) {
        self.drain().await;
        let admin = std::env::var("RT_TEST_DATABASE_URL").unwrap_or_else(|_| ADMIN_URL.into());
        drop(self.store);
        let (client, conn) = tokio_postgres::connect(&admin, tokio_postgres::NoTls).await.unwrap();
        tokio::spawn(conn);
        client
            .batch_execute(&format!("DROP DATABASE IF EXISTS {} WITH (FORCE)", self.db))
            .await
            .unwrap();
    }
}

pub fn eid(n: u128) -> String {
    format!("{n:032x}")
}

pub fn event(n: u128) -> String {
    format!(
        r#"{{"event_id":"{}","level":"error","platform":"node","exception":{{"values":[{{"type":"ProbeError","value":"probe {n}"}}]}}}}"#,
        eid(n)
    )
}

pub fn envelope(header: &str, items: &[(&str, &str)]) -> String {
    let mut out = format!("{header}\n");
    for (h, p) in items {
        out.push_str(&format!("{h}\n{p}\n"));
    }
    out
}

pub fn ev_env(n: u128) -> String {
    envelope(
        &format!(r#"{{"event_id":"{}"}}"#, eid(n)),
        &[(r#"{"type":"event"}"#, &event(n))],
    )
}
