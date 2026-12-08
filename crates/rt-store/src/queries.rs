//! Lecturas para el MCP y la API REST, siempre filtradas por pertenencia del usuario a la organización
//! (GlitchTip 6.2.6, `apps/mcp/data.py` y `apps/issue_events/services.py`).

use chrono::{DateTime, Utc};
use serde_json::Value;
use tokio_postgres::types::ToSql;
use uuid::Uuid;

use crate::search::{self, Search};
use crate::{Error, Store};

#[derive(Debug, Clone)]
pub struct OrgRow {
    pub id: i64,
    pub name: String,
    pub slug: String,
    pub created: DateTime<Utc>,
    pub is_accepting_events: bool,
}

#[derive(Debug, Clone)]
pub struct ProjectRow {
    pub id: i64,
    pub name: String,
    pub slug: String,
    pub platform: Option<String>,
    pub created: DateTime<Utc>,
    pub organization: (i64, String, String),
}

#[derive(Debug, Clone)]
pub struct IssueRow {
    pub id: i64,
    pub title: String,
    pub culprit: Option<String>,
    pub level: i16,
    pub status: i16,
    pub kind: i16,
    pub count: i64,
    pub first_seen: DateTime<Utc>,
    pub last_seen: DateTime<Utc>,
    pub metadata: Value,
    pub short_id: i64,
    pub project: (i64, String, String),
    pub num_comments: i64,
    pub resolved_in_release: Option<String>,
    pub organization_id: i64,
}

#[derive(Debug, Clone)]
pub struct EventRow {
    pub id: Uuid,
    pub event_id: Uuid,
    pub issue_id: i64,
    pub title: String,
    pub kind: i16,
    pub level: i16,
    pub timestamp: DateTime<Utc>,
    pub transaction: Option<String>,
    pub tags: Value,
    pub data: Value,
}

/// Parámetros de `list_issues`. `sort` ya validado (`last_seen`, `first_seen`, `count`, `priority`, con `-`).
#[derive(Debug, Default)]
pub struct IssueQuery<'a> {
    pub organization_id: i64,
    pub project_slug: Option<&'a str>,
    pub query: Option<&'a str>,
    pub sort: Option<&'a str>,
    pub environment: Option<&'a str>,
    pub start: Option<DateTime<Utc>>,
    pub end: Option<DateTime<Utc>>,
    pub limit: i64,
    pub offset: i64,
}

pub const SORTS: [&str; 8] = [
    "last_seen",
    "first_seen",
    "count",
    "priority",
    "-last_seen",
    "-first_seen",
    "-count",
    "-priority",
];

const ISSUE_COLUMNS: &str = "i.id, i.title, i.culprit, i.level, i.status, i.type, i.count, i.first_seen, i.last_seen,
    i.metadata, i.short_id, p.id, p.name, p.slug,
    (SELECT count(*) FROM comments c WHERE c.issue_id = i.id),
    (SELECT r.version FROM releases r WHERE r.id = i.resolved_in_release_id), p.organization_id";

fn issue_row(r: &tokio_postgres::Row) -> IssueRow {
    IssueRow {
        id: r.get(0),
        title: r.get(1),
        culprit: r.get(2),
        level: r.get(3),
        status: r.get(4),
        kind: r.get(5),
        count: r.get(6),
        first_seen: r.get(7),
        last_seen: r.get(8),
        metadata: r.get(9),
        short_id: r.get(10),
        project: (r.get(11), r.get(12), r.get(13)),
        num_comments: r.get(14),
        resolved_in_release: r.get(15),
        organization_id: r.get(16),
    }
}

const EVENT_COLUMNS: &str =
    "e.id, e.event_id, e.issue_id, e.title, e.type, e.level, e.timestamp, e.transaction, e.tags, e.data";

fn event_row(r: &tokio_postgres::Row) -> EventRow {
    EventRow {
        id: r.get(0),
        event_id: r.get(1),
        issue_id: r.get(2),
        title: r.get(3),
        kind: r.get(4),
        level: r.get(5),
        timestamp: r.get(6),
        transaction: r.get(7),
        tags: r.get(8),
        data: r.get(9),
    }
}

impl Store {
    pub async fn organizations_for_user(&self, user: i64) -> Result<Vec<OrgRow>, Error> {
        let c = self.pool.get().await?;
        let rows = c
            .query(
                "SELECT o.id, o.name, o.slug, o.created, o.is_accepting_events FROM organizations o
                 WHERE NOT o.is_deleted AND EXISTS (SELECT 1 FROM organization_users m
                                                    WHERE m.organization_id = o.id AND m.user_id = $1)
                 ORDER BY o.name, o.id",
                &[&user],
            )
            .await?;
        Ok(rows
            .iter()
            .map(|r| OrgRow {
                id: r.get(0),
                name: r.get(1),
                slug: r.get(2),
                created: r.get(3),
                is_accepting_events: r.get(4),
            })
            .collect())
    }

    /// La organización con ese slug si el usuario es miembro (borrada o no, como `get_organization_for_user`).
    pub async fn organization_for_user(&self, user: i64, slug: &str) -> Result<Option<OrgRow>, Error> {
        let c = self.pool.get().await?;
        let row = c
            .query_opt(
                "SELECT o.id, o.name, o.slug, o.created, o.is_accepting_events FROM organizations o
                 WHERE o.slug = $2 AND EXISTS (SELECT 1 FROM organization_users m
                                               WHERE m.organization_id = o.id AND m.user_id = $1)",
                &[&user, &slug],
            )
            .await?;
        Ok(row.map(|r| OrgRow {
            id: r.get(0),
            name: r.get(1),
            slug: r.get(2),
            created: r.get(3),
            is_accepting_events: r.get(4),
        }))
    }

    /// Proyectos vivos de la organización (por slug) si el usuario es miembro, por nombre.
    pub async fn projects_for_user(&self, user: i64, org_slug: &str) -> Result<Vec<ProjectRow>, Error> {
        let c = self.pool.get().await?;
        let rows = c
            .query(
                "SELECT p.id, p.name, p.slug, p.platform, p.created, o.id, o.slug, o.name
                 FROM projects p JOIN organizations o ON o.id = p.organization_id
                 WHERE NOT p.is_deleted AND o.slug = $2
                   AND EXISTS (SELECT 1 FROM organization_users m WHERE m.organization_id = o.id AND m.user_id = $1)
                 ORDER BY p.name, p.id",
                &[&user, &org_slug],
            )
            .await?;
        Ok(rows
            .iter()
            .map(|r| ProjectRow {
                id: r.get(0),
                name: r.get(1),
                slug: r.get(2),
                platform: r.get(3),
                created: r.get(4),
                organization: (r.get(5), r.get(6), r.get(7)),
            })
            .collect())
    }

    /// Issues de la organización con los filtros de `filter_issue_list`. Sin `sort` no hay orden definido (como
    /// GlitchTip); aquí se devuelve por id para que sea estable.
    pub async fn list_issues(&self, q: &IssueQuery<'_>) -> Result<Vec<IssueRow>, Error> {
        let mut sql = format!(
            "SELECT {ISSUE_COLUMNS} FROM issues i JOIN projects p ON p.id = i.project_id
             WHERE p.organization_id = $1 AND NOT i.is_deleted"
        );
        let mut params: Vec<Box<dyn ToSql + Sync + Send>> = vec![Box::new(q.organization_id)];
        let mut add = |sql: &mut String, cond: &str, v: Box<dyn ToSql + Sync + Send>| {
            params.push(v);
            sql.push_str(&cond.replace("$?", &format!("${}", params.len())));
        };
        if let Some(p) = q.project_slug {
            add(&mut sql, " AND p.slug = $?", Box::new(p.to_owned()));
        }
        if let Some(env) = q.environment {
            add(
                &mut sql,
                " AND EXISTS (SELECT 1 FROM issue_tag_counts t WHERE t.issue_id = i.id AND t.key = 'environment' AND t.value = $?)",
                Box::new(env.to_owned()),
            );
        }
        if let Some(s) = q.start {
            add(&mut sql, " AND i.first_seen >= $?", Box::new(s));
        }
        if let Some(e) = q.end {
            add(&mut sql, " AND i.first_seen <= $?", Box::new(e));
        }
        let parsed: Search = q.query.map(search::parse).unwrap_or_default();
        for st in &parsed.status {
            match st {
                Some(v) => add(&mut sql, " AND i.status = $?", Box::new(*v)),
                None => sql.push_str(" AND false"),
            }
        }
        for lv in &parsed.level {
            match lv {
                Some(v) => add(&mut sql, " AND i.level = $?", Box::new(*v)),
                None => sql.push_str(" AND false"),
            }
        }
        for key in &parsed.has {
            add(
                &mut sql,
                " AND EXISTS (SELECT 1 FROM issue_tag_counts t WHERE t.issue_id = i.id AND t.key = $?)",
                Box::new(key.clone()),
            );
        }
        for (k, v) in &parsed.tags {
            add(
                &mut sql,
                " AND EXISTS (SELECT 1 FROM issue_tag_counts t WHERE t.issue_id = i.id AND t.key = $?",
                Box::new(k.clone()),
            );
            add(&mut sql, " AND t.value = $?)", Box::new(v.clone()));
        }
        if let Some(text) = &parsed.text {
            add(
                &mut sql,
                " AND (i.search @@ plainto_tsquery('english', $?)",
                Box::new(text.clone()),
            );
            if text.contains('*') {
                add(
                    &mut sql,
                    " OR i.title ILIKE $?",
                    Box::new(format!("%{}%", text.replace('*', "%"))),
                );
            }
            sql.push(')');
        }
        let order = match q.sort {
            Some(s) => {
                let desc = if s.starts_with('-') { "DESC" } else { "ASC" };
                let expr = match s.trim_start_matches('-') {
                    "last_seen" => "i.last_seen",
                    "first_seen" => "i.first_seen",
                    "count" => "i.count",
                    _ => "(log(10, i.count::numeric) + extract(epoch FROM i.last_seen) / 300000.0)",
                };
                format!(" ORDER BY {expr} {desc}, i.id {desc}")
            }
            None => " ORDER BY i.id".into(),
        };
        sql.push_str(&order);
        params.push(Box::new(q.limit));
        sql.push_str(&format!(" LIMIT ${}", params.len()));
        if q.offset > 0 {
            params.push(Box::new(q.offset));
            sql.push_str(&format!(" OFFSET ${}", params.len()));
        }
        let c = self.pool.get().await?;
        let refs: Vec<&(dyn ToSql + Sync)> = params.iter().map(|p| p.as_ref() as &(dyn ToSql + Sync)).collect();
        let rows = c.query(&sql, &refs).await?;
        Ok(rows.iter().map(issue_row).collect())
    }

    pub async fn issue_for_user(&self, user: i64, issue: i64) -> Result<Option<IssueRow>, Error> {
        let c = self.pool.get().await?;
        let row = c
            .query_opt(
                &format!(
                    "SELECT {ISSUE_COLUMNS} FROM issues i JOIN projects p ON p.id = i.project_id
                     WHERE i.id = $2 AND NOT i.is_deleted AND EXISTS (SELECT 1 FROM organization_users m
                         WHERE m.organization_id = p.organization_id AND m.user_id = $1)"
                ),
                &[&user, &issue],
            )
            .await?;
        Ok(row.as_ref().map(issue_row))
    }

    /// El evento más reciente (por id, que es UUIDv7 de la hora de recepción).
    pub async fn latest_event(&self, issue: i64) -> Result<Option<EventRow>, Error> {
        let c = self.pool.get().await?;
        let row = c
            .query_opt(
                &format!("SELECT {EVENT_COLUMNS} FROM events e WHERE e.issue_id = $1 ORDER BY e.id DESC LIMIT 1"),
                &[&issue],
            )
            .await?;
        Ok(row.as_ref().map(event_row))
    }

    /// Por id del servidor si el UUID es versión 7, si no por el `event_id` del SDK (como `apps/mcp/data.py`).
    pub async fn event_for_user(&self, user: i64, id: Uuid, org_slug: Option<&str>) -> Result<Option<EventRow>, Error> {
        let column = if id.get_version_num() == 7 {
            "e.id"
        } else {
            "e.event_id"
        };
        let c = self.pool.get().await?;
        let row = c
            .query_opt(
                &format!(
                    "SELECT {EVENT_COLUMNS} FROM events e JOIN projects p ON p.id = e.project_id
                     JOIN organizations o ON o.id = p.organization_id
                     WHERE {column} = $2 AND ($3::text IS NULL OR o.slug = $3)
                       AND EXISTS (SELECT 1 FROM organization_users m WHERE m.organization_id = o.id AND m.user_id = $1)
                     LIMIT 1"
                ),
                &[&user, &id, &org_slug],
            )
            .await?;
        Ok(row.as_ref().map(event_row))
    }

    pub async fn release_id(&self, organization: i64, version: &str) -> Result<Option<i64>, Error> {
        let c = self.pool.get().await?;
        let row = c
            .query_opt(
                "SELECT id FROM releases WHERE organization_id = $1 AND version = $2",
                &[&organization, &version],
            )
            .await?;
        Ok(row.map(|r| r.get(0)))
    }

    /// La release más reciente del proyecto (`-created`), para «resolver en la siguiente».
    pub async fn latest_project_release(&self, project: i64) -> Result<Option<i64>, Error> {
        let c = self.pool.get().await?;
        let row = c
            .query_opt(
                "SELECT r.id FROM releases r JOIN release_projects rp ON rp.release_id = r.id
                 WHERE rp.project_id = $1 ORDER BY r.created DESC, r.id DESC LIMIT 1",
                &[&project],
            )
            .await?;
        Ok(row.map(|r| r.get(0)))
    }

    /// Cambia el estado. `release`: `None` deja `resolved_in_release` como está; `Some(x)` lo fija (o lo borra).
    pub async fn set_issue_status(&self, issue: i64, status: i16, release: Option<Option<i64>>) -> Result<(), Error> {
        let c = self.pool.get().await?;
        match release {
            None => {
                c.execute("UPDATE issues SET status = $2 WHERE id = $1", &[&issue, &status])
                    .await?
            }
            Some(r) => {
                c.execute(
                    "UPDATE issues SET status = $2, resolved_in_release_id = $3 WHERE id = $1",
                    &[&issue, &status, &r],
                )
                .await?
            }
        };
        Ok(())
    }

    /// Borra la issue con sus eventos (GlitchTip la marca y una tarea la borra con sus dependientes,
    /// `delete_issue_task`). Hashes, tags, conteos, comentarios y reportes caen por `ON DELETE CASCADE`.
    pub async fn delete_issue(&self, issue: i64) -> Result<(), Error> {
        let mut c = self.pool.get().await?;
        let tx = c.transaction().await?;
        tx.execute("SELECT 1 FROM issues WHERE id = $1 FOR UPDATE", &[&issue])
            .await?;
        tx.execute("DELETE FROM events WHERE issue_id = $1", &[&issue]).await?;
        tx.execute("DELETE FROM issues WHERE id = $1", &[&issue]).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Fusiona `sources` en `target` (todas del mismo proyecto; lo valida quien llama). Como `update_issues_task` de
    /// GlitchTip: las de origen quedan borradas (`is_deleted`) y sus hashes pasan al destino, así los eventos nuevos
    /// caen ahí. A diferencia de GlitchTip, que mueve solo los primeros 1,000 eventos y suma esos al contador, aquí se
    /// mueven todos los eventos, tags y conteos por hora, y el contador suma los de origen.
    pub async fn merge_issues(&self, target: i64, sources: &[i64]) -> Result<(), Error> {
        let mut c = self.pool.get().await?;
        let tx = c.transaction().await?;
        let all: Vec<i64> = sources.iter().copied().chain([target]).collect();
        tx.execute(
            "SELECT 1 FROM issues WHERE id = ANY($1) ORDER BY id FOR UPDATE",
            &[&all],
        )
        .await?;
        tx.execute(
            "UPDATE issue_hashes SET issue_id = $1 WHERE issue_id = ANY($2)",
            &[&target, &sources],
        )
        .await?;
        tx.execute(
            "UPDATE events SET issue_id = $1 WHERE issue_id = ANY($2)",
            &[&target, &sources],
        )
        .await?;
        tx.execute(
            "INSERT INTO issue_tag_counts (issue_id, key, value, day, count)
             SELECT $1, key, value, day, sum(count) FROM issue_tag_counts WHERE issue_id = ANY($2) GROUP BY key, value, day
             ON CONFLICT (issue_id, key, value, day) DO UPDATE SET count = issue_tag_counts.count + EXCLUDED.count",
            &[&target, &sources],
        )
        .await?;
        tx.execute(
            "INSERT INTO issue_hourly (issue_id, hour, count)
             SELECT $1, hour, sum(count) FROM issue_hourly WHERE issue_id = ANY($2) GROUP BY hour
             ON CONFLICT (issue_id, hour) DO UPDATE SET count = issue_hourly.count + EXCLUDED.count",
            &[&target, &sources],
        )
        .await?;
        tx.execute("DELETE FROM issue_tag_counts WHERE issue_id = ANY($1)", &[&sources])
            .await?;
        tx.execute("DELETE FROM issue_hourly WHERE issue_id = ANY($1)", &[&sources])
            .await?;
        tx.execute(
            "UPDATE issues t SET count = t.count + s.count, first_seen = least(t.first_seen, s.first_seen),
                 last_seen = greatest(t.last_seen, s.last_seen)
             FROM (SELECT sum(count)::bigint AS count, min(first_seen) AS first_seen, max(last_seen) AS last_seen
                   FROM issues WHERE id = ANY($2)) s
             WHERE t.id = $1",
            &[&target, &sources],
        )
        .await?;
        tx.execute("UPDATE issues SET is_deleted = true WHERE id = ANY($1)", &[&sources])
            .await?;
        tx.commit().await?;
        Ok(())
    }
}
