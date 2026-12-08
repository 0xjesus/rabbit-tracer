//! Segundo factor con TOTP (RFC 6238: HMAC-SHA1, 6 dígitos, pasos de 30 s), los mismos parámetros que usa allauth en
//! GlitchTip, y códigos de recuperación de un solo uso.

/// Alfabeto base32 de RFC 4648, sin relleno.
const B32: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
pub const PERIOD: u64 = 30;
pub const DIGITS: u32 = 6;

pub fn base32_encode(bytes: &[u8]) -> String {
    let mut out = String::new();
    let (mut buf, mut bits) = (0u32, 0u32);
    for &b in bytes {
        buf = (buf << 8) | u32::from(b);
        bits += 8;
        while bits >= 5 {
            out.push(B32[((buf >> (bits - 5)) & 31) as usize] as char);
            bits -= 5;
        }
    }
    if bits > 0 {
        out.push(B32[((buf << (5 - bits)) & 31) as usize] as char);
    }
    out
}

/// Acepta minúsculas, espacios y relleno `=`.
pub fn base32_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let (mut buf, mut bits) = (0u32, 0u32);
    for c in s.chars().filter(|c| !c.is_whitespace() && *c != '=') {
        let v = B32.iter().position(|&x| x as char == c.to_ascii_uppercase())? as u32;
        buf = (buf << 5) | v;
        bits += 5;
        if bits >= 8 {
            out.push((buf >> (bits - 8)) as u8);
            bits -= 8;
        }
    }
    Some(out)
}

/// Código HOTP (RFC 4226) de `digits` cifras para el contador `step`.
pub fn hotp(secret: &[u8], step: u64, digits: u32) -> String {
    use hmac::{Hmac, Mac};
    let mut mac = Hmac::<sha1::Sha1>::new_from_slice(secret).expect("HMAC acepta cualquier largo de llave");
    mac.update(&step.to_be_bytes());
    let h = mac.finalize().into_bytes();
    let offset = (h[19] & 0x0f) as usize;
    let bin = (u32::from(h[offset] & 0x7f) << 24)
        | (u32::from(h[offset + 1]) << 16)
        | (u32::from(h[offset + 2]) << 8)
        | u32::from(h[offset + 3]);
    format!("{:0width$}", bin % 10u32.pow(digits), width = digits as usize)
}

/// Código vigente para el secreto en base32, en el segundo Unix `now`.
pub fn code(secret_b32: &str, now: u64) -> Option<String> {
    Some(hotp(&base32_decode(secret_b32)?, now / PERIOD, DIGITS))
}

/// Paso que coincide con `input` dentro de ±1 paso de `now`, si es posterior a `last_step` (no se reusa un código).
pub fn verify(secret_b32: &str, input: &str, now: u64, last_step: u64) -> Option<u64> {
    let input: String = input.chars().filter(|c| !c.is_whitespace()).collect();
    if input.len() != DIGITS as usize || !input.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let secret = base32_decode(secret_b32)?;
    let step = now / PERIOD;
    [step.saturating_sub(1), step, step + 1]
        .into_iter()
        .filter(|s| *s > last_step)
        .find(|s| {
            let want = hotp(&secret, *s, DIGITS);
            want.len() == input.len() && want.bytes().zip(input.bytes()).fold(0u8, |a, (x, y)| a | (x ^ y)) == 0
        })
}

/// Secreto nuevo de 160 bits en base32.
pub fn new_secret() -> String {
    let mut buf = [0u8; 20];
    getrandom::fill(&mut buf).expect("getrandom");
    base32_encode(&buf)
}

/// URI `otpauth://` para las apps de autenticación.
pub fn otpauth_uri(issuer: &str, account: &str, secret_b32: &str) -> String {
    let enc = |s: &str| {
        s.bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'@' => (b as char).to_string(),
                _ => format!("%{b:02X}"),
            })
            .collect::<String>()
    };
    format!(
        "otpauth://totp/{}:{}?secret={secret_b32}&issuer={}&algorithm=SHA1&digits={DIGITS}&period={PERIOD}",
        enc(issuer),
        enc(account),
        enc(issuer)
    )
}

/// Códigos de recuperación que se entregan al activar TOTP.
pub const RECOVERY_CODES: usize = 10;
/// Intentos de código por reto y vigencia del reto.
pub const CHALLENGE_ATTEMPTS: i32 = 5;
pub const CHALLENGE_SECONDS: i64 = 300;

/// Los códigos de recuperación de allauth (los de GlitchTip): HMAC-SHA1 con la semilla como llave, alimentado de forma
/// acumulada con `"{i:3},"`; cada código son los primeros 4 bytes del resumen, módulo 10^8, con 8 dígitos.
pub fn allauth_recovery_codes(seed: &str) -> Vec<String> {
    use hmac::{Hmac, Mac};
    let mut h = Hmac::<sha1::Sha1>::new_from_slice(seed.as_bytes()).expect("HMAC acepta cualquier llave");
    (0..RECOVERY_CODES)
        .map(|i| {
            h.update(format!("{i:>3},").as_bytes());
            let d = h.clone().finalize().into_bytes();
            let v = u32::from_be_bytes([d[0], d[1], d[2], d[3]]) % 100_000_000;
            format!("{v:08}")
        })
        .collect()
}

fn recovery_code() -> String {
    // 10 caracteres de base32 en dos grupos: fácil de copiar a mano.
    let mut buf = [0u8; 7];
    getrandom::fill(&mut buf).expect("getrandom");
    let s = base32_encode(&buf).to_lowercase();
    format!("{}-{}", &s[..5], &s[5..10])
}

fn normalize_recovery(code: &str) -> String {
    code.trim().to_lowercase()
}

impl crate::Store {
    /// Secreto y último paso usado, si el usuario tiene TOTP.
    pub async fn totp(&self, user: i64) -> Result<Option<(String, u64)>, crate::Error> {
        let c = self.pool().get().await?;
        Ok(
            c.query_opt("SELECT secret, last_step FROM user_totp WHERE user_id = $1", &[&user])
                .await?
                .map(|r| (r.get(0), r.get::<_, i64>(1) as u64)),
        )
    }

    /// Activa TOTP (con el paso del código que lo confirmó) y devuelve los códigos de recuperación nuevos.
    pub async fn enable_totp(&self, user: i64, secret: &str, step: u64) -> Result<Vec<String>, crate::Error> {
        let codes: Vec<String> = (0..RECOVERY_CODES).map(|_| recovery_code()).collect();
        let mut c = self.pool().get().await?;
        let tx = c.transaction().await?;
        tx.execute(
            "INSERT INTO user_totp (user_id, secret, last_step) VALUES ($1, $2, $3)
             ON CONFLICT (user_id) DO UPDATE SET secret = EXCLUDED.secret, last_step = EXCLUDED.last_step, created = now()",
            &[&user, &secret, &(step as i64)],
        )
        .await?;
        tx.execute("DELETE FROM user_recovery_codes WHERE user_id = $1", &[&user])
            .await?;
        for code in &codes {
            tx.execute(
                "INSERT INTO user_recovery_codes (user_id, code_hash) VALUES ($1, $2)",
                &[&user, &crate::sha256_hex(code)],
            )
            .await?;
        }
        tx.commit().await?;
        Ok(codes)
    }

    /// Importa el segundo factor de un usuario de GlitchTip: su secreto y sus códigos de recuperación (código, ya usado).
    /// Idempotente: devuelve (nuevo, actualizado). Si el secreto cambió en el origen se reemplazan los códigos; si es el
    /// mismo, solo se agregan los que falten y se marcan los que el origen ya gastó (un código gastado aquí sigue
    /// gastado).
    pub async fn import_totp(
        &self,
        user: i64,
        secret: &str,
        codes: &[(String, bool)],
    ) -> Result<(bool, bool), crate::Error> {
        let mut c = self.pool().get().await?;
        let tx = c.transaction().await?;
        let current: Option<String> = tx
            .query_opt("SELECT secret FROM user_totp WHERE user_id = $1 FOR UPDATE", &[&user])
            .await?
            .map(|r| r.get(0));
        let mut changed = 0u64;
        let is_new = current.is_none();
        if current.as_deref() != Some(secret) {
            tx.execute(
                "INSERT INTO user_totp (user_id, secret) VALUES ($1, $2)
                 ON CONFLICT (user_id) DO UPDATE SET secret = EXCLUDED.secret, last_step = 0, created = now()",
                &[&user, &secret],
            )
            .await?;
            tx.execute("DELETE FROM user_recovery_codes WHERE user_id = $1", &[&user])
                .await?;
            changed += 1;
        }
        for (code, used) in codes {
            let hash = crate::sha256_hex(&normalize_recovery(code));
            changed += tx
                .execute(
                    "INSERT INTO user_recovery_codes (user_id, code_hash, used)
                     VALUES ($1, $2, CASE WHEN $3 THEN now() END) ON CONFLICT DO NOTHING",
                    &[&user, &hash, used],
                )
                .await?;
            if *used {
                changed += tx
                    .execute(
                        "UPDATE user_recovery_codes SET used = now() WHERE user_id = $1 AND code_hash = $2 AND used IS NULL",
                        &[&user, &hash],
                    )
                    .await?;
            }
        }
        tx.commit().await?;
        Ok((is_new, !is_new && changed > 0))
    }

    pub async fn disable_totp(&self, user: i64) -> Result<(), crate::Error> {
        let c = self.pool().get().await?;
        c.execute("DELETE FROM user_totp WHERE user_id = $1", &[&user]).await?;
        c.execute("DELETE FROM user_recovery_codes WHERE user_id = $1", &[&user])
            .await?;
        Ok(())
    }

    /// Comprueba un código TOTP o de recuperación y lo gasta. Atómico: dos peticiones con el mismo código no pasan
    /// las dos.
    pub async fn check_second_factor(&self, user: i64, input: &str, now: u64) -> Result<bool, crate::Error> {
        let Some((secret, last)) = self.totp(user).await? else {
            return Ok(false);
        };
        let c = self.pool().get().await?;
        if let Some(step) = verify(&secret, input, now, last) {
            let n = c
                .execute(
                    "UPDATE user_totp SET last_step = $2 WHERE user_id = $1 AND last_step < $2",
                    &[&user, &(step as i64)],
                )
                .await?;
            return Ok(n == 1);
        }
        let n = c
            .execute(
                "UPDATE user_recovery_codes SET used = now() WHERE user_id = $1 AND code_hash = $2 AND used IS NULL",
                &[&user, &crate::sha256_hex(&normalize_recovery(input))],
            )
            .await?;
        Ok(n == 1)
    }

    /// Reto entre la contraseña y el código: devuelve la llave para la cookie (se guarda su sha256).
    pub async fn create_login_challenge(&self, user: i64) -> Result<String, crate::Error> {
        let key = crate::random_hex(32);
        let c = self.pool().get().await?;
        c.execute(
            "INSERT INTO login_challenges (key_hash, user_id, expires) VALUES ($1, $2, now() + make_interval(secs => $3))",
            &[&crate::sha256_hex(&key), &user, &(CHALLENGE_SECONDS as f64)],
        )
        .await?;
        Ok(key)
    }

    /// Usuario del reto vigente, contando un intento; `None` si no existe, venció o se acabaron los intentos.
    pub async fn take_login_attempt(&self, key: &str) -> Result<Option<i64>, crate::Error> {
        let c = self.pool().get().await?;
        c.execute("DELETE FROM login_challenges WHERE expires < now()", &[])
            .await?;
        Ok(c.query_opt(
            "UPDATE login_challenges SET attempts = attempts + 1
             WHERE key_hash = $1 AND attempts < $2 AND expires > now() RETURNING user_id",
            &[&crate::sha256_hex(key), &CHALLENGE_ATTEMPTS],
        )
        .await?
        .map(|r| r.get(0)))
    }

    pub async fn challenge_user(&self, key: &str) -> Result<Option<i64>, crate::Error> {
        let c = self.pool().get().await?;
        Ok(c.query_opt(
            "SELECT user_id FROM login_challenges WHERE key_hash = $1 AND attempts < $2 AND expires > now()",
            &[&crate::sha256_hex(key), &CHALLENGE_ATTEMPTS],
        )
        .await?
        .map(|r| r.get(0)))
    }

    pub async fn end_login_challenge(&self, key: &str) -> Result<(), crate::Error> {
        let c = self.pool().get().await?;
        c.execute(
            "DELETE FROM login_challenges WHERE key_hash = $1",
            &[&crate::sha256_hex(key)],
        )
        .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn allauth_recovery_codes_match() {
        // Vector sacado de allauth (RecoveryCodes.generate_codes) en el GlitchTip 6.2.6 local.
        let seed = "0123456789abcdef".repeat(5);
        assert_eq!(
            allauth_recovery_codes(&seed),
            [
                "64942586", "03959085", "07990366", "16418492", "08962862", "26762693", "03257366", "85808163",
                "85026242", "60612046"
            ]
        );
    }

    use super::*;

    /// RFC 6238, apéndice B (SHA1, llave "12345678901234567890").
    #[test]
    fn rfc6238_vectors() {
        let key = b"12345678901234567890";
        for (t, want) in [
            (59u64, "94287082"),
            (1_111_111_109, "07081804"),
            (1_111_111_111, "14050471"),
            (1_234_567_890, "89005924"),
            (2_000_000_000, "69279037"),
            (20_000_000_000, "65353130"),
        ] {
            assert_eq!(hotp(key, t / 30, 8), want, "t={t}");
            assert_eq!(hotp(key, t / 30, 6), want[2..], "t={t}");
        }
    }

    #[test]
    fn base32_round_trip() {
        assert_eq!(
            base32_encode(b"12345678901234567890"),
            "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ"
        );
        assert_eq!(
            base32_decode("gezd gnbv gy3t qojq gezd gnbv gy3t qojq").unwrap(),
            b"12345678901234567890"
        );
        assert!(base32_decode("1!").is_none());
        let s = new_secret();
        assert_eq!(s.len(), 32);
        assert_eq!(base32_decode(&s).unwrap().len(), 20);
    }

    #[test]
    fn verify_window_and_replay() {
        let s = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
        let now = 1_234_567_890;
        let c = code(s, now).unwrap();
        assert_eq!(verify(s, &c, now, 0), Some(now / 30));
        assert_eq!(verify(s, &c, now + 30, 0), Some(now / 30), "un paso de margen");
        assert_eq!(verify(s, &c, now + 90, 0), None, "vencido");
        assert_eq!(verify(s, &c, now, now / 30), None, "ya usado");
        assert_eq!(verify(s, "12345", now, 0), None);
        assert_eq!(verify(s, &format!("{} {}", &c[..3], &c[3..]), now, 0), Some(now / 30));
    }

    #[test]
    fn otpauth_uri_is_encoded() {
        assert_eq!(
            otpauth_uri("rabbit tracer", "j@x.mx", "ABC"),
            "otpauth://totp/rabbit%20tracer:j@x.mx?secret=ABC&issuer=rabbit%20tracer&algorithm=SHA1&digits=6&period=30"
        );
    }
}
