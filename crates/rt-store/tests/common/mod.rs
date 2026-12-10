//! Base de pruebas: cada prueba crea su propia base en el Postgres de desarrollo (deploy/dev, puerto 7339).
#![allow(dead_code)]

use chrono::{DateTime, TimeZone, Utc};
use rt_store::{NewEvent, Store};
use serde_json::json;
use uuid::Uuid;

/// El Postgres de desarrollo admite 20 conexiones: como mucho 2 bases de prueba a la vez (pool de 4 + admin cada una).
static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

pub const ADMIN_URL: &str = "postgres://rabbit:rabbit@127.0.0.1:7339/rabbit";

pub struct TestDb {
    pub store: Store,
    name: String,
    _slot: tokio::sync::SemaphorePermit<'static>,
}

impl TestDb {
    pub async fn new() -> TestDb {
        let slot = SLOTS.acquire().await.unwrap();
        let admin = std::env::var("RT_TEST_DATABASE_URL").unwrap_or_else(|_| ADMIN_URL.into());
        let name = format!("t_{}", Uuid::now_v7().simple());
        let (client, conn) = tokio_postgres::connect(&admin, tokio_postgres::NoTls)
            .await
            .expect("Postgres de desarrollo");
        tokio::spawn(conn);
        client.batch_execute(&format!("CREATE DATABASE {name}")).await.unwrap();
        let url = format!("{}/{name}", admin.rsplit_once('/').unwrap().0);
        let store = Store::connect(&url, 4).await.unwrap();
        store.migrate().await.unwrap();
        store.ensure_partitions(Utc::now(), 4).await.unwrap();
        TestDb {
            store,
            name,
            _slot: slot,
        }
    }

    pub async fn drop(self) {
        let admin = std::env::var("RT_TEST_DATABASE_URL").unwrap_or_else(|_| ADMIN_URL.into());
        drop(self.store);
        let (client, conn) = tokio_postgres::connect(&admin, tokio_postgres::NoTls).await.unwrap();
        tokio::spawn(conn);
        client
            .batch_execute(&format!("DROP DATABASE IF EXISTS {} WITH (FORCE)", self.name))
            .await
            .unwrap();
    }

    pub async fn scalar_i64(&self, sql: &str) -> i64 {
        let c = self.store.pool().get().await.unwrap();
        c.query_one(sql, &[]).await.unwrap().get(0)
    }

    /// Una consulta sobre los procesos de Postgres de esta base (`$1` es su nombre), hecha desde fuera del pool.
    pub async fn backends(&self, sql: &str) -> i64 {
        let admin = std::env::var("RT_TEST_DATABASE_URL").unwrap_or_else(|_| ADMIN_URL.into());
        let (client, conn) = tokio_postgres::connect(&admin, tokio_postgres::NoTls).await.unwrap();
        tokio::spawn(conn);
        client.query_one(sql, &[&self.name]).await.unwrap().get(0)
    }

    pub async fn seed(&self) -> (i64, i64) {
        let org = self.store.create_organization("bench", "Bench").await.unwrap();
        let project = self
            .store
            .create_project(org, "bench", "Bench", Some("node"))
            .await
            .unwrap();
        (org, project)
    }
}

pub fn at(h: u32, m: u32) -> DateTime<Utc> {
    let now = Utc::now();
    Utc.with_ymd_and_hms(
        now.format("%Y").to_string().parse().unwrap(),
        now.format("%m").to_string().parse().unwrap(),
        now.format("%d").to_string().parse().unwrap(),
        h,
        m,
        0,
    )
    .unwrap()
}

pub fn event(org: i64, project: i64, n: u128, hash: &str, received: DateTime<Utc>) -> NewEvent {
    NewEvent {
        project_id: project,
        organization_id: org,
        event_id: Uuid::from_u128(n),
        received,
        timestamp: received,
        event_type: 1,
        level: 4,
        title: format!("Error: {hash}"),
        culprit: Some("app.js in main".into()),
        metadata: json!({"type": "Error", "value": hash}),
        hash: Uuid::parse_str(&format!("{:0>32}", hash)).unwrap(),
        data: json!({"platform": "node"}),
        tags: json!({"browser": "Chrome 1", "environment": "prod"}),
        tag_index: vec![
            ("browser".into(), "Chrome 1".into()),
            ("environment".into(), "prod".into()),
        ],
        release: None,
        environment: Some("prod".into()),
        search_text: format!("Error: {hash} app.js in main"),
    }
}
