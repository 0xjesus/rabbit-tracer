//! Alertas mínimas (PLAN fase 5): reglas por proyecto, destinatarios y entregas con reintentos.

use chrono::{DateTime, Utc};
use deadpool_postgres::Transaction;
use serde_json::Value;

use crate::{Error, Store};

pub const KINDS: [&str; 3] = ["new_issue", "regression", "spike"];
pub const RECIPIENTS: [&str; 2] = ["webhook", "email"];
/// Esperas entre intentos de entrega; después del último se abandona.
pub const BACKOFF_SECONDS: [i64; 6] = [30, 120, 600, 1800, 3600, 6 * 3600];

#[derive(Debug, Clone)]
pub struct Delivery {
    pub id: i64,
    pub rule_name: String,
    pub reason: String,
    pub kind: String,
    pub target: String,
    pub attempts: i32,
    /// Datos de la issue para armar el mensaje (vacío si es una prueba).
    pub issue: Value,
    /// Umbral y ventana de la regla (para describir el pico).
    pub threshold: i32,
    pub window_minutes: i32,
}

/// Crea las entregas que disparan los eventos de un lote, dentro de su transacción.
/// `touched` son pares (issue, proyecto) con eventos en el lote.
pub(crate) async fn enqueue(
    tx: &Transaction<'_>,
    created: &[i64],
    regressed: &[i64],
    touched: &[(i64, i64)],
) -> Result<u64, Error> {
    let mut n = 0;
    for (reason, ids) in [("new_issue", created), ("regression", regressed)] {
        if ids.is_empty() {
            continue;
        }
        n += tx
            .execute(
                // Con umbral y minutos, la regla avisa de como mucho `threshold` issues por ventana (contando las del
                // mismo lote en orden), para no inundar el correo; con 0 no hay tope.
                "INSERT INTO deliveries (rule_id, recipient_id, issue_id, reason)
                 SELECT c.rule_id, rc.id, c.issue_id, $2 FROM (
                     SELECT r.id AS rule_id, i.id AS issue_id, r.threshold, r.window_minutes,
                            row_number() OVER (PARTITION BY r.id ORDER BY i.id) AS n
                     FROM issues i
                     JOIN alert_rules r ON r.project_id = i.project_id AND r.is_active AND r.kind = $2
                     WHERE i.id = ANY($1)
                 ) c
                 JOIN alert_recipients rc ON rc.rule_id = c.rule_id
                 WHERE c.threshold = 0 OR c.window_minutes = 0
                    OR c.n + (SELECT count(DISTINCT d.issue_id) FROM deliveries d
                              WHERE d.rule_id = c.rule_id AND d.reason = $2
                                AND d.created > now() - make_interval(mins => c.window_minutes)) <= c.threshold",
                &[&ids, &reason],
            )
            .await?;
    }
    if !touched.is_empty() {
        let issues: Vec<i64> = touched.iter().map(|t| t.0).collect();
        let projects: Vec<i64> = touched.iter().map(|t| t.1).collect();
        // Una vez por ventana: no se repite si la regla ya avisó de esa issue dentro de la ventana.
        n += tx
            .execute(
                "INSERT INTO deliveries (rule_id, recipient_id, issue_id, reason)
                 SELECT r.id, rc.id, t.issue_id, 'spike'
                 FROM unnest($1::bigint[], $2::bigint[]) AS t(issue_id, project_id)
                 JOIN alert_rules r ON r.project_id = t.project_id AND r.is_active AND r.kind = 'spike'
                 JOIN alert_recipients rc ON rc.rule_id = r.id
                 WHERE (SELECT count(*) FROM events e WHERE e.issue_id = t.issue_id
                          AND e.received > now() - make_interval(mins => r.window_minutes)) >= r.threshold
                   AND NOT EXISTS (SELECT 1 FROM deliveries d WHERE d.rule_id = r.id AND d.issue_id = t.issue_id
                          AND d.reason = 'spike' AND d.created > now() - make_interval(mins => r.window_minutes))",
                &[&issues, &projects],
            )
            .await?;
    }
    Ok(n)
}

impl Store {
    pub async fn create_alert_rule(
        &self,
        project: i64,
        name: &str,
        kind: &str,
        threshold: i32,
        window_minutes: i32,
    ) -> Result<i64, Error> {
        let c = self.pool().get().await?;
        Ok(c.query_one(
            "INSERT INTO alert_rules (project_id, name, kind, threshold, window_minutes) VALUES ($1, $2, $3, $4, $5)
             RETURNING id",
            &[&project, &name, &kind, &threshold, &window_minutes],
        )
        .await?
        .get(0))
    }

    pub async fn add_alert_recipient(&self, rule: i64, kind: &str, target: &str) -> Result<i64, Error> {
        let c = self.pool().get().await?;
        Ok(c.query_one(
            "INSERT INTO alert_recipients (rule_id, kind, target) VALUES ($1, $2, $3) RETURNING id",
            &[&rule, &kind, &target],
        )
        .await?
        .get(0))
    }

    /// Una entrega de prueba a cada destinatario de la regla.
    pub async fn test_alert_rule(&self, rule: i64) -> Result<u64, Error> {
        let c = self.pool().get().await?;
        Ok(c.execute(
            "INSERT INTO deliveries (rule_id, recipient_id, reason) SELECT rule_id, id, 'test' FROM alert_recipients
             WHERE rule_id = $1",
            &[&rule],
        )
        .await?)
    }

    /// Entregas pendientes cuya hora llegó, con lo necesario para mandarlas. Las aparta 5 minutos para que otro
    /// ciclo no las tome mientras se mandan.
    pub async fn due_deliveries(&self, limit: i64) -> Result<Vec<Delivery>, Error> {
        let c = self.pool().get().await?;
        let rows = c
            .query(
                "WITH due AS (
                   SELECT id FROM deliveries WHERE status = 'pending' AND next_attempt <= now()
                   ORDER BY next_attempt LIMIT $1 FOR UPDATE SKIP LOCKED)
                 UPDATE deliveries d SET next_attempt = now() + interval '5 minutes' FROM due WHERE d.id = due.id
                 RETURNING d.id, d.rule_id, d.recipient_id, d.issue_id, d.reason, d.attempts",
                &[&limit],
            )
            .await?;
        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            let (rule, recipient, issue): (i64, i64, Option<i64>) = (r.get(1), r.get(2), r.get(3));
            let meta = c
                .query_one(
                    "SELECT r.name, r.threshold, r.window_minutes, rc.kind, rc.target FROM alert_rules r
                     JOIN alert_recipients rc ON rc.id = $2 WHERE r.id = $1",
                    &[&rule, &recipient],
                )
                .await?;
            let issue_json: Value = match issue {
                Some(i) => c
                    .query_opt(
                        "SELECT jsonb_build_object(
                           'id', i.id, 'title', i.title, 'culprit', i.culprit, 'level', i.level, 'count', i.count,
                           'short_id', i.short_id, 'first_seen', i.first_seen, 'last_seen', i.last_seen,
                           'project', p.slug, 'project_name', p.name, 'organization', o.slug,
                           'release', (SELECT version FROM releases WHERE id = i.last_release_id),
                           'environment', (SELECT environment FROM events e WHERE e.issue_id = i.id
                                           ORDER BY received DESC LIMIT 1))
                         FROM issues i JOIN projects p ON p.id = i.project_id JOIN organizations o ON o.id = p.organization_id
                         WHERE i.id = $1",
                        &[&i],
                    )
                    .await?
                    .map(|r| r.get(0))
                    .unwrap_or(Value::Null),
                None => Value::Null,
            };
            out.push(Delivery {
                id: r.get(0),
                reason: r.get(4),
                attempts: r.get(5),
                rule_name: meta.get(0),
                threshold: meta.get(1),
                window_minutes: meta.get(2),
                kind: meta.get(3),
                target: meta.get(4),
                issue: issue_json,
            });
        }
        Ok(out)
    }

    pub async fn delivery_sent(&self, id: i64) -> Result<(), Error> {
        let c = self.pool().get().await?;
        c.execute(
            "UPDATE deliveries SET status = 'sent', sent = now(), attempts = attempts + 1, last_error = NULL WHERE id = $1",
            &[&id],
        )
        .await?;
        Ok(())
    }

    /// Registra un intento fallido. Devuelve `true` si se abandonó (se agotaron los reintentos).
    pub async fn delivery_failed(&self, id: i64, attempts_before: i32, error: &str) -> Result<bool, Error> {
        let attempts = attempts_before + 1;
        let wait = BACKOFF_SECONDS.get(attempts_before as usize).copied();
        let c = self.pool().get().await?;
        let status = if wait.is_some() { "pending" } else { "abandoned" };
        let next: DateTime<Utc> = Utc::now() + chrono::TimeDelta::seconds(wait.unwrap_or(0));
        c.execute(
            "UPDATE deliveries SET status = $2, attempts = $3, last_error = left($4, 500), next_attempt = $5 WHERE id = $1",
            &[&id, &status, &attempts, &error, &next],
        )
        .await?;
        Ok(wait.is_none())
    }
}
