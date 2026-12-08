//! Guardado de un lote de eventos ya procesados (título, culprit, hash y tags calculados por `rt-grouping`).
//!
//! Orden de pasos y de candados, igual en todas las transacciones para que dos lotes concurrentes no se interbloqueen:
//! deduplicación (`event_ids`), proyectos, releases, entornos, contadores e issues nuevas, issues existentes, eventos,
//! tags y estadísticas. Dentro de cada paso, las filas van ordenadas por su clave.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::time::Duration;

use chrono::{DateTime, DurationRound, NaiveDate, TimeDelta, Utc};
use serde_json::Value;
use tokio_postgres::Transaction;
use uuid::{NoContext, Timestamp, Uuid};

use crate::{Error, Store};

const RESOLVED: i16 = 1;
const SEARCH_MAX_LEXEMES: i32 = 3800;
const MAX_ENVIRONMENT: usize = 255;
const MAX_ATTEMPTS: u32 = 6;

/// Un evento listo para guardar.
#[derive(Debug, Clone)]
pub struct NewEvent {
    pub project_id: i64,
    pub organization_id: i64,
    pub event_id: Uuid,
    pub received: DateTime<Utc>,
    pub timestamp: DateTime<Utc>,
    /// 0 default, 1 error, 2 csp.
    pub event_type: i16,
    /// 0 sample .. 5 fatal; ya con el valor por defecto aplicado.
    pub level: i16,
    pub title: String,
    pub culprit: Option<String>,
    pub metadata: Value,
    pub hash: Uuid,
    pub data: Value,
    /// Tags del evento tal como se guardan en su JSON (sin truncar).
    pub tags: Value,
    /// Pares para las tablas de agregados, ya truncados a 255.
    pub tag_index: Vec<(String, String)>,
    pub release: Option<String>,
    pub environment: Option<String>,
    pub search_text: String,
}

/// Un contador de resultados por proyecto, hora, categoría, resultado y causa.
#[derive(Debug, Clone)]
pub struct Outcome {
    pub project_id: i64,
    pub hour: DateTime<Utc>,
    pub category: &'static str,
    pub outcome: &'static str,
    pub reason: String,
    pub count: i64,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct BatchSummary {
    pub stored: usize,
    pub duplicates: usize,
    pub issues_created: usize,
    pub regressed: usize,
    /// Entregas de alertas creadas por el lote.
    pub alerts: u64,
}

fn hour_of(t: DateTime<Utc>) -> DateTime<Utc> {
    t.duration_trunc(TimeDelta::hours(1)).unwrap_or(t)
}

fn category(event_type: i16) -> &'static str {
    match event_type {
        1 => "error",
        2 => "security",
        _ => "default",
    }
}

fn uuid7(t: DateTime<Utc>) -> Uuid {
    let secs = u64::try_from(t.timestamp()).unwrap_or(0);
    Uuid::new_v7(Timestamp::from_unix(NoContext, secs, t.timestamp_subsec_nanos()))
}

struct IssueRef {
    id: i64,
    status: i16,
    resolved_in: Option<i64>,
    created: bool,
}

#[derive(Default)]
struct IssueUpdate {
    count: i64,
    last_seen: Option<DateTime<Utc>>,
    last_release: Option<i64>,
    texts: BTreeSet<String>,
    reopen: bool,
}

impl Store {
    /// Guarda el lote en una transacción. Ante interbloqueo o fallo de serialización repite el lote entero.
    pub async fn write_batch(&self, events: &[NewEvent], outcomes: &[Outcome]) -> Result<BatchSummary, Error> {
        let mut attempt = 0;
        loop {
            attempt += 1;
            match self.write_once(events, outcomes).await {
                Err(e) if e.is_retryable() && attempt < MAX_ATTEMPTS => {
                    tokio::time::sleep(Duration::from_millis(15 * u64::from(attempt))).await;
                }
                other => return other,
            }
        }
    }

    async fn write_once(&self, events: &[NewEvent], outcomes: &[Outcome]) -> Result<BatchSummary, Error> {
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let mut summary = BatchSummary::default();
        let mut extra_outcomes: Vec<Outcome> = Vec::new();

        // 1. Deduplicación: dentro del lote y contra lo ya guardado.
        let mut seen = HashSet::new();
        let first: Vec<bool> = events.iter().map(|e| seen.insert((e.project_id, e.event_id))).collect();
        let unique: Vec<&NewEvent> = events.iter().zip(&first).filter(|(_, f)| **f).map(|(e, _)| e).collect();
        let kept = dedupe(&tx, &unique).await?;
        let mut batch = Vec::with_capacity(unique.len());
        for (e, is_first) in events.iter().zip(first) {
            if is_first && kept.contains(&(e.project_id, e.event_id)) {
                batch.push(e);
                continue;
            }
            summary.duplicates += 1;
            extra_outcomes.push(Outcome {
                project_id: e.project_id,
                hour: hour_of(e.received),
                category: category(e.event_type),
                outcome: "filtered",
                reason: "duplicate".into(),
                count: 1,
            });
        }

        if !batch.is_empty() {
            // 2. Primer evento del proyecto.
            let projects: Vec<i64> = batch
                .iter()
                .map(|e| e.project_id)
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            tx.execute(
                "UPDATE projects SET first_event = now()
                  WHERE id IN (SELECT id FROM projects WHERE id = ANY($1) AND first_event IS NULL ORDER BY id FOR UPDATE)",
                &[&projects],
            )
            .await?;

            // 3. Releases y entornos.
            let releases = upsert_releases(&tx, &batch).await?;
            upsert_environments(&tx, &batch).await?;

            // 4. Issues: existentes por hash, y nuevas en orden de (proyecto, hash).
            let mut issues = lookup_hashes(&tx, &batch).await?;
            let mut first_of: BTreeMap<(i64, Uuid), &NewEvent> = BTreeMap::new();
            for e in &batch {
                if !issues.contains_key(&(e.project_id, e.hash)) {
                    first_of.entry((e.project_id, e.hash)).or_insert(e);
                }
            }
            for (key, e) in first_of {
                let release = e
                    .release
                    .as_ref()
                    .and_then(|r| releases.get(&(e.organization_id, r.clone())))
                    .copied();
                let issue = create_issue(&tx, e, release).await?;
                summary.issues_created += usize::from(issue.created);
                issues.insert(key, issue);
            }

            // 5. Contadores, last_seen, release y búsqueda de cada issue; regresión de las resueltas.
            let mut updates: BTreeMap<i64, IssueUpdate> = BTreeMap::new();
            for e in &batch {
                let issue = &issues[&(e.project_id, e.hash)];
                let release = e
                    .release
                    .as_ref()
                    .and_then(|r| releases.get(&(e.organization_id, r.clone())))
                    .copied();
                let u = updates.entry(issue.id).or_default();
                u.count += 1;
                u.last_seen = u.last_seen.max(Some(e.received));
                if release.is_some() {
                    u.last_release = release;
                }
                if !e.search_text.is_empty() {
                    u.texts.insert(e.search_text.clone());
                }
                // Informe A 6.7: resuelta sin release, o el evento trae un release distinto del de la resolución.
                if !issue.created
                    && issue.status == RESOLVED
                    && (issue.resolved_in.is_none() || release.is_some_and(|r| Some(r) != issue.resolved_in))
                {
                    u.reopen = true;
                }
            }
            summary.regressed = updates.values().filter(|u| u.reopen).count();
            update_issues(&tx, &updates).await?;

            // 6. Eventos.
            insert_events(&tx, &batch, &issues, &releases).await?;
            summary.stored = batch.len();

            // 7. Tags y estadísticas por hora.
            let mut tag_counts: BTreeMap<(i64, String, String, NaiveDate), i64> = BTreeMap::new();
            let mut hourly: BTreeMap<(i64, DateTime<Utc>), i64> = BTreeMap::new();
            for e in &batch {
                let issue = issues[&(e.project_id, e.hash)].id;
                for (k, v) in &e.tag_index {
                    *tag_counts
                        .entry((issue, k.clone(), v.clone(), e.received.date_naive()))
                        .or_default() += 1;
                }
                *hourly.entry((issue, hour_of(e.received))).or_default() += 1;
                extra_outcomes.push(Outcome {
                    project_id: e.project_id,
                    hour: hour_of(e.received),
                    category: category(e.event_type),
                    outcome: "accepted",
                    reason: String::new(),
                    count: 1,
                });
            }
            upsert_tags(&tx, &tag_counts).await?;
            upsert_issue_hourly(&tx, &hourly).await?;

            // 8. Alertas: issue nueva, regresión y pico.
            let created: Vec<i64> = issues.values().filter(|i| i.created).map(|i| i.id).collect();
            let regressed: Vec<i64> = updates.iter().filter(|(_, u)| u.reopen).map(|(id, _)| *id).collect();
            let touched: Vec<(i64, i64)> = issues
                .iter()
                .map(|((project, _), i)| (i.id, *project))
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            summary.alerts = crate::alerts::enqueue(&tx, &created, &regressed, &touched).await?;
        }

        upsert_outcomes(&tx, outcomes.iter().chain(&extra_outcomes)).await?;
        tx.commit().await?;
        Ok(summary)
    }
}

async fn dedupe(tx: &Transaction<'_>, events: &[&NewEvent]) -> Result<HashSet<(i64, Uuid)>, Error> {
    let mut rows: Vec<(i64, Uuid, DateTime<Utc>)> =
        events.iter().map(|e| (e.project_id, e.event_id, e.received)).collect();
    rows.sort_by_key(|r| (r.0, r.1));
    let p: Vec<i64> = rows.iter().map(|r| r.0).collect();
    let id: Vec<Uuid> = rows.iter().map(|r| r.1).collect();
    let rec: Vec<DateTime<Utc>> = rows.iter().map(|r| r.2).collect();
    let kept = tx
        .query(
            "INSERT INTO event_ids (project_id, event_id, received)
             SELECT * FROM unnest($1::bigint[], $2::uuid[], $3::timestamptz[]) ORDER BY 1, 2
             ON CONFLICT DO NOTHING RETURNING project_id, event_id",
            &[&p, &id, &rec],
        )
        .await?;
    Ok(kept.iter().map(|r| (r.get(0), r.get(1))).collect())
}

async fn upsert_releases(tx: &Transaction<'_>, batch: &[&NewEvent]) -> Result<HashMap<(i64, String), i64>, Error> {
    let wanted: BTreeSet<(i64, i64, String)> = batch
        .iter()
        .filter_map(|e| Some((e.organization_id, e.project_id, e.release.clone()?)))
        .collect();
    if wanted.is_empty() {
        return Ok(HashMap::new());
    }
    let pairs: BTreeSet<(i64, String)> = wanted.iter().map(|(o, _, v)| (*o, v.clone())).collect();
    let (orgs, versions): (Vec<i64>, Vec<String>) = pairs.into_iter().unzip();
    tx.execute(
        "INSERT INTO releases (organization_id, version)
         SELECT * FROM unnest($1::bigint[], $2::text[]) ORDER BY 1, 2 ON CONFLICT DO NOTHING",
        &[&orgs, &versions],
    )
    .await?;
    let rows = tx
        .query(
            "SELECT r.id, r.organization_id, r.version FROM releases r
               JOIN unnest($1::bigint[], $2::text[]) k(o, v) ON r.organization_id = k.o AND r.version = k.v",
            &[&orgs, &versions],
        )
        .await?;
    let ids: HashMap<(i64, String), i64> = rows.iter().map(|r| ((r.get(1), r.get(2)), r.get(0))).collect();
    let mut links: Vec<(i64, i64)> = wanted.iter().map(|(o, p, v)| (ids[&(*o, v.clone())], *p)).collect();
    links.sort();
    links.dedup();
    let (rel, proj): (Vec<i64>, Vec<i64>) = links.into_iter().unzip();
    tx.execute(
        "INSERT INTO release_projects (release_id, project_id)
         SELECT * FROM unnest($1::bigint[], $2::bigint[]) ORDER BY 1, 2 ON CONFLICT DO NOTHING",
        &[&rel, &proj],
    )
    .await?;
    Ok(ids)
}

async fn upsert_environments(tx: &Transaction<'_>, batch: &[&NewEvent]) -> Result<(), Error> {
    let wanted: BTreeSet<(i64, i64, String)> = batch
        .iter()
        .filter_map(|e| {
            let name: String = e.environment.as_ref()?.chars().take(MAX_ENVIRONMENT).collect();
            Some((e.organization_id, e.project_id, name))
        })
        .collect();
    if wanted.is_empty() {
        return Ok(());
    }
    let pairs: BTreeSet<(i64, String)> = wanted.iter().map(|(o, _, n)| (*o, n.clone())).collect();
    let (orgs, names): (Vec<i64>, Vec<String>) = pairs.into_iter().unzip();
    tx.execute(
        "INSERT INTO environments (organization_id, name)
         SELECT * FROM unnest($1::bigint[], $2::text[]) ORDER BY 1, 2 ON CONFLICT DO NOTHING",
        &[&orgs, &names],
    )
    .await?;
    let (o, (p, n)): (Vec<i64>, (Vec<i64>, Vec<String>)) = wanted.into_iter().map(|(o, p, n)| (o, (p, n))).unzip();
    tx.execute(
        "INSERT INTO environment_projects (environment_id, project_id)
         SELECT e.id, k.p FROM unnest($1::bigint[], $2::bigint[], $3::text[]) k(o, p, n)
           JOIN environments e ON e.organization_id = k.o AND e.name = k.n
          ORDER BY 1, 2 ON CONFLICT DO NOTHING",
        &[&o, &p, &n],
    )
    .await?;
    Ok(())
}

async fn lookup_hashes(tx: &Transaction<'_>, batch: &[&NewEvent]) -> Result<HashMap<(i64, Uuid), IssueRef>, Error> {
    let keys: BTreeSet<(i64, Uuid)> = batch.iter().map(|e| (e.project_id, e.hash)).collect();
    let (p, h): (Vec<i64>, Vec<Uuid>) = keys.into_iter().unzip();
    let rows = tx
        .query(
            "SELECT h.project_id, h.value, i.id, i.status, i.resolved_in_release_id
               FROM unnest($1::bigint[], $2::uuid[]) k(p, v)
               JOIN issue_hashes h ON h.project_id = k.p AND h.value = k.v
               JOIN issues i ON i.id = h.issue_id",
            &[&p, &h],
        )
        .await?;
    Ok(rows
        .iter()
        .map(|r| {
            (
                (r.get(0), r.get(1)),
                IssueRef {
                    id: r.get(2),
                    status: r.get(3),
                    resolved_in: r.get(4),
                    created: false,
                },
            )
        })
        .collect())
}

/// Crea la issue y su hash. Si otra transacción ganó el mismo `(proyecto, hash)`, se borra la recién creada y se usa
/// la ganadora (el `short_id` consumido queda como hueco, igual que en GlitchTip).
async fn create_issue(tx: &Transaction<'_>, e: &NewEvent, release: Option<i64>) -> Result<IssueRef, Error> {
    let short_id: i64 = tx
        .query_one(
            "INSERT INTO project_counters (project_id, value) VALUES ($1, 1)
             ON CONFLICT (project_id) DO UPDATE SET value = project_counters.value + 1 RETURNING value",
            &[&e.project_id],
        )
        .await?
        .get(0);
    // GlitchTip 6.2.6 nunca escribe `Issue.culprit` (queda NULL; el culprit vive en el evento como `transaction`) y
    // guarda `{}` como metadata cuando el evento no trae.
    let metadata = if e.metadata.is_null() {
        serde_json::json!({})
    } else {
        e.metadata.clone()
    };
    let id: i64 = tx
        .query_one(
            "INSERT INTO issues (project_id, short_id, type, title, culprit, metadata, level, first_seen, last_seen,
                                 first_release_id, last_release_id)
             VALUES ($1, $2, $3, $4, NULL, $5, $6, $7, $7, $8, $8) RETURNING id",
            &[
                &e.project_id,
                &short_id,
                &e.event_type,
                &e.title,
                &metadata,
                &e.level,
                &e.received,
                &release,
            ],
        )
        .await?
        .get(0);
    let won = tx
        .query_opt(
            "INSERT INTO issue_hashes (project_id, value, issue_id) VALUES ($1, $2, $3)
             ON CONFLICT DO NOTHING RETURNING issue_id",
            &[&e.project_id, &e.hash, &id],
        )
        .await?;
    if won.is_some() {
        return Ok(IssueRef {
            id,
            status: 0,
            resolved_in: None,
            created: true,
        });
    }
    tx.execute("DELETE FROM issues WHERE id = $1", &[&id]).await?;
    let row = tx
        .query_one(
            "SELECT i.id, i.status, i.resolved_in_release_id FROM issue_hashes h JOIN issues i ON i.id = h.issue_id
              WHERE h.project_id = $1 AND h.value = $2",
            &[&e.project_id, &e.hash],
        )
        .await?;
    Ok(IssueRef {
        id: row.get(0),
        status: row.get(1),
        resolved_in: row.get(2),
        created: false,
    })
}

async fn update_issues(tx: &Transaction<'_>, updates: &BTreeMap<i64, IssueUpdate>) -> Result<(), Error> {
    let ids: Vec<i64> = updates.keys().copied().collect();
    let counts: Vec<i64> = updates.values().map(|u| u.count).collect();
    let seen: Vec<Option<DateTime<Utc>>> = updates.values().map(|u| u.last_seen).collect();
    let rels: Vec<Option<i64>> = updates.values().map(|u| u.last_release).collect();
    let texts: Vec<String> = updates
        .values()
        .map(|u| u.texts.iter().cloned().collect::<Vec<_>>().join(" "))
        .collect();
    let reopen: Vec<bool> = updates.values().map(|u| u.reopen).collect();
    tx.execute(
        "WITH locked AS (SELECT id FROM issues WHERE id = ANY($1) ORDER BY id FOR UPDATE)
         UPDATE issues t SET
             count = t.count + v.n,
             last_seen = GREATEST(t.last_seen, v.seen),
             last_release_id = COALESCE(v.rel, t.last_release_id),
             search = append_and_limit_tsvector(t.search, v.txt, $7, 'english'::regconfig),
             status = CASE WHEN v.reopen THEN 0 ELSE t.status END,
             resolved_in_release_id = CASE WHEN v.reopen THEN NULL ELSE t.resolved_in_release_id END
           FROM unnest($1::bigint[], $2::bigint[], $3::timestamptz[], $4::bigint[], $5::text[], $6::bool[])
                AS v(id, n, seen, rel, txt, reopen)
          WHERE t.id = v.id AND t.id IN (SELECT id FROM locked)",
        &[&ids, &counts, &seen, &rels, &texts, &reopen, &SEARCH_MAX_LEXEMES],
    )
    .await?;
    Ok(())
}

/// Tope aproximado de datos (JSON de `data` y `tags`) por sentencia `INSERT INTO events`. Postgres arma los arreglos
/// de parámetros y los convierte a `jsonb` en memoria: con lotes de 200 eventos grandes pasaba de 190 MB y el tope del
/// contenedor lo mataba (medido el 7-dic-2026). Con 2 MB por sentencia queda en unas decenas de MB.
const INSERT_MAX_BYTES: usize = 2 << 20;

/// Tamaño del JSON de un valor, sin armar el texto.
fn json_len(v: &Value) -> usize {
    struct Count(usize);
    impl std::io::Write for Count {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0 += b.len();
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut c = Count(0);
    let _ = serde_json::to_writer(&mut c, v);
    c.0
}

/// Parte `sizes` en tramos consecutivos cuya suma no pasa de `max`; un elemento más grande que `max` va solo.
fn chunks_by_size(sizes: &[usize], max: usize) -> Vec<std::ops::Range<usize>> {
    let mut out = Vec::new();
    let (mut start, mut total) = (0, 0);
    for (i, &n) in sizes.iter().enumerate() {
        if i > start && total + n > max {
            out.push(start..i);
            start = i;
            total = 0;
        }
        total += n;
    }
    if start < sizes.len() {
        out.push(start..sizes.len());
    }
    out
}

async fn insert_events(
    tx: &Transaction<'_>,
    batch: &[&NewEvent],
    issues: &HashMap<(i64, Uuid), IssueRef>,
    releases: &HashMap<(i64, String), i64>,
) -> Result<(), Error> {
    let sizes: Vec<usize> = batch.iter().map(|e| json_len(&e.data) + json_len(&e.tags)).collect();
    for r in chunks_by_size(&sizes, INSERT_MAX_BYTES) {
        insert_events_once(tx, &batch[r], issues, releases).await?;
    }
    Ok(())
}

async fn insert_events_once(
    tx: &Transaction<'_>,
    batch: &[&NewEvent],
    issues: &HashMap<(i64, Uuid), IssueRef>,
    releases: &HashMap<(i64, String), i64>,
) -> Result<(), Error> {
    let n = batch.len();
    let mut id = Vec::with_capacity(n);
    let mut event_id = Vec::with_capacity(n);
    let mut project = Vec::with_capacity(n);
    let mut issue = Vec::with_capacity(n);
    let mut received = Vec::with_capacity(n);
    let mut timestamp = Vec::with_capacity(n);
    let mut kind = Vec::with_capacity(n);
    let mut level = Vec::with_capacity(n);
    let mut title = Vec::with_capacity(n);
    let mut transaction = Vec::with_capacity(n);
    let mut release = Vec::with_capacity(n);
    let mut environment = Vec::with_capacity(n);
    let mut data = Vec::with_capacity(n);
    let mut tags = Vec::with_capacity(n);
    let mut hash = Vec::with_capacity(n);
    for e in batch {
        id.push(uuid7(e.received));
        event_id.push(e.event_id);
        project.push(e.project_id);
        issue.push(issues[&(e.project_id, e.hash)].id);
        received.push(e.received);
        timestamp.push(e.timestamp);
        kind.push(e.event_type);
        level.push(e.level);
        title.push(e.title.as_str());
        transaction.push(e.culprit.as_deref());
        release.push(
            e.release
                .as_ref()
                .and_then(|r| releases.get(&(e.organization_id, r.clone())))
                .copied(),
        );
        environment.push(e.environment.as_deref());
        data.push(&e.data);
        tags.push(&e.tags);
        hash.push(e.hash.simple().to_string());
    }
    tx.execute(
        "INSERT INTO events (id, event_id, project_id, issue_id, received, timestamp, type, level, title, transaction,
                             release_id, environment, data, tags, hashes)
         SELECT id, event_id, project_id, issue_id, received, ts, type, level, title, tr, rel, env, data, tags, ARRAY[h]
           FROM unnest($1::uuid[], $2::uuid[], $3::bigint[], $4::bigint[], $5::timestamptz[], $6::timestamptz[],
                       $7::smallint[], $8::smallint[], $9::text[], $10::text[], $11::bigint[], $12::text[],
                       $13::jsonb[], $14::jsonb[], $15::text[])
             AS v(id, event_id, project_id, issue_id, received, ts, type, level, title, tr, rel, env, data, tags, h)",
        &[
            &id,
            &event_id,
            &project,
            &issue,
            &received,
            &timestamp,
            &kind,
            &level,
            &title,
            &transaction,
            &release,
            &environment,
            &data,
            &tags,
            &hash,
        ],
    )
    .await?;
    Ok(())
}

async fn upsert_tags(
    tx: &Transaction<'_>,
    counts: &BTreeMap<(i64, String, String, NaiveDate), i64>,
) -> Result<(), Error> {
    if counts.is_empty() {
        return Ok(());
    }
    let issue: Vec<i64> = counts.keys().map(|k| k.0).collect();
    let key: Vec<&str> = counts.keys().map(|k| k.1.as_str()).collect();
    let value: Vec<&str> = counts.keys().map(|k| k.2.as_str()).collect();
    let day: Vec<NaiveDate> = counts.keys().map(|k| k.3).collect();
    let n: Vec<i64> = counts.values().copied().collect();
    tx.execute(
        "INSERT INTO issue_tag_counts (issue_id, key, value, day, count)
         SELECT * FROM unnest($1::bigint[], $2::text[], $3::text[], $4::date[], $5::bigint[])
         ON CONFLICT (issue_id, key, value, day) DO UPDATE SET count = issue_tag_counts.count + EXCLUDED.count",
        &[&issue, &key, &value, &day, &n],
    )
    .await?;
    Ok(())
}

async fn upsert_issue_hourly(tx: &Transaction<'_>, hourly: &BTreeMap<(i64, DateTime<Utc>), i64>) -> Result<(), Error> {
    let issue: Vec<i64> = hourly.keys().map(|k| k.0).collect();
    let hour: Vec<DateTime<Utc>> = hourly.keys().map(|k| k.1).collect();
    let n: Vec<i64> = hourly.values().copied().collect();
    tx.execute(
        "INSERT INTO issue_hourly (issue_id, hour, count)
         SELECT * FROM unnest($1::bigint[], $2::timestamptz[], $3::bigint[])
         ON CONFLICT (issue_id, hour) DO UPDATE SET count = issue_hourly.count + EXCLUDED.count",
        &[&issue, &hour, &n],
    )
    .await?;
    Ok(())
}

async fn upsert_outcomes<'a>(tx: &Transaction<'_>, outcomes: impl Iterator<Item = &'a Outcome>) -> Result<(), Error> {
    let mut merged: BTreeMap<(i64, DateTime<Utc>, &str, &str, &str), i64> = BTreeMap::new();
    for o in outcomes {
        *merged
            .entry((o.project_id, hour_of(o.hour), o.category, o.outcome, o.reason.as_str()))
            .or_default() += o.count;
    }
    if merged.is_empty() {
        return Ok(());
    }
    let project: Vec<i64> = merged.keys().map(|k| k.0).collect();
    let hour: Vec<DateTime<Utc>> = merged.keys().map(|k| k.1).collect();
    let cat: Vec<&str> = merged.keys().map(|k| k.2).collect();
    let outcome: Vec<&str> = merged.keys().map(|k| k.3).collect();
    let reason: Vec<&str> = merged.keys().map(|k| k.4).collect();
    let n: Vec<i64> = merged.values().copied().collect();
    tx.execute(
        "INSERT INTO stats_hourly (project_id, hour, category, outcome, reason, count)
         SELECT * FROM unnest($1::bigint[], $2::timestamptz[], $3::text[], $4::text[], $5::text[], $6::bigint[])
         ON CONFLICT (project_id, hour, category, outcome, reason)
         DO UPDATE SET count = stats_hourly.count + EXCLUDED.count",
        &[&project, &hour, &cat, &outcome, &reason, &n],
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod chunk_tests {
    use super::chunks_by_size;

    #[test]
    fn splits_when_the_running_size_passes_the_limit() {
        assert_eq!(chunks_by_size(&[1, 1, 1], 10), vec![0..3]);
        assert_eq!(chunks_by_size(&[6, 6, 6], 10), vec![0..1, 1..2, 2..3]);
        assert_eq!(chunks_by_size(&[4, 4, 4, 4], 10), vec![0..2, 2..4]);
    }

    #[test]
    fn a_single_big_item_goes_alone_and_nothing_is_lost() {
        assert_eq!(chunks_by_size(&[1, 50, 1], 10), vec![0..1, 1..2, 2..3]);
        assert_eq!(chunks_by_size(&[], 10), Vec::<std::ops::Range<usize>>::new());
    }
}
