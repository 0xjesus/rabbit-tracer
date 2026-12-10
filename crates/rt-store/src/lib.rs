//! Acceso a PostgreSQL: migraciones, particiones, llaves y guardado de lotes de eventos.
//!
//! El guardado reproduce `process_issue_events` de GlitchTip 6.2.6 (informe A, secciones 5.5 a 7) pero en una sola
//! transacción por lote, tomando los candados siempre en el mismo orden y reintentando ante interbloqueos.

mod accounts;
pub mod alerts;
pub mod backup;
mod ingest;
mod partitions;
mod queries;
mod rest;
pub mod search;
pub mod totp;
mod user_reports;

use deadpool_postgres::{Manager, ManagerConfig, Pool, RecyclingMethod};
use tokio_postgres::NoTls;
use tokio_postgres::error::SqlState;
use uuid::Uuid;

pub use accounts::{SCOPE_NAMES, Scopes, TokenAuth, hash_password, random_hex, sha256_hex, verify_password};
pub use ingest::{BatchSummary, NewEvent, Outcome};
pub use partitions::week_start;
pub use queries::{EventRow, IssueQuery, IssueRow, OrgRow, ProjectRow, SORTS};
pub use user_reports::NewUserReport;

const MIGRATIONS: &[(i32, &str)] = &[
    (1, include_str!("../migrations/0001_ingesta.sql")),
    (2, include_str!("../migrations/0002_user_reports.sql")),
    (3, include_str!("../migrations/0003_cuentas.sql")),
    (4, include_str!("../migrations/0004_oauth.sql")),
    (5, include_str!("../migrations/0005_tokens_hash.sql")),
    (6, include_str!("../migrations/0006_import_state.sql")),
    (7, include_str!("../migrations/0007_totp.sql")),
    (8, include_str!("../migrations/0008_alertas.sql")),
];

#[derive(Debug)]
pub enum Error {
    Pool(String),
    Db(tokio_postgres::Error),
    /// Respaldo: archivo ilegible, de otra versión o base destino no vacía.
    Backup(String),
}

impl Error {
    /// Interbloqueo o fallo de serialización: el lote se puede repetir entero.
    pub fn is_retryable(&self) -> bool {
        matches!(self, Error::Db(e) if e.code() == Some(&SqlState::T_R_DEADLOCK_DETECTED)
            || e.code() == Some(&SqlState::T_R_SERIALIZATION_FAILURE))
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Pool(e) => write!(f, "pool de Postgres: {e}"),
            Error::Backup(e) => write!(f, "respaldo: {e}"),
            Error::Db(e) => match e.as_db_error() {
                Some(db) => write!(f, "Postgres: {} ({})", db.message(), db.code().code()),
                None => write!(f, "Postgres: {e}"),
            },
        }
    }
}

impl std::error::Error for Error {}

impl From<tokio_postgres::Error> for Error {
    fn from(e: tokio_postgres::Error) -> Self {
        Error::Db(e)
    }
}

impl From<deadpool_postgres::PoolError> for Error {
    fn from(e: deadpool_postgres::PoolError) -> Self {
        match e {
            deadpool_postgres::PoolError::Backend(e) => Error::Db(e),
            other => Error::Pool(other.to_string()),
        }
    }
}

/// Una llave pública con lo que la ingesta necesita para decidir sin ir a la base.
#[derive(Debug, Clone)]
pub struct KeyInfo {
    pub public_key: Uuid,
    pub project_id: i64,
    pub organization_id: i64,
    pub is_active: bool,
    pub project_deleted: bool,
    pub is_accepting_events: bool,
    pub org_throttle_rate: i16,
    pub project_throttle_rate: i16,
    pub scrub_ip_addresses: bool,
    pub first_event_seen: bool,
    pub rate_limit_count: Option<i32>,
    pub rate_limit_window: Option<i32>,
}

#[derive(Clone)]
pub struct Store {
    pool: Pool,
}

impl Store {
    pub async fn connect(url: &str, max_size: usize) -> Result<Store, Error> {
        let config: tokio_postgres::Config = url.parse()?;
        let manager = Manager::from_config(
            config,
            NoTls,
            ManagerConfig {
                recycling_method: RecyclingMethod::Fast,
            },
        );
        // Con Postgres caído o colgado, nadie espera más de 5 s por una conexión: el lote va al spool.
        let t = Some(std::time::Duration::from_secs(5));
        let pool = Pool::builder(manager)
            .max_size(max_size)
            // Sale primero la última conexión devuelta: las que abrió un pico se quedan sin uso y `close_idle` las
            // cierra. En fila (el modo por defecto) se turnan todas y ninguna llega a estar ociosa.
            .queue_mode(deadpool::managed::QueueMode::Lifo)
            .runtime(deadpool_postgres::Runtime::Tokio1)
            .wait_timeout(t)
            .create_timeout(t)
            .recycle_timeout(t)
            .build()
            .map_err(|e| Error::Pool(e.to_string()))?;
        drop(pool.get().await?);
        Ok(Store { pool })
    }

    pub fn pool(&self) -> &Pool {
        &self.pool
    }

    /// Cierra las conexiones del pool que nadie usa desde hace más de `idle` (cada una es un proceso de Postgres con
    /// su memoria). Las que están en uso no se tocan; la siguiente petición que necesite otra la abre. Devuelve
    /// cuántas cerró.
    pub fn close_idle(&self, idle: std::time::Duration) -> usize {
        self.pool.retain(|_, metrics| metrics.last_used() < idle).removed.len()
    }

    /// Aplica las migraciones pendientes, cada una en su transacción, con un candado consultivo por si arrancan dos.
    pub async fn migrate(&self) -> Result<(), Error> {
        let mut c = self.pool.get().await?;
        let tx = c.transaction().await?;
        tx.batch_execute(
            "SELECT pg_advisory_xact_lock(7239001);
             CREATE TABLE IF NOT EXISTS schema_migrations (version integer PRIMARY KEY,
                                                           applied timestamptz NOT NULL DEFAULT now());",
        )
        .await?;
        let done: Vec<i32> = tx
            .query("SELECT version FROM schema_migrations", &[])
            .await?
            .iter()
            .map(|r| r.get(0))
            .collect();
        for (version, sql) in MIGRATIONS {
            if !done.contains(version) {
                tx.batch_execute(sql).await?;
                tx.execute("INSERT INTO schema_migrations (version) VALUES ($1)", &[version])
                    .await?;
            }
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn create_organization(&self, slug: &str, name: &str) -> Result<i64, Error> {
        let c = self.pool.get().await?;
        let row = c
            .query_one(
                "INSERT INTO organizations (slug, name) VALUES ($1, $2) RETURNING id",
                &[&slug, &name],
            )
            .await?;
        Ok(row.get(0))
    }

    pub async fn create_project(&self, org: i64, slug: &str, name: &str, platform: Option<&str>) -> Result<i64, Error> {
        let c = self.pool.get().await?;
        let row = c
            .query_one(
                "INSERT INTO projects (organization_id, slug, name, platform) VALUES ($1, $2, $3, $4) RETURNING id",
                &[&org, &slug, &name, &platform],
            )
            .await?;
        Ok(row.get(0))
    }

    pub async fn create_key(&self, project: i64, public_key: Uuid) -> Result<i64, Error> {
        let c = self.pool.get().await?;
        let row = c
            .query_one(
                "INSERT INTO project_keys (project_id, public_key) VALUES ($1, $2) RETURNING id",
                &[&project, &public_key],
            )
            .await?;
        Ok(row.get(0))
    }

    /// Todas las llaves, para el caché de la ingesta (se refresca cada 30 s y al cambiar una llave).
    pub async fn project_keys(&self) -> Result<Vec<KeyInfo>, Error> {
        let c = self.pool.get().await?;
        let rows = c
            .query(
                "SELECT k.public_key, p.id, o.id, k.is_active, p.is_deleted, o.is_accepting_events,
                        o.event_throttle_rate, p.event_throttle_rate, (p.scrub_ip_addresses OR o.scrub_ip_addresses),
                        p.first_event IS NOT NULL, k.rate_limit_count, k.rate_limit_window
                   FROM project_keys k JOIN projects p ON p.id = k.project_id
                   JOIN organizations o ON o.id = p.organization_id",
                &[],
            )
            .await?;
        Ok(rows
            .iter()
            .map(|r| KeyInfo {
                public_key: r.get(0),
                project_id: r.get(1),
                organization_id: r.get(2),
                is_active: r.get(3),
                project_deleted: r.get(4),
                is_accepting_events: r.get(5),
                org_throttle_rate: r.get(6),
                project_throttle_rate: r.get(7),
                scrub_ip_addresses: r.get(8),
                first_event_seen: r.get(9),
                rate_limit_count: r.get(10),
                rate_limit_window: r.get(11),
            })
            .collect())
    }
}
