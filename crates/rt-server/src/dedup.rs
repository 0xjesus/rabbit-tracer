//! Deduplicación rápida por (proyecto, event_id) durante al menos 5 minutos (divergencia 5: por proyecto). La garantía
//! definitiva es el índice único de `event_ids`.

use std::collections::HashSet;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use uuid::Uuid;

struct Sets {
    current: HashSet<(i64, Uuid)>,
    previous: HashSet<(i64, Uuid)>,
    since: Instant,
}

pub struct Dedup {
    ttl: Duration,
    sets: Mutex<Sets>,
}

impl Dedup {
    pub fn new(ttl: Duration) -> Dedup {
        Dedup {
            ttl,
            sets: Mutex::new(Sets {
                current: HashSet::new(),
                previous: HashSet::new(),
                since: Instant::now(),
            }),
        }
    }

    /// `true` si es la primera vez que se ve.
    pub fn insert(&self, project_id: i64, event_id: Uuid) -> bool {
        let mut s = self.sets.lock().unwrap_or_else(|e| e.into_inner());
        if s.since.elapsed() >= self.ttl {
            s.previous = std::mem::take(&mut s.current);
            s.since = Instant::now();
        }
        let key = (project_id, event_id);
        !s.previous.contains(&key) && s.current.insert(key)
    }

    /// Olvida un evento que se marcó como visto pero no entró (cola llena): el reintento del SDK debe pasar.
    pub fn remove(&self, project_id: i64, event_id: Uuid) {
        let mut s = self.sets.lock().unwrap_or_else(|e| e.into_inner());
        s.current.remove(&(project_id, event_id));
        s.previous.remove(&(project_id, event_id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_removed_event_can_come_again() {
        let d = Dedup::new(Duration::from_secs(60));
        let id = Uuid::from_u128(7);
        assert!(d.insert(1, id));
        d.remove(1, id);
        assert!(d.insert(1, id), "el reintento tras un 429 no es duplicado");
        assert!(!d.insert(1, id));
    }

    #[test]
    fn per_project_and_expiring() {
        let d = Dedup::new(Duration::from_millis(30));
        let id = Uuid::from_u128(1);
        assert!(d.insert(1, id));
        assert!(!d.insert(1, id));
        assert!(d.insert(2, id));
        std::thread::sleep(Duration::from_millis(35));
        assert!(!d.insert(1, id), "sigue visto en la generación anterior");
        std::thread::sleep(Duration::from_millis(35));
        assert!(d.insert(1, id));
    }
}
