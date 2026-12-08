//! Particiones semanales de `events` (lunes 00:00 UTC). Las crea la app al arrancar y cada hora, con semanas de
//! adelanto. La retención borra particiones enteras.

use chrono::{DateTime, Datelike, Duration, NaiveTime, Utc};

use crate::{Error, Store};

/// Lunes 00:00 UTC de la semana de `t`.
pub fn week_start(t: DateTime<Utc>) -> DateTime<Utc> {
    let day = t.date_naive() - Duration::days(i64::from(t.weekday().num_days_from_monday()));
    day.and_time(NaiveTime::MIN).and_utc()
}

fn partition_name(start: DateTime<Utc>) -> String {
    format!("events_p{}", start.format("%Y%m%d"))
}

impl Store {
    /// Crea las particiones de la semana de `now` y de las `weeks_ahead` siguientes. Devuelve las que creó.
    pub async fn ensure_partitions(&self, now: DateTime<Utc>, weeks_ahead: u32) -> Result<Vec<String>, Error> {
        self.ensure_partitions_between(now, now + Duration::weeks(i64::from(weeks_ahead)))
            .await
    }

    /// Crea las particiones de todas las semanas entre `from` y `to` (incluidas). Devuelve las que creó.
    pub async fn ensure_partitions_between(
        &self,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> Result<Vec<String>, Error> {
        let c = self.pool.get().await?;
        let existing: Vec<String> = c
            .query(
                "SELECT c.relname::text FROM pg_inherits i JOIN pg_class c ON c.oid = i.inhrelid
                     WHERE i.inhparent = 'events'::regclass",
                &[],
            )
            .await?
            .iter()
            .map(|r| r.get(0))
            .collect();
        let mut created = Vec::new();
        let first = week_start(from);
        let weeks = (week_start(to) - first).num_weeks().max(0);
        for w in 0..=weeks {
            let start = first + Duration::weeks(w);
            let name = partition_name(start);
            if existing.contains(&name) {
                continue;
            }
            let end = start + Duration::weeks(1);
            c.batch_execute(&format!(
                "CREATE TABLE IF NOT EXISTS {name} PARTITION OF events FOR VALUES FROM ('{}') TO ('{}')",
                start.to_rfc3339(),
                end.to_rfc3339()
            ))
            .await?;
            created.push(name);
        }
        Ok(created)
    }

    /// Borra las particiones que terminan antes de `cutoff` y las filas de deduplicación de esa época.
    pub async fn drop_partitions_before(&self, cutoff: DateTime<Utc>) -> Result<Vec<String>, Error> {
        let c = self.pool.get().await?;
        let names: Vec<String> = c
            .query(
                "SELECT c.relname::text FROM pg_inherits i JOIN pg_class c ON c.oid = i.inhrelid
                     WHERE i.inhparent = 'events'::regclass",
                &[],
            )
            .await?
            .iter()
            .map(|r| r.get(0))
            .collect();
        let mut dropped = Vec::new();
        for name in names {
            let Some(date) = name
                .strip_prefix("events_p")
                .and_then(|d| chrono::NaiveDate::parse_from_str(d, "%Y%m%d").ok())
            else {
                continue;
            };
            let end = date.and_time(NaiveTime::MIN).and_utc() + Duration::weeks(1);
            if end <= cutoff {
                c.batch_execute(&format!("DROP TABLE {name}")).await?;
                dropped.push(name);
            }
        }
        c.execute("DELETE FROM event_ids WHERE received < $1", &[&cutoff])
            .await?;
        Ok(dropped)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn weeks_start_on_monday_utc() {
        let sunday = Utc.with_ymd_and_hms(2026, 12, 6, 23, 59, 0).unwrap();
        assert_eq!(week_start(sunday), Utc.with_ymd_and_hms(2026, 11, 30, 0, 0, 0).unwrap());
        let monday = Utc.with_ymd_and_hms(2026, 12, 7, 0, 0, 0).unwrap();
        assert_eq!(week_start(monday), monday);
        assert_eq!(partition_name(monday), "events_p20261207");
    }
}
