//! Migrador de GlitchTip 6.2.x a rabbit-tracer (PLAN 5 y fase 3): `import` copia el origen a la base de rabbit-tracer
//! conservando ids, llaves, `short_id` y hashes; `compare` verifica la copia.
//!
//! - Solo lectura en el origen: la sesión se abre con `default_transaction_read_only=on` y se comprueba.
//! - Repetible: cada tabla se copia con un upsert por su llave que solo toca las filas que cambiaron, así cada pasada
//!   informa cuántas filas nuevas y actualizadas trajo. Los eventos se leen por `id` (UUIDv7) desde una marca de agua
//!   guardada en `import_state`, con 10 minutos de margen hacia atrás para los que GlitchTip guarda tarde.
//! - Los tokens de API se convierten a sha256 en el origen: el valor nunca sale de esa base.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::str::FromStr;

use chrono::{DateTime, TimeZone, Utc};
use rt_store::Store;
use serde_json::{Value, json};
use tokio_postgres::types::Type;
use uuid::Uuid;

/// Filas por lote al escribir en rabbit-tracer.
const BATCH: usize = 500;
/// Eventos por lote (tienen `data`; con 200 el lote cabe holgado en memoria).
const EVENT_BATCH: i64 = 200;
/// Margen hacia atrás de la marca de agua de eventos.
const WATERMARK_LAG_MS: u64 = 10 * 60 * 1000;
const WATERMARK_KEY: &str = "glitchtip.events.watermark";

#[derive(Debug)]
pub enum Error {
    Source(tokio_postgres::Error),
    Target(rt_store::Error),
    Schema(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Source(e) => write!(f, "origen (GlitchTip): {e}"),
            Error::Target(e) => write!(f, "destino (rabbit-tracer): {e}"),
            Error::Schema(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<rt_store::Error> for Error {
    fn from(e: rt_store::Error) -> Self {
        Error::Target(e)
    }
}

impl From<deadpool_postgres::PoolError> for Error {
    fn from(e: deadpool_postgres::PoolError) -> Self {
        Error::Target(e.into())
    }
}

impl From<tokio_postgres::Error> for Error {
    /// Los errores de `tokio_postgres` sin contexto vienen del destino (los del origen se envuelven con `src`).
    fn from(e: tokio_postgres::Error) -> Self {
        Error::Target(rt_store::Error::Db(e))
    }
}

fn from_source(e: tokio_postgres::Error) -> Error {
    Error::Source(e)
}

/// Conexión de solo lectura a la base de GlitchTip.
pub struct Source {
    db: tokio_postgres::Client,
    /// Avisos de esquema: tablas que no se conocen y tablas con datos que no se migran.
    pub warnings: Vec<String>,
}

/// Columnas que el migrador necesita, por tabla (esquema 6.2.x).
const REQUIRED: &[(&str, &[&str])] = &[
    ("mfa_authenticator", &["user_id", "type", "data"]),
    (
        "users_user",
        &[
            "id",
            "email",
            "name",
            "password",
            "is_active",
            "is_superuser",
            "is_staff",
            "options",
            "last_login",
            "created",
        ],
    ),
    (
        "organizations_ext_organization",
        &[
            "id",
            "slug",
            "name",
            "is_accepting_events",
            "event_throttle_rate",
            "scrub_ip_addresses",
            "open_membership",
            "is_deleted",
            "created",
        ],
    ),
    (
        "organizations_ext_organizationuser",
        &["id", "organization_id", "user_id", "role", "email", "created"],
    ),
    ("teams_team", &["id", "organization_id", "slug", "created"]),
    ("teams_team_members", &["team_id", "organizationuser_id"]),
    ("teams_team_projects", &["team_id", "project_id"]),
    (
        "projects_project",
        &[
            "id",
            "organization_id",
            "slug",
            "name",
            "platform",
            "event_throttle_rate",
            "scrub_ip_addresses",
            "first_event",
            "is_deleted",
            "created",
        ],
    ),
    (
        "projects_projectkey",
        &[
            "id",
            "project_id",
            "public_key",
            "name",
            "is_active",
            "rate_limit_count",
            "rate_limit_window",
            "created",
        ],
    ),
    ("projects_projectcounter", &["project_id", "value"]),
    (
        "api_tokens_apitoken",
        &["id", "user_id", "token", "label", "scopes", "created"],
    ),
    (
        "environments_environment",
        &["id", "organization_id", "name", "created"],
    ),
    (
        "environments_environmentproject",
        &["environment_id", "project_id", "is_hidden", "created"],
    ),
    (
        "releases_release",
        &["id", "organization_id", "version", "created", "data"],
    ),
    ("releases_release_projects", &["release_id", "project_id"]),
    (
        "issue_events_issue",
        &[
            "id",
            "project_id",
            "short_id",
            "type",
            "title",
            "culprit",
            "metadata",
            "first_seen",
            "first_release_id",
            "resolved_in_release_id",
            "is_public",
            "is_deleted",
        ],
    ),
    (
        "issue_events_issueindex",
        &[
            "issue_id",
            "last_release_id",
            "last_seen",
            "count",
            "status",
            "level",
            "fts_document",
        ],
    ),
    ("issue_events_issuehash", &["project_id", "value", "issue_id"]),
    (
        "issue_events_issueevent",
        &[
            "id",
            "event_id",
            "timestamp",
            "issue_id",
            "release_id",
            "type",
            "level",
            "title",
            "transaction",
            "data",
            "tags",
            "hashes",
        ],
    ),
    (
        "issue_events_issuetag",
        &["issue_id", "tag_key_id", "tag_value_id", "date", "count"],
    ),
    ("issue_events_tagkey", &["id", "key"]),
    ("issue_events_tagvalue", &["id", "value"]),
    ("issue_events_issueaggregate", &["issue_id", "date", "count"]),
    (
        "issue_events_comment",
        &["id", "issue_id", "user_id", "text", "created"],
    ),
    (
        "issue_events_userreport",
        &[
            "id",
            "project_id",
            "issue_id",
            "event_id",
            "name",
            "email",
            "comments",
            "created",
        ],
    ),
];

/// Tablas conocidas que no se migran: si tienen filas, se avisa (PLAN 5: «No se migran»; o llegan en fases futuras).
const NOT_MIGRATED: &[&str] = &[
    "alerts_alertrecipient",
    "alerts_notification",
    "alerts_notification_issues",
    "alerts_projectalert",
    "difs_debuginformationfile",
    "files_file",
    "files_fileblob",
    "logs_logevent",
    "logs_logresource",
    "organizations_ext_organizationinvitation",
    "organizations_ext_organizationsocialapp",
    "performance_spanstaging",
    "performance_transactiongroup",
    "projects_userprojectalert",
    "releases_deploy",
    "sourcecode_debugsymbolbundle",
    "sourcecode_repository",
    "uptime_monitor",
    "uptime_monitorcheck",
    "uptime_statuspage",
    "uptime_statuspage_monitors",
];

/// Tablas conocidas que no hacen falta (Django, sesiones, OAuth, Stripe, estadísticas que se recalculan).
const IGNORED: &[&str] = &[
    "account_emailaddress",
    "account_emailconfirmation",
    "auth_group",
    "auth_group_permissions",
    "auth_permission",
    "django_admin_log",
    "django_content_type",
    "django_migrations",
    "django_session",
    "oauth_oauthapplication",
    "oauth_oauthrefreshtoken",
    "organizations_ext_organizationowner",
    "projects_issueeventprojecthourlystatistic",
    "projects_logprojecthourlystatistic",
    "projects_transactioneventprojecthourlystatistic",
    "releases_releaseproject",
    "socialaccount_socialaccount",
    "socialaccount_socialapp",
    "socialaccount_socialtoken",
    "stripe_stripeprice",
    "stripe_stripeproduct",
    "stripe_stripesubscription",
    "stripe_supportlicense",
    "uptime_uptimecheckhourlystatistic",
    "users_user_groups",
    "users_user_user_permissions",
];

impl Source {
    /// Abre la conexión en modo de solo lectura y revisa el esquema.
    pub async fn connect(url: &str) -> Result<Source, Error> {
        let mut config = tokio_postgres::Config::from_str(url).map_err(from_source)?;
        config.options("-c default_transaction_read_only=on -c TimeZone=UTC");
        config.application_name("rabbit-tracer import-glitchtip");
        let (db, conn) = config.connect(tokio_postgres::NoTls).await.map_err(from_source)?;
        tokio::spawn(async move {
            if let Err(e) = conn.await {
                eprintln!("origen: conexión cerrada: {e}");
            }
        });
        let ro: String = db
            .query_one("SHOW transaction_read_only", &[])
            .await
            .map_err(from_source)?
            .get(0);
        if ro != "on" {
            return Err(Error::Schema("el origen no quedó en modo de solo lectura".into()));
        }
        let mut s = Source {
            db,
            warnings: Vec::new(),
        };
        s.check_schema().await?;
        Ok(s)
    }

    async fn check_schema(&mut self) -> Result<(), Error> {
        let rows = self
            .db
            .query(
                "SELECT c.relname::text, a.attname::text FROM pg_class c
                 JOIN pg_namespace n ON n.oid = c.relnamespace AND n.nspname = 'public'
                 JOIN pg_attribute a ON a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped
                 WHERE c.relkind IN ('r', 'p') AND NOT c.relispartition",
                &[],
            )
            .await
            .map_err(from_source)?;
        let mut tables: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for r in rows {
            tables.entry(r.get(0)).or_default().insert(r.get(1));
        }
        let mut missing = Vec::new();
        for (table, cols) in REQUIRED {
            match tables.get(*table) {
                None => missing.push(format!("falta la tabla {table}")),
                Some(have) => {
                    for c in *cols {
                        if !have.contains(*c) {
                            missing.push(format!("falta la columna {table}.{c}"));
                        }
                    }
                }
            }
        }
        if !missing.is_empty() {
            return Err(Error::Schema(format!(
                "el esquema del origen no es el de GlitchTip 6.2.x: {}",
                missing.join("; ")
            )));
        }
        for table in tables.keys() {
            let known = REQUIRED.iter().any(|(t, _)| t == table)
                || NOT_MIGRATED.contains(&table.as_str())
                || IGNORED.contains(&table.as_str());
            if !known {
                self.warnings
                    .push(format!("tabla desconocida en el origen (no se migra): {table}"));
            }
        }
        for table in NOT_MIGRATED {
            if tables.contains_key(*table) {
                let n: i64 = self
                    .db
                    .query_one(
                        &format!("SELECT count(*) FROM (SELECT 1 FROM \"{table}\" LIMIT 1000001) t"),
                        &[],
                    )
                    .await
                    .map_err(from_source)?
                    .get(0);
                if n > 0 {
                    self.warnings.push(format!("no se migra {table}: {n} filas"));
                }
            }
        }
        Ok(())
    }

    /// Filas de una consulta del origen como JSON.
    async fn rows(&self, sql: &str) -> Result<Vec<Value>, Error> {
        let rows = self
            .db
            .query(&format!("SELECT to_jsonb(t) FROM ({sql}) t"), &[])
            .await
            .map_err(from_source)?;
        Ok(rows.iter().map(|r| r.get::<_, Value>(0)).collect())
    }
}

/// Una tabla del destino y cómo se llena desde el origen.
struct Spec {
    table: &'static str,
    /// Consulta del origen con los nombres de columna del destino.
    source: &'static str,
    /// Columnas del destino con su tipo (para `jsonb_to_recordset`).
    cols: &'static [(&'static str, &'static str)],
    key: &'static [&'static str],
}

const SPECS: &[Spec] = &[
    Spec {
        table: "users",
        source: "SELECT id, email, name, password, is_active, is_superuser, is_staff, coalesce(options, '{}') AS options,
                        last_login, created FROM users_user",
        cols: &[("id", "bigint"), ("email", "text"), ("name", "text"), ("password", "text"), ("is_active", "boolean"),
                ("is_superuser", "boolean"), ("is_staff", "boolean"), ("options", "jsonb"), ("last_login", "timestamptz"),
                ("created", "timestamptz")],
        key: &["id"],
    },
    Spec {
        table: "organizations",
        source: "SELECT id, slug, name, is_accepting_events, event_throttle_rate, scrub_ip_addresses, open_membership,
                        is_deleted, created FROM organizations_ext_organization",
        cols: &[("id", "bigint"), ("slug", "text"), ("name", "text"), ("is_accepting_events", "boolean"),
                ("event_throttle_rate", "smallint"), ("scrub_ip_addresses", "boolean"), ("open_membership", "boolean"),
                ("is_deleted", "boolean"), ("created", "timestamptz")],
        key: &["id"],
    },
    Spec {
        table: "organization_users",
        source: "SELECT id, organization_id, user_id, role, email, created FROM organizations_ext_organizationuser",
        cols: &[("id", "bigint"), ("organization_id", "bigint"), ("user_id", "bigint"), ("role", "smallint"),
                ("email", "text"), ("created", "timestamptz")],
        key: &["id"],
    },
    Spec {
        table: "teams",
        source: "SELECT id, organization_id, slug, created FROM teams_team",
        cols: &[("id", "bigint"), ("organization_id", "bigint"), ("slug", "text"), ("created", "timestamptz")],
        key: &["id"],
    },
    Spec {
        table: "team_members",
        source: "SELECT team_id, organizationuser_id AS organization_user_id FROM teams_team_members",
        cols: &[("team_id", "bigint"), ("organization_user_id", "bigint")],
        key: &["team_id", "organization_user_id"],
    },
    Spec {
        table: "projects",
        source: "SELECT id, organization_id, slug, name, platform, event_throttle_rate, scrub_ip_addresses, first_event,
                        is_deleted, created FROM projects_project",
        cols: &[("id", "bigint"), ("organization_id", "bigint"), ("slug", "text"), ("name", "text"), ("platform", "text"),
                ("event_throttle_rate", "smallint"), ("scrub_ip_addresses", "boolean"), ("first_event", "timestamptz"),
                ("is_deleted", "boolean"), ("created", "timestamptz")],
        key: &["id"],
    },
    Spec {
        table: "team_projects",
        source: "SELECT team_id, project_id FROM teams_team_projects",
        cols: &[("team_id", "bigint"), ("project_id", "bigint")],
        key: &["team_id", "project_id"],
    },
    Spec {
        table: "project_keys",
        source: "SELECT id, project_id, public_key, name, is_active, rate_limit_count, rate_limit_window, created
                 FROM projects_projectkey",
        cols: &[("id", "bigint"), ("project_id", "bigint"), ("public_key", "uuid"), ("name", "text"), ("is_active", "boolean"),
                ("rate_limit_count", "integer"), ("rate_limit_window", "integer"), ("created", "timestamptz")],
        key: &["id"],
    },
    Spec {
        table: "project_counters",
        source: "SELECT project_id, value FROM projects_projectcounter",
        cols: &[("project_id", "bigint"), ("value", "bigint")],
        key: &["project_id"],
    },
    Spec {
        table: "api_tokens",
        // El valor del token se convierte a sha256 en el origen y nunca sale de esa base.
        source: "SELECT id, user_id, encode(sha256(convert_to(token, 'UTF8')), 'hex') AS token_hash,
                        left(token, 4) AS token_prefix, label, scopes, created FROM api_tokens_apitoken",
        cols: &[("id", "bigint"), ("user_id", "bigint"), ("token_hash", "text"), ("token_prefix", "text"), ("label", "text"),
                ("scopes", "bigint"), ("created", "timestamptz")],
        key: &["id"],
    },
    Spec {
        table: "environments",
        source: "SELECT id, organization_id, name, created FROM environments_environment",
        cols: &[("id", "bigint"), ("organization_id", "bigint"), ("name", "text"), ("created", "timestamptz")],
        key: &["id"],
    },
    Spec {
        table: "environment_projects",
        source: "SELECT environment_id, project_id, is_hidden, created FROM environments_environmentproject",
        cols: &[("environment_id", "bigint"), ("project_id", "bigint"), ("is_hidden", "boolean"), ("created", "timestamptz")],
        key: &["environment_id", "project_id"],
    },
    Spec {
        table: "releases",
        source: "SELECT id, organization_id, version, created, coalesce(data, '{}') AS data FROM releases_release",
        cols: &[("id", "bigint"), ("organization_id", "bigint"), ("version", "text"), ("created", "timestamptz"),
                ("data", "jsonb")],
        key: &["id"],
    },
    Spec {
        table: "release_projects",
        source: "SELECT release_id, project_id FROM releases_release_projects",
        cols: &[("release_id", "bigint"), ("project_id", "bigint")],
        key: &["release_id", "project_id"],
    },
    Spec {
        table: "issues",
        source: "SELECT i.id, i.project_id, i.short_id, i.type, i.title, i.culprit, coalesce(i.metadata, '{}') AS metadata,
                        coalesce(x.level, 4) AS level, coalesce(x.status, 0) AS status, coalesce(x.count, 0) AS count,
                        i.first_seen, coalesce(x.last_seen, i.first_seen) AS last_seen, i.first_release_id,
                        x.last_release_id, i.resolved_in_release_id, i.is_public, i.is_deleted, 'gt1' AS grouping_engine,
                        x.fts_document::text AS search
                 FROM issue_events_issue i LEFT JOIN issue_events_issueindex x ON x.issue_id = i.id",
        cols: &[("id", "bigint"), ("project_id", "bigint"), ("short_id", "bigint"), ("type", "smallint"), ("title", "text"),
                ("culprit", "text"), ("metadata", "jsonb"), ("level", "smallint"), ("status", "smallint"),
                ("count", "bigint"), ("first_seen", "timestamptz"), ("last_seen", "timestamptz"),
                ("first_release_id", "bigint"), ("last_release_id", "bigint"), ("resolved_in_release_id", "bigint"),
                ("is_public", "boolean"), ("is_deleted", "boolean"), ("grouping_engine", "text"), ("search", "tsvector")],
        key: &["id"],
    },
    Spec {
        table: "issue_hashes",
        source: "SELECT project_id, value, issue_id FROM issue_events_issuehash",
        cols: &[("project_id", "bigint"), ("value", "uuid"), ("issue_id", "bigint")],
        key: &["project_id", "value"],
    },
    Spec {
        table: "comments",
        source: "SELECT id, issue_id, user_id, text, created FROM issue_events_comment",
        cols: &[("id", "bigint"), ("issue_id", "bigint"), ("user_id", "bigint"), ("text", "text"), ("created", "timestamptz")],
        key: &["id"],
    },
    Spec {
        table: "user_reports",
        source: "SELECT id, project_id, issue_id, event_id, name, email, comments, created FROM issue_events_userreport",
        cols: &[("id", "bigint"), ("project_id", "bigint"), ("issue_id", "bigint"), ("event_id", "uuid"), ("name", "text"),
                ("email", "text"), ("comments", "text"), ("created", "timestamptz")],
        key: &["id"],
    },
];

/// Agregados: se copian después de los eventos (la llave es compuesta y el valor se reemplaza por el del origen).
const AGGREGATES: &[Spec] = &[
    Spec {
        table: "issue_tag_counts",
        source: "SELECT t.issue_id, k.key, v.value, t.date::date AS day, sum(t.count)::bigint AS count
                 FROM issue_events_issuetag t
                 JOIN issue_events_tagkey k ON k.id = t.tag_key_id
                 JOIN issue_events_tagvalue v ON v.id = t.tag_value_id
                 GROUP BY 1, 2, 3, 4",
        cols: &[
            ("issue_id", "bigint"),
            ("key", "text"),
            ("value", "text"),
            ("day", "date"),
            ("count", "bigint"),
        ],
        key: &["issue_id", "key", "value", "day"],
    },
    Spec {
        table: "issue_hourly",
        source: "SELECT issue_id, date_trunc('hour', date) AS hour, sum(count)::bigint AS count
                 FROM issue_events_issueaggregate GROUP BY 1, 2",
        cols: &[("issue_id", "bigint"), ("hour", "timestamptz"), ("count", "bigint")],
        key: &["issue_id", "hour"],
    },
];

/// Tablas con id generado: su secuencia se ajusta al final.
const IDENTITY_TABLES: &[&str] = &[
    "users",
    "organizations",
    "organization_users",
    "teams",
    "projects",
    "project_keys",
    "api_tokens",
    "environments",
    "releases",
    "issues",
    "comments",
    "user_reports",
];

fn q(ident: &str) -> String {
    format!("\"{ident}\"")
}

/// Upsert desde un arreglo JSON: inserta lo nuevo, actualiza solo lo que cambió y cuenta las dos cosas.
fn upsert_sql(spec: &Spec) -> String {
    let defs = spec
        .cols
        .iter()
        .map(|(c, t)| format!("{} {t}", q(c)))
        .collect::<Vec<_>>()
        .join(", ");
    let names = spec.cols.iter().map(|(c, _)| q(c)).collect::<Vec<_>>().join(", ");
    let key = spec.key.iter().map(|c| q(c)).collect::<Vec<_>>().join(", ");
    let rest: Vec<&str> = spec
        .cols
        .iter()
        .map(|(c, _)| *c)
        .filter(|c| !spec.key.contains(c))
        .collect();
    let conflict = if rest.is_empty() {
        "DO NOTHING".to_string()
    } else {
        let sets = rest
            .iter()
            .map(|c| format!("{0} = EXCLUDED.{0}", q(c)))
            .collect::<Vec<_>>()
            .join(", ");
        let old = rest
            .iter()
            .map(|c| format!("t.{}", q(c)))
            .collect::<Vec<_>>()
            .join(", ");
        let new = rest
            .iter()
            .map(|c| format!("EXCLUDED.{}", q(c)))
            .collect::<Vec<_>>()
            .join(", ");
        format!("DO UPDATE SET {sets} WHERE ROW({old}) IS DISTINCT FROM ROW({new})")
    };
    format!(
        "WITH up AS (INSERT INTO {table} AS t ({names}) SELECT {names} FROM jsonb_to_recordset($1::jsonb) AS x({defs})
         ON CONFLICT ({key}) {conflict} RETURNING (xmax = 0) AS ins)
         SELECT count(*) FILTER (WHERE ins), count(*) FILTER (WHERE NOT ins) FROM up",
        table = q(spec.table)
    )
}

/// Filas nuevas y actualizadas de una tabla en una pasada.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Counts {
    pub new: i64,
    pub updated: i64,
}

#[derive(Debug, Default)]
pub struct ImportReport {
    pub tables: Vec<(&'static str, Counts)>,
    pub warnings: Vec<String>,
}

impl ImportReport {
    pub fn total(&self) -> Counts {
        self.tables.iter().fold(Counts::default(), |a, (_, c)| Counts {
            new: a.new + c.new,
            updated: a.updated + c.updated,
        })
    }
}

impl fmt::Display for ImportReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for w in &self.warnings {
            writeln!(f, "aviso: {w}")?;
        }
        for (t, c) in &self.tables {
            writeln!(f, "{t}: {} nuevas, {} actualizadas", c.new, c.updated)?;
        }
        let t = self.total();
        write!(f, "total: {} nuevas, {} actualizadas", t.new, t.updated)
    }
}

/// Hora de un UUIDv7 (los 48 bits altos son milisegundos Unix).
pub fn uuid7_time(id: &Uuid) -> Option<DateTime<Utc>> {
    if id.get_version_num() != 7 {
        return None;
    }
    let ms = (id.as_u128() >> 80) as i64;
    Utc.timestamp_millis_opt(ms).single()
}

/// El UUIDv7 más chico de un milisegundo (para leer «desde» una hora).
pub fn uuid7_floor(ms: u64) -> Uuid {
    Uuid::from_u128((u128::from(ms) << 80) | (0x7u128 << 76) | (0x8u128 << 60))
}

async fn copy(src: &Source, store: &Store, spec: &Spec) -> Result<Counts, Error> {
    let rows = src.rows(spec.source).await?;
    let sql = upsert_sql(spec);
    let c = store.pool().get().await?;
    let stmt = c.prepare_typed(&sql, &[Type::TEXT]).await?;
    let mut counts = Counts::default();
    for chunk in rows.chunks(BATCH) {
        let r = c.query_one(&stmt, &[&Value::Array(chunk.to_vec()).to_string()]).await?;
        counts.new += r.get::<_, i64>(0);
        counts.updated += r.get::<_, i64>(1);
    }
    Ok(counts)
}

/// Importa (o pone al día) la base de rabbit-tracer desde GlitchTip.
pub async fn import(src: &Source, store: &Store) -> Result<ImportReport, Error> {
    let mut report = ImportReport {
        warnings: src.warnings.clone(),
        ..Default::default()
    };
    guard_target(src, store).await?;
    for spec in SPECS {
        report.tables.push((spec.table, copy(src, store, spec).await?));
    }
    report.tables.push(("events", import_events(src, store).await?));
    let (mfa, mfa_warnings) = import_mfa(src, store).await?;
    report.tables.push(("user_totp", mfa));
    report.warnings.extend(mfa_warnings);
    for spec in AGGREGATES {
        report.tables.push((spec.table, copy(src, store, spec).await?));
    }
    let c = store.pool().get().await?;
    for t in IDENTITY_TABLES {
        c.execute(
            &format!(
                "SELECT setval(pg_get_serial_sequence('{t}', 'id'), coalesce((SELECT max(id) FROM {t}), 0) + 1, false)"
            ),
            &[],
        )
        .await?;
    }
    c.execute(
        "INSERT INTO import_state (key, value) VALUES ('glitchtip.last_import', now()::text)
         ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value, updated = now()",
        &[],
    )
    .await?;
    Ok(report)
}

/// Códigos de recuperación de allauth que siguen vigentes o ya se gastaron: `migrated_codes` (solo los vigentes) o la
/// semilla con su máscara de usados.
fn allauth_codes(data: &Value) -> Vec<(String, bool)> {
    if let Some(list) = data["migrated_codes"].as_array() {
        return list
            .iter()
            .filter_map(Value::as_str)
            .map(|c| (c.to_string(), false))
            .collect();
    }
    let Some(seed) = data["seed"].as_str() else {
        return vec![];
    };
    let mask = data["used_mask"].as_u64().unwrap_or(0);
    rt_store::totp::allauth_recovery_codes(seed)
        .into_iter()
        .enumerate()
        .map(|(i, c)| (c, mask & (1 << i) != 0))
        .collect()
}

/// Secreto TOTP y códigos de recuperación (código, ya usado) de un usuario de allauth.
type AllauthMfa = (Option<String>, Vec<(String, bool)>);

/// Segundo factor de allauth (`mfa_authenticator`): TOTP y códigos de recuperación. Las llaves de seguridad
/// (WebAuthn) no se migran y se avisa.
async fn import_mfa(src: &Source, store: &Store) -> Result<(Counts, Vec<String>), Error> {
    let rows = src
        .rows("SELECT user_id, type, data FROM mfa_authenticator ORDER BY user_id, type")
        .await?;
    let mut by_user: BTreeMap<i64, AllauthMfa> = BTreeMap::new();
    let mut webauthn = 0;
    for r in &rows {
        let user = r["user_id"].as_i64().unwrap_or_default();
        match r["type"].as_str() {
            Some("totp") => by_user.entry(user).or_default().0 = r["data"]["secret"].as_str().map(str::to_string),
            Some("recovery_codes") => by_user.entry(user).or_default().1 = allauth_codes(&r["data"]),
            _ => webauthn += 1,
        }
    }
    let mut counts = Counts::default();
    for (user, (secret, codes)) in by_user {
        // Sin TOTP, los códigos de recuperación solos no sirven de nada en allauth.
        let Some(secret) = secret else { continue };
        let (new, updated) = store.import_totp(user, &secret, &codes).await?;
        counts.new += i64::from(new);
        counts.updated += i64::from(updated);
    }
    let mut warnings = vec![];
    if webauthn > 0 {
        warnings.push(format!(
            "no se migran las llaves de seguridad (WebAuthn): {webauthn}; esos usuarios entran con contraseña y TOTP si lo tienen"
        ));
    }
    Ok((counts, warnings))
}

/// La base destino debe estar vacía o venir de importaciones anteriores: no se pisan organizaciones propias con el
/// mismo id.
async fn guard_target(src: &Source, store: &Store) -> Result<(), Error> {
    let c = store.pool().get().await?;
    let imported = c
        .query_opt("SELECT 1 FROM import_state WHERE key = 'glitchtip.last_import'", &[])
        .await?
        .is_some();
    if imported {
        return Ok(());
    }
    let ours: Vec<(i64, String)> = c
        .query("SELECT id, slug FROM organizations ORDER BY id", &[])
        .await?
        .iter()
        .map(|r| (r.get(0), r.get(1)))
        .collect();
    if ours.is_empty() {
        return Ok(());
    }
    let theirs: BTreeSet<(i64, String)> = src
        .db
        .query("SELECT id::bigint, slug::text FROM organizations_ext_organization", &[])
        .await
        .map_err(from_source)?
        .iter()
        .map(|r| (r.get(0), r.get(1)))
        .collect();
    let foreign: Vec<String> = ours
        .iter()
        .filter(|o| !theirs.contains(o))
        .map(|(id, slug)| format!("{slug} (id {id})"))
        .collect();
    if foreign.is_empty() {
        Ok(())
    } else {
        Err(Error::Schema(format!(
            "la base destino tiene organizaciones que no vienen de este GlitchTip: {}; importa a una base vacía",
            foreign.join(", ")
        )))
    }
}

const EVENT_COLS: &[(&str, &str)] = &[
    ("id", "uuid"),
    ("event_id", "uuid"),
    ("project_id", "bigint"),
    ("issue_id", "bigint"),
    ("received", "timestamptz"),
    ("timestamp", "timestamptz"),
    ("type", "smallint"),
    ("level", "smallint"),
    ("title", "text"),
    ("transaction", "text"),
    ("release_id", "bigint"),
    ("environment", "text"),
    ("data", "jsonb"),
    ("tags", "jsonb"),
    ("hashes", "text[]"),
];

async fn import_events(src: &Source, store: &Store) -> Result<Counts, Error> {
    let c = store.pool().get().await?;
    let watermark: Option<Uuid> = c
        .query_opt("SELECT value FROM import_state WHERE key = $1", &[&WATERMARK_KEY])
        .await?
        .and_then(|r| Uuid::parse_str(r.get::<_, &str>(0)).ok());
    let mut from = match watermark.and_then(|w| uuid7_time(&w)) {
        Some(t) => uuid7_floor((t.timestamp_millis() as u64).saturating_sub(WATERMARK_LAG_MS)),
        None => Uuid::nil(),
    };
    let read = src
        .db
        .prepare_typed(
            "SELECT to_jsonb(t) FROM (
                SELECT e.id, e.event_id, i.project_id, e.issue_id, e.\"timestamp\", e.type, e.level, e.title,
                       e.\"transaction\", e.release_id, nullif(e.data->>'environment', '') AS environment, e.data,
                       e.tags, e.hashes
                FROM issue_events_issueevent e JOIN issue_events_issue i ON i.id = e.issue_id
                WHERE e.id > $1::uuid ORDER BY e.id LIMIT $2::bigint) t",
            &[Type::TEXT, Type::TEXT],
        )
        .await
        .map_err(from_source)?;
    let defs = EVENT_COLS
        .iter()
        .map(|(c, t)| format!("{} {t}", q(c)))
        .collect::<Vec<_>>()
        .join(", ");
    let names = EVENT_COLS.iter().map(|(c, _)| q(c)).collect::<Vec<_>>().join(", ");
    let write = c
        .prepare_typed(
            &format!(
                "WITH ins AS (
                    INSERT INTO events ({names}) SELECT {names} FROM jsonb_to_recordset($1::jsonb) AS x({defs})
                    ON CONFLICT DO NOTHING RETURNING project_id, event_id, received, type),
                 ids AS (
                    INSERT INTO event_ids (project_id, event_id, received)
                    SELECT project_id, event_id, received FROM ins ON CONFLICT DO NOTHING),
                 stats AS (
                    INSERT INTO stats_hourly (project_id, hour, category, outcome, reason, count)
                    SELECT project_id, date_trunc('hour', received),
                           CASE type WHEN 1 THEN 'error' WHEN 2 THEN 'security' ELSE 'default' END, 'accepted', '',
                           count(*)
                    FROM ins GROUP BY 1, 2, 3
                    ON CONFLICT (project_id, hour, category, outcome, reason)
                    DO UPDATE SET count = stats_hourly.count + EXCLUDED.count)
                 SELECT count(*) FROM ins"
            ),
            &[Type::TEXT],
        )
        .await?;
    let mut counts = Counts::default();
    let mut last: Option<Uuid> = watermark;
    loop {
        let rows = src
            .db
            .query(&read, &[&from.to_string(), &EVENT_BATCH.to_string()])
            .await
            .map_err(from_source)?;
        if rows.is_empty() {
            break;
        }
        let mut batch = Vec::with_capacity(rows.len());
        let (mut lo, mut hi): (Option<DateTime<Utc>>, Option<DateTime<Utc>>) = (None, None);
        for r in &rows {
            let mut v: Value = r.get(0);
            let id = v["id"]
                .as_str()
                .and_then(|s| Uuid::parse_str(s).ok())
                .ok_or_else(|| Error::Schema("evento sin id UUID en el origen".into()))?;
            let received =
                uuid7_time(&id).ok_or_else(|| Error::Schema(format!("el id {id} del evento no es un UUIDv7")))?;
            lo = Some(lo.map_or(received, |l| l.min(received)));
            hi = Some(hi.map_or(received, |h| h.max(received)));
            v["received"] = json!(received.to_rfc3339());
            from = id;
            batch.push(v);
        }
        if let (Some(lo), Some(hi)) = (lo, hi) {
            store.ensure_partitions_between(lo, hi).await?;
        }
        let n: i64 = c.query_one(&write, &[&Value::Array(batch).to_string()]).await?.get(0);
        counts.new += n;
        last = Some(match last {
            Some(l) if l > from => l,
            _ => from,
        });
    }
    if let Some(w) = last {
        c.execute(
            "INSERT INTO import_state (key, value) VALUES ($1, $2)
             ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value, updated = now()",
            &[&WATERMARK_KEY, &w.to_string()],
        )
        .await?;
    }
    Ok(counts)
}

// ---------- Comparación ----------

/// Resultado de `compare`: líneas para mostrar y número de diferencias.
#[derive(Debug, Default)]
pub struct CompareReport {
    pub lines: Vec<String>,
    pub differences: usize,
}

impl CompareReport {
    fn ok(&mut self, s: String) {
        self.lines.push(s);
    }
    fn diff(&mut self, s: String) {
        self.differences += 1;
        if self.differences <= 50 {
            self.lines.push(format!("DIFERENCIA: {s}"));
        }
    }
}

impl fmt::Display for CompareReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for l in &self.lines {
            writeln!(f, "{l}")?;
        }
        if self.differences > 50 {
            writeln!(f, "… y {} diferencias más", self.differences - 50)?;
        }
        write!(f, "diferencias: {}", self.differences)
    }
}

async fn target_rows(store: &Store, sql: &str) -> Result<Vec<Value>, Error> {
    Ok(store
        .rows_json(&format!("SELECT to_jsonb(t) AS r FROM ({sql}) t"), &[])
        .await?
        .into_iter()
        .map(|mut v| v["r"].take())
        .collect())
}

fn by_key(rows: Vec<Value>, key: &str) -> BTreeMap<String, Value> {
    rows.into_iter().map(|v| (v[key].to_string(), v)).collect()
}

/// Compara el origen con lo importado (PLAN 5, verificación, pasos 1 a 4).
/// Eventos de la muestra por consulta (compare).
const SAMPLE_CHUNK: usize = 500;

pub async fn compare(src: &Source, store: &Store, sample: usize) -> Result<CompareReport, Error> {
    let mut rep = CompareReport::default();
    // 1. Conteos por tabla.
    let pairs: &[(&str, &str, &str)] = &[
        (
            "usuarios",
            "SELECT count(*) FROM users_user",
            "SELECT count(*) FROM users",
        ),
        (
            "organizaciones",
            "SELECT count(*) FROM organizations_ext_organization",
            "SELECT count(*) FROM organizations",
        ),
        (
            "miembros",
            "SELECT count(*) FROM organizations_ext_organizationuser",
            "SELECT count(*) FROM organization_users",
        ),
        (
            "equipos",
            "SELECT count(*) FROM teams_team",
            "SELECT count(*) FROM teams",
        ),
        (
            "proyectos",
            "SELECT count(*) FROM projects_project",
            "SELECT count(*) FROM projects",
        ),
        (
            "llaves",
            "SELECT count(*) FROM projects_projectkey",
            "SELECT count(*) FROM project_keys",
        ),
        (
            "tokens",
            "SELECT count(*) FROM api_tokens_apitoken",
            "SELECT count(*) FROM api_tokens",
        ),
        (
            "entornos",
            "SELECT count(*) FROM environments_environment",
            "SELECT count(*) FROM environments",
        ),
        (
            "releases",
            "SELECT count(*) FROM releases_release",
            "SELECT count(*) FROM releases",
        ),
        (
            "issues",
            "SELECT count(*) FROM issue_events_issue",
            "SELECT count(*) FROM issues",
        ),
        (
            "hashes",
            "SELECT count(*) FROM issue_events_issuehash",
            "SELECT count(*) FROM issue_hashes",
        ),
        (
            "eventos",
            "SELECT count(*) FROM issue_events_issueevent",
            "SELECT count(*) FROM events",
        ),
        (
            "comentarios",
            "SELECT count(*) FROM issue_events_comment",
            "SELECT count(*) FROM comments",
        ),
        (
            "reportes de usuario",
            "SELECT count(*) FROM issue_events_userreport",
            "SELECT count(*) FROM user_reports",
        ),
    ];
    let c = store.pool().get().await?;
    for (label, s, t) in pairs {
        let a: i64 = src.db.query_one(*s, &[]).await.map_err(from_source)?.get(0);
        let b: i64 = c.query_one(*t, &[]).await?.get(0);
        if a == b {
            rep.ok(format!("{label}: {a} = {b}"));
        } else {
            rep.diff(format!("{label}: GlitchTip {a}, rabbit-tracer {b}"));
        }
    }
    // Por proyecto: issues y eventos.
    let per_project_src = by_key(
        src.rows(
            "SELECT p.id, (SELECT count(*) FROM issue_events_issue i WHERE i.project_id = p.id) AS issues,
                    (SELECT count(*) FROM issue_events_issueevent e JOIN issue_events_issue i ON i.id = e.issue_id
                     WHERE i.project_id = p.id) AS events
             FROM projects_project p",
        )
        .await?,
        "id",
    );
    let per_project_dst = by_key(
        target_rows(
            store,
            "SELECT p.id, (SELECT count(*) FROM issues i WHERE i.project_id = p.id) AS issues,
                    (SELECT count(*) FROM events e WHERE e.project_id = p.id) AS events
             FROM projects p",
        )
        .await?,
        "id",
    );
    compare_maps(&mut rep, "proyecto", &per_project_src, &per_project_dst);
    // Proyectos y llaves campo por campo (de ellos dependen los DSN y las URL).
    let fields: &[(&str, &str, &str, &str)] = &[
        (
            "proyecto",
            "SELECT id, organization_id::bigint AS organization_id, slug, name, platform, is_deleted FROM projects_project",
            "SELECT id, organization_id, slug, name, platform, is_deleted FROM projects",
            "id",
        ),
        (
            "llave",
            "SELECT id, project_id, public_key, is_active, rate_limit_count::int AS rate_limit_count,
                    rate_limit_window::int AS rate_limit_window FROM projects_projectkey",
            "SELECT id, project_id, public_key, is_active, rate_limit_count, rate_limit_window FROM project_keys",
            "id",
        ),
        (
            "organización",
            "SELECT id::bigint AS id, slug, name, is_accepting_events, is_deleted FROM organizations_ext_organization",
            "SELECT id, slug, name, is_accepting_events, is_deleted FROM organizations",
            "id",
        ),
        (
            "tags de issue",
            "SELECT t.issue_id || '/' || k.key || '/' || v.value AS k, sum(t.count)::bigint AS count
             FROM issue_events_issuetag t JOIN issue_events_tagkey k ON k.id = t.tag_key_id
             JOIN issue_events_tagvalue v ON v.id = t.tag_value_id GROUP BY 1",
            "SELECT issue_id || '/' || key || '/' || value AS k, sum(count)::bigint AS count FROM issue_tag_counts GROUP BY 1",
            "k",
        ),
        (
            "issue por hora",
            "SELECT issue_id || '/' || extract(epoch FROM date_trunc('hour', date))::bigint AS k, sum(count)::bigint AS count
             FROM issue_events_issueaggregate GROUP BY 1",
            "SELECT issue_id || '/' || extract(epoch FROM hour)::bigint AS k, sum(count)::bigint AS count
             FROM issue_hourly GROUP BY 1",
            "k",
        ),
        (
            "comentario",
            "SELECT id, issue_id, user_id, text FROM issue_events_comment",
            "SELECT id, issue_id, user_id, text FROM comments",
            "id",
        ),
    ];
    for (what, s_sql, t_sql, key) in fields {
        let a = by_key(src.rows(s_sql).await?, key);
        let b = by_key(target_rows(store, t_sql).await?, key);
        let before = rep.differences;
        compare_maps(&mut rep, what, &a, &b);
        if rep.differences == before {
            rep.ok(format!("{what}: {} filas iguales", a.len()));
        }
    }
    // Segundo factor: el mismo secreto y los mismos códigos de recuperación vigentes (como sha256).
    let mut mfa_src: BTreeMap<String, Value> = BTreeMap::new();
    let mut codes_src: BTreeMap<i64, Vec<String>> = BTreeMap::new();
    for r in src
        .rows("SELECT user_id, type, data FROM mfa_authenticator WHERE type IN ('totp', 'recovery_codes')")
        .await?
    {
        let user = r["user_id"].as_i64().unwrap_or_default();
        if r["type"] == "totp" {
            mfa_src.insert(user.to_string(), serde_json::json!({"secret": r["data"]["secret"]}));
        } else {
            codes_src.insert(
                user,
                allauth_codes(&r["data"])
                    .into_iter()
                    .filter(|(_, used)| !used)
                    .map(|(c, _)| rt_store::sha256_hex(&c))
                    .collect(),
            );
        }
    }
    for (user, v) in mfa_src.iter_mut() {
        let mut codes = codes_src
            .remove(&user.parse::<i64>().unwrap_or_default())
            .unwrap_or_default();
        codes.sort();
        v["codes"] = serde_json::json!(codes);
    }
    let mfa_dst = by_key(
        target_rows(
            store,
            "SELECT t.user_id::text AS user_id, jsonb_build_object('secret', t.secret, 'codes',
                    coalesce((SELECT jsonb_agg(c.code_hash ORDER BY c.code_hash) FROM user_recovery_codes c
                              WHERE c.user_id = t.user_id AND c.used IS NULL), '[]')) AS v
             FROM user_totp t",
        )
        .await?
        .into_iter()
        .map(|r| serde_json::json!({"user_id": r["user_id"], "secret": r["v"]["secret"], "codes": r["v"]["codes"]}))
        .collect(),
        "user_id",
    );
    let mfa_src = by_key(
        mfa_src
            .into_iter()
            .map(|(k, v)| serde_json::json!({"user_id": k, "secret": v["secret"], "codes": v["codes"]}))
            .collect(),
        "user_id",
    );
    let before = rep.differences;
    compare_maps(&mut rep, "segundo factor", &mfa_src, &mfa_dst);
    if rep.differences == before {
        rep.ok(format!("segundo factor: {} usuarios iguales", mfa_src.len()));
    }
    // 2. Cada issue.
    let issues_src = by_key(
        src.rows(
            "SELECT i.id, i.project_id, i.short_id, i.title, i.culprit, x.level, x.status, x.count::bigint AS count,
                    (extract(epoch FROM i.first_seen) * 1000000)::bigint AS first_seen,
                    (extract(epoch FROM x.last_seen) * 1000000)::bigint AS last_seen, i.is_deleted,
                    (SELECT coalesce(jsonb_agg(h.value::text ORDER BY h.value::text), '[]')
                     FROM issue_events_issuehash h WHERE h.issue_id = i.id) AS hashes
             FROM issue_events_issue i LEFT JOIN issue_events_issueindex x ON x.issue_id = i.id",
        )
        .await?,
        "id",
    );
    let issues_dst = by_key(
        target_rows(
            store,
            "SELECT i.id, i.project_id, i.short_id, i.title, i.culprit, i.level, i.status, i.count,
                    (extract(epoch FROM i.first_seen) * 1000000)::bigint AS first_seen,
                    (extract(epoch FROM i.last_seen) * 1000000)::bigint AS last_seen, i.is_deleted,
                    (SELECT coalesce(jsonb_agg(h.value::text ORDER BY h.value::text), '[]')
                     FROM issue_hashes h WHERE h.issue_id = i.id) AS hashes
             FROM issues i",
        )
        .await?,
        "id",
    );
    let before = rep.differences;
    compare_maps(&mut rep, "issue", &issues_src, &issues_dst);
    if rep.differences == before {
        rep.ok(format!(
            "issues: las {} iguales en título, culprit, nivel, estado, contador, fechas y hashes",
            issues_src.len()
        ));
    }
    // 3. Muestra de eventos.
    let ids: Vec<Uuid> = src
        .db
        .query("SELECT id FROM issue_events_issueevent ORDER BY id", &[])
        .await
        .map_err(from_source)?
        .iter()
        .map(|r| r.get(0))
        .collect();
    let step = ids.len().div_ceil(sample.max(1)).max(1);
    let chosen: Vec<String> = ids.iter().step_by(step).map(Uuid::to_string).collect();
    // 4. Agrupación. Obligatorio: el hash de cada evento lleva a su issue en `issue_hashes` (así la agrupación sigue
    // tras la migración). Informativo: cuántos hashes se recalculan con gt1 desde la copia guardada; GlitchTip no
    // guarda el `fingerprint` del SDK y limpia algunos campos al guardar, así que no todos se pueden recalcular. La
    // igualdad de gt1 con GlitchTip sobre los eventos originales la prueba la fase 1 (compat/diff/grouping-*.json).
    let hash_issue: BTreeMap<String, i64> = target_rows(
        store,
        "SELECT replace(value::text, '-', '') AS h, issue_id FROM issue_hashes",
    )
    .await?
    .into_iter()
    .filter_map(|v| Some((v["h"].as_str()?.to_string(), v["issue_id"].as_i64()?)))
    .collect();
    // Pasos 3 y 4 por tandas: memoria acotada en este proceso y en los dos Postgres, sea cual sea la muestra.
    let (before_events, mut before_grouping) = (rep.differences, 0);
    let (mut compared, mut recomputed, mut not_recomputable) = (0usize, 0usize, Vec::new());
    for chunk in chosen.chunks(SAMPLE_CHUNK) {
        let list = chunk.iter().map(|i| format!("'{i}'")).collect::<Vec<_>>().join(",");
        let events_src = by_key(
            src.rows(&format!(
                "SELECT e.id, e.event_id, e.issue_id, e.type, e.title, e.level, e.tags, e.data, e.hashes, e.\"transaction\"
                 FROM issue_events_issueevent e WHERE e.id IN ({list})"
            ))
            .await?,
            "id",
        );
        let events_dst = by_key(
            target_rows(
                store,
                &format!(
                    "SELECT e.id, e.event_id, e.issue_id, e.type, e.title, e.level, e.tags, e.data, e.hashes, e.\"transaction\"
                     FROM events e WHERE e.id IN ({list})"
                ),
            )
            .await?,
            "id",
        );
        compare_maps(&mut rep, "evento", &events_src, &events_dst);
        compared += events_src.len();
        let before = rep.differences;
        for e in events_src.values() {
            let stored = e["hashes"]
                .get(0)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let issue = e["issue_id"].as_i64();
            if hash_issue.get(&stored).copied() != issue {
                rep.diff(format!(
                    "evento {}: el hash {stored} no lleva a la issue {issue:?}",
                    e["id"]
                ));
            }
            if regroup(e).as_deref() == Some(stored.as_str()) {
                recomputed += 1;
            } else {
                not_recomputable.push(e["title"].as_str().unwrap_or_default().to_string());
            }
        }
        before_grouping += rep.differences - before;
    }
    if rep.differences - before_grouping == before_events {
        rep.ok(format!(
            "eventos: muestra de {compared} de {} iguales (event_id, issue, tipo, título, nivel, tags, data y hashes)",
            ids.len()
        ));
    }
    if before_grouping == 0 {
        rep.ok(format!(
            "agrupación: los {} hashes de la muestra llevan a su issue migrada",
            compared
        ));
    }
    let mut titles: Vec<(String, usize)> = Vec::new();
    for t in &not_recomputable {
        match titles.iter_mut().find(|(x, _)| x == t) {
            Some((_, n)) => *n += 1,
            None => titles.push((t.clone(), 1)),
        }
    }
    rep.ok(format!(
        "agrupación (informativo): {recomputed} de {} hashes recalculados con gt1 desde la copia guardada; {} no se \
         pueden recalcular (fingerprint del SDK o campos que GlitchTip limpia al guardar){}",
        compared,
        not_recomputable.len(),
        if titles.is_empty() {
            String::new()
        } else {
            format!(
                ": {}",
                titles
                    .iter()
                    .take(10)
                    .map(|(t, n)| format!("«{}» ×{n}", short(&json!(t)).trim_matches('"')))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        }
    ));
    Ok(rep)
}

/// Hash `gt1` de un evento guardado por GlitchTip (su `data`).
pub fn regroup(event: &Value) -> Option<String> {
    let data = &event["data"];
    if event["type"].as_i64() == Some(2) {
        let csp = &data["csp"];
        let text = |k: &str| csp[k].as_str().unwrap_or_default().to_string();
        let (title, culprit) = rt_grouping::csp_title(&text("effective_directive"), &text("blocked_uri"));
        return Some(rt_grouping::hash(&title, &culprit, rt_grouping::EventType::Csp, None));
    }
    // GlitchTip guarda `transaction` en su columna y no en `data`; gt1 la usa para el culprit.
    let mut raw = data.clone();
    if let (Some(obj), Some(t)) = (raw.as_object_mut(), event["transaction"].as_str()) {
        obj.entry("transaction").or_insert_with(|| json!(t));
    }
    let ev = rt_protocol::event::normalize(&raw).ok()?;
    Some(rt_grouping::gt1(&ev).hash)
}

fn compare_maps(rep: &mut CompareReport, what: &str, a: &BTreeMap<String, Value>, b: &BTreeMap<String, Value>) {
    for (k, va) in a {
        match b.get(k) {
            None => rep.diff(format!("{what} {k}: falta en rabbit-tracer")),
            Some(vb) if va != vb => {
                let fields: Vec<String> = match (va.as_object(), vb.as_object()) {
                    (Some(x), Some(y)) => x
                        .iter()
                        .filter(|(f, v)| y.get(*f) != Some(*v))
                        .map(|(f, v)| {
                            let w = y.get(f).cloned().unwrap_or(Value::Null);
                            format!("{f}: {} ≠ {}", short(v), short(&w))
                        })
                        .collect(),
                    _ => vec![],
                };
                rep.diff(format!("{what} {k}: {}", fields.join("; ")));
            }
            Some(_) => {}
        }
    }
    for k in b.keys().filter(|k| !a.contains_key(*k)) {
        rep.diff(format!("{what} {k}: sobra en rabbit-tracer"));
    }
}

fn short(v: &Value) -> String {
    let s = v.to_string();
    if s.chars().count() > 160 {
        format!("{}…", s.chars().take(160).collect::<String>())
    } else {
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uuid7_time_and_floor() {
        let id = Uuid::parse_str("01a24f86-2ea6-7b35-ae5f-3464cde46854").unwrap();
        let t = uuid7_time(&id).unwrap();
        assert_eq!(t.timestamp_millis(), 0x01a2_4f86_2ea6);
        let floor = uuid7_floor(0x01a2_4f86_2ea6);
        assert!(floor < id);
        assert_eq!(uuid7_time(&floor), Some(t));
        assert_eq!(floor.get_version_num(), 7);
        assert!(uuid7_time(&Uuid::nil()).is_none());
    }

    #[test]
    fn upsert_only_touches_changed_rows() {
        let sql = upsert_sql(&SPECS[1]);
        assert!(sql.contains("ON CONFLICT (\"id\") DO UPDATE SET"));
        assert!(sql.contains("WHERE ROW(t.\"slug\""));
        assert!(sql.contains("IS DISTINCT FROM ROW(EXCLUDED.\"slug\""));
        let pairs = SPECS.iter().find(|s| s.table == "team_members").unwrap();
        assert!(upsert_sql(pairs).contains("ON CONFLICT (\"team_id\", \"organization_user_id\") DO NOTHING"));
    }

    #[test]
    fn every_spec_names_its_key_columns() {
        for s in SPECS.iter().chain(AGGREGATES) {
            for k in s.key {
                assert!(
                    s.cols.iter().any(|(c, _)| c == k),
                    "{}: la llave {k} no está en las columnas",
                    s.table
                );
            }
        }
    }

    #[test]
    fn report_lines() {
        let r = ImportReport {
            tables: vec![
                ("users", Counts { new: 1, updated: 0 }),
                ("events", Counts { new: 3, updated: 0 }),
            ],
            warnings: vec!["no se migra uptime_monitor: 2 filas".into()],
        };
        assert_eq!(
            r.to_string(),
            "aviso: no se migra uptime_monitor: 2 filas\nusers: 1 nuevas, 0 actualizadas\nevents: 3 nuevas, 0 actualizadas\ntotal: 4 nuevas, 0 actualizadas"
        );
    }
}
