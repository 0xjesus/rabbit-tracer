//! Límite de intentos (contraseñas y segundo factor) por llave, en ventanas, con tope de memoria.
//!
//! Las llaves se guardan como sha256 (32 bytes, aunque el correo pese megas) y el mapa nunca pasa de `cap` entradas:
//! primero se tiran las ventanas vencidas y, si no alcanza, la más vieja.

use std::collections::HashMap;
use std::sync::Mutex;

use sha2::{Digest, Sha256};

pub struct Attempts {
    map: Mutex<HashMap<[u8; 32], (i64, u32)>>,
    max: u32,
    window: i64,
    cap: usize,
}

fn digest(key: &str) -> [u8; 32] {
    Sha256::digest(key.as_bytes()).into()
}

impl Attempts {
    pub fn new(max: u32, window_seconds: i64, cap: usize) -> Self {
        Attempts {
            map: Mutex::new(HashMap::new()),
            max,
            window: window_seconds,
            cap,
        }
    }

    /// Cuenta un intento de `key` en el instante `now` (segundos). Devuelve `false`, sin contarlo, si la llave ya
    /// agotó sus intentos en la ventana. Se llama antes de revisar la contraseña o el código: así, muchas peticiones
    /// a la vez no pasan todas antes de que se cuente la primera.
    pub fn try_attempt(&self, key: &str, now: i64) -> bool {
        let k = digest(key);
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(&(start, n)) = map.get(&k)
            && now - start < self.window
        {
            if n >= self.max {
                return false;
            }
            map.insert(k, (start, n + 1));
            return true;
        }
        if map.len() >= self.cap && !map.contains_key(&k) {
            let window = self.window;
            map.retain(|_, (start, _)| now - *start < window);
            if map.len() >= self.cap
                && let Some(oldest) = map.iter().min_by_key(|(_, (start, _))| *start).map(|(k, _)| *k)
            {
                map.remove(&oldest);
            }
        }
        map.insert(k, (now, 1));
        true
    }

    /// Borra la cuenta de `key` (después de un acierto).
    pub fn clear(&self, key: &str) {
        self.map.lock().unwrap_or_else(|e| e.into_inner()).remove(&digest(key));
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.map.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
}

#[cfg(test)]
mod tests {
    use super::Attempts;

    #[test]
    fn blocks_after_max_attempts_until_the_window_ends() {
        let a = Attempts::new(3, 60, 100);
        for _ in 0..3 {
            assert!(a.try_attempt("a@x.mx", 0));
        }
        assert!(!a.try_attempt("a@x.mx", 59), "agotados");
        assert!(a.try_attempt("b@x.mx", 59), "otra llave no se bloquea");
        assert!(a.try_attempt("a@x.mx", 60), "ventana nueva");
    }

    #[test]
    fn clear_resets_the_count() {
        let a = Attempts::new(2, 60, 100);
        assert!(a.try_attempt("k", 0));
        assert!(a.try_attempt("k", 0));
        a.clear("k");
        assert!(a.try_attempt("k", 1));
    }

    #[test]
    fn memory_is_capped_even_with_live_windows() {
        let a = Attempts::new(3, 900, 1000);
        let huge = "x".repeat(100_000);
        for i in 0..5000 {
            assert!(a.try_attempt(&format!("{huge}{i}"), i));
        }
        assert!(a.len() <= 1000, "nunca más de cap entradas: {}", a.len());
        // Las más nuevas siguen contando.
        for _ in 0..2 {
            assert!(a.try_attempt(&format!("{huge}4999"), 5000));
        }
        assert!(!a.try_attempt(&format!("{huge}4999"), 5000));
    }
}
