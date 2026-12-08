//! Contadores de resultados en memoria; se guardan con el siguiente lote.

use std::collections::HashMap;
use std::sync::Mutex;

use chrono::{DateTime, DurationRound, TimeDelta, Utc};
use rt_store::Outcome;

type Key = (i64, DateTime<Utc>, &'static str, &'static str, String);

#[derive(Default)]
pub struct Outcomes(Mutex<HashMap<Key, i64>>);

impl Outcomes {
    pub fn add(&self, project_id: i64, category: &'static str, outcome: &'static str, reason: &str) {
        let now = Utc::now();
        let hour = now.duration_trunc(TimeDelta::hours(1)).unwrap_or(now);
        let mut m = self.0.lock().unwrap_or_else(|e| e.into_inner());
        *m.entry((project_id, hour, category, outcome, reason.to_string()))
            .or_default() += 1;
    }

    pub fn take(&self) -> Vec<Outcome> {
        let m = std::mem::take(&mut *self.0.lock().unwrap_or_else(|e| e.into_inner()));
        m.into_iter()
            .map(|((project_id, hour, category, outcome, reason), count)| Outcome {
                project_id,
                hour,
                category,
                outcome,
                reason,
                count,
            })
            .collect()
    }

    /// Devuelve contadores que no se pudieron guardar.
    pub fn restore(&self, outcomes: Vec<Outcome>) {
        let mut m = self.0.lock().unwrap_or_else(|e| e.into_inner());
        for o in outcomes {
            *m.entry((o.project_id, o.hour, o.category, o.outcome, o.reason))
                .or_default() += o.count;
        }
    }
}
