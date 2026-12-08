//! Reportes de usuario (`ingest_user_report` de GlitchTip, `apps/event_ingest/tasks.py:66-140`): se ligan a la issue
//! del evento con ese `event_id` si existe; sin `event_id` se genera uno; un repetido por proyecto se ignora.

use uuid::Uuid;

use crate::{Error, Store};

#[derive(Debug, Clone)]
pub struct NewUserReport {
    pub project_id: i64,
    pub event_id: Option<Uuid>,
    pub name: String,
    pub email: String,
    pub comments: String,
}

impl Store {
    /// Guarda los reportes y devuelve cuántos quedaron nuevos.
    pub async fn save_user_reports(&self, reports: &[NewUserReport]) -> Result<u64, Error> {
        if reports.is_empty() {
            return Ok(0);
        }
        let project: Vec<i64> = reports.iter().map(|r| r.project_id).collect();
        let event: Vec<Uuid> = reports
            .iter()
            .map(|r| r.event_id.unwrap_or_else(Uuid::new_v4))
            .collect();
        let name: Vec<&str> = reports.iter().map(|r| r.name.as_str()).collect();
        let email: Vec<&str> = reports.iter().map(|r| r.email.as_str()).collect();
        let comments: Vec<&str> = reports.iter().map(|r| r.comments.as_str()).collect();
        let c = self.pool.get().await?;
        let n = c
            .execute(
                "INSERT INTO user_reports (project_id, issue_id, event_id, name, email, comments)
                 SELECT v.p, (SELECT e.issue_id FROM events e WHERE e.project_id = v.p AND e.event_id = v.e LIMIT 1),
                        v.e, v.n, v.m, v.c
                   FROM unnest($1::bigint[], $2::uuid[], $3::text[], $4::text[], $5::text[]) AS v(p, e, n, m, c)
                 ON CONFLICT (project_id, event_id) DO NOTHING",
                &[&project, &event, &name, &email, &comments],
            )
            .await?;
        Ok(n)
    }
}
