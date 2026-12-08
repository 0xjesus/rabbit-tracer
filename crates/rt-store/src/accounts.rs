//! Usuarios, miembros, tokens de API y scopes, como GlitchTip 6.2.6 (docs/referencia/B, A.2 a A.4 y C).

use base64::Engine;
use sha2::Sha256;

use crate::{Error, Store};

/// Scopes de los tokens, en el mismo orden de bits que el `BitField` de GlitchTip (`apps/api_tokens/models.py`).
pub const SCOPE_NAMES: [&str; 16] = [
    "project:read",
    "project:write",
    "project:admin",
    "project:releases",
    "team:read",
    "team:write",
    "team:admin",
    "event:read",
    "event:write",
    "event:admin",
    "org:read",
    "org:write",
    "org:admin",
    "member:read",
    "member:write",
    "member:admin",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Scopes(u64);

impl Scopes {
    pub const ALL: Scopes = Scopes(0xffff);

    pub fn from_bits(bits: u64) -> Scopes {
        Scopes(bits & 0xffff)
    }

    pub fn bits(self) -> u64 {
        self.0
    }

    /// Error con el nombre desconocido (por ejemplo `org:integrations`, que no existe en el bitfield).
    pub fn from_names<'a>(names: impl IntoIterator<Item = &'a str>) -> Result<Scopes, String> {
        let mut bits = 0;
        for n in names {
            let i = SCOPE_NAMES.iter().position(|s| *s == n).ok_or_else(|| n.to_string())?;
            bits |= 1 << i;
        }
        Ok(Scopes(bits))
    }

    pub fn names(self) -> Vec<&'static str> {
        SCOPE_NAMES
            .iter()
            .enumerate()
            .filter(|(i, _)| self.0 & (1 << i) != 0)
            .map(|(_, n)| *n)
            .collect()
    }

    pub fn has(self, name: &str) -> bool {
        SCOPE_NAMES
            .iter()
            .position(|s| *s == name)
            .is_some_and(|i| self.0 & (1 << i) != 0)
    }

    /// Pasa si tiene alguno de la lista: no hay jerarquía entre scopes.
    pub fn any(self, names: &[&str]) -> bool {
        names.iter().any(|n| self.has(n))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TokenAuth {
    pub user_id: i64,
    pub scopes: Scopes,
}

pub fn sha256_hex(s: &str) -> String {
    use sha2::Digest;
    Sha256::digest(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Iteraciones de PBKDF2 de Django 6.0, el que usa GlitchTip 6.2.6.
pub const PBKDF2_ITERATIONS: u32 = 1_200_000;

pub fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf).expect("getrandom");
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

fn random_salt() -> String {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let mut buf = [0u8; 22];
    getrandom::fill(&mut buf).expect("getrandom");
    buf.iter()
        .map(|b| ALPHABET[*b as usize % ALPHABET.len()] as char)
        .collect()
}

/// Hash en el formato de Django: `pbkdf2_sha256$<iteraciones>$<sal>$<base64>`.
pub fn hash_password(password: &str, iterations: u32) -> String {
    let salt = random_salt();
    let mut out = [0u8; 32];
    pbkdf2::pbkdf2_hmac::<Sha256>(password.as_bytes(), salt.as_bytes(), iterations, &mut out);
    format!(
        "pbkdf2_sha256${iterations}${salt}${}",
        base64::engine::general_purpose::STANDARD.encode(out)
    )
}

/// Verifica un hash de Django `pbkdf2_sha256`. Las iteraciones se leen del hash. Otros formatos (o el `!` de una
/// contraseña inutilizable) no pasan.
pub fn verify_password(password: &str, encoded: &str) -> bool {
    let mut parts = encoded.splitn(4, '$');
    let (Some("pbkdf2_sha256"), Some(iter), Some(salt), Some(hash)) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    let Ok(iter) = iter.parse::<u32>() else { return false };
    let Ok(expected) = base64::engine::general_purpose::STANDARD.decode(hash) else {
        return false;
    };
    let mut out = vec![0u8; expected.len().max(1)];
    pbkdf2::pbkdf2_hmac::<Sha256>(password.as_bytes(), salt.as_bytes(), iter, &mut out);
    // Comparación en tiempo constante.
    out.len() == expected.len() && out.iter().zip(&expected).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0
}

impl Store {
    /// Sin contraseña queda inutilizable (`!` y 40 caracteres, como Django).
    pub async fn create_user(
        &self,
        email: &str,
        name: &str,
        password: Option<&str>,
        superuser: bool,
    ) -> Result<i64, Error> {
        let hash = match password {
            Some(p) => hash_password(p, PBKDF2_ITERATIONS),
            None => format!("!{}", &random_hex(20)),
        };
        let c = self.pool.get().await?;
        let row = c
            .query_one(
                "INSERT INTO users (email, name, password, is_superuser, is_staff) VALUES ($1, $2, $3, $4, $4) RETURNING id",
                &[&email, &name, &hash, &superuser],
            )
            .await?;
        Ok(row.get(0))
    }

    pub async fn set_user_active(&self, user: i64, active: bool) -> Result<(), Error> {
        let c = self.pool.get().await?;
        c.execute("UPDATE users SET is_active = $2 WHERE id = $1", &[&user, &active])
            .await?;
        Ok(())
    }

    pub async fn check_password(&self, user: i64, password: &str) -> Result<bool, Error> {
        let c = self.pool.get().await?;
        let row = c
            .query_opt("SELECT password FROM users WHERE id = $1 AND is_active", &[&user])
            .await?;
        Ok(row.is_some_and(|r| verify_password(password, r.get(0))))
    }

    /// Hash de la contraseña de un usuario activo (para revisarla fuera de los hilos async).
    pub async fn password_hash(&self, user: i64) -> Result<Option<String>, Error> {
        let c = self.pool.get().await?;
        Ok(
            c.query_opt("SELECT password FROM users WHERE id = $1 AND is_active", &[&user])
                .await?
                .map(|r| r.get(0)),
        )
    }

    pub async fn user_by_email(&self, email: &str) -> Result<Option<i64>, Error> {
        let c = self.pool.get().await?;
        Ok(c.query_opt("SELECT id FROM users WHERE email = $1", &[&email])
            .await?
            .map(|r| r.get(0)))
    }

    /// Rol: 0 member, 1 admin, 2 manager, 3 owner.
    pub async fn add_member(&self, org: i64, user: i64, role: i16) -> Result<i64, Error> {
        let c = self.pool.get().await?;
        let row = c
            .query_one(
                "INSERT INTO organization_users (organization_id, user_id, role) VALUES ($1, $2, $3)
                 ON CONFLICT (user_id, organization_id) DO UPDATE SET role = EXCLUDED.role RETURNING id",
                &[&org, &user, &role],
            )
            .await?;
        Ok(row.get(0))
    }

    /// Devuelve el token (64 hex en minúsculas). `fixed` sirve para migrar tokens de GlitchTip tal cual.
    pub async fn create_token(
        &self,
        user: i64,
        label: &str,
        scopes: Scopes,
        fixed: Option<&str>,
    ) -> Result<String, Error> {
        let token = fixed.map(str::to_owned).unwrap_or_else(|| random_hex(32));
        let bits = scopes.bits() as i64;
        let c = self.pool.get().await?;
        c.execute(
            "INSERT INTO api_tokens (user_id, token_hash, token_prefix, label, scopes) VALUES ($1, $2, $3, $4, $5)",
            &[
                &user,
                &sha256_hex(&token),
                &token.chars().take(4).collect::<String>(),
                &label,
                &bits,
            ],
        )
        .await?;
        Ok(token)
    }

    pub async fn token_auth(&self, token: &str) -> Result<Option<TokenAuth>, Error> {
        let c = self.pool.get().await?;
        let row = c
            .query_opt(
                "SELECT t.user_id, t.scopes FROM api_tokens t JOIN users u ON u.id = t.user_id
                 WHERE t.token_hash = $1 AND u.is_active",
                &[&sha256_hex(token)],
            )
            .await?;
        Ok(row.map(|r| TokenAuth {
            user_id: r.get(0),
            scopes: Scopes::from_bits(r.get::<_, i64>(1) as u64),
        }))
    }

    /// Token de acceso de OAuth vigente (se guarda como sha256).
    pub async fn oauth_access(&self, token: &str) -> Result<Option<TokenAuth>, Error> {
        let c = self.pool.get().await?;
        let row = c
            .query_opt(
                "SELECT t.user_id, t.scopes FROM oauth_tokens t JOIN users u ON u.id = t.user_id
                 WHERE t.token_hash = $1 AND t.kind = 'access' AND t.expires > now() AND u.is_active",
                &[&sha256_hex(token)],
            )
            .await?;
        Ok(row.map(|r| TokenAuth {
            user_id: r.get(0),
            scopes: Scopes::from_bits(r.get::<_, i64>(1) as u64),
        }))
    }

    /// Organizaciones vivas donde el usuario es miembro, por id.
    pub async fn user_organization_ids(&self, user: i64) -> Result<Vec<i64>, Error> {
        let c = self.pool.get().await?;
        let rows = c
            .query(
                "SELECT o.id FROM organizations o JOIN organization_users m ON m.organization_id = o.id
                 WHERE m.user_id = $1 AND NOT o.is_deleted ORDER BY o.id",
                &[&user],
            )
            .await?;
        Ok(rows.iter().map(|r| r.get(0)).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn django_pbkdf2_hashes_verify() {
        // Hash real del GlitchTip 6.2.6 local (Django 6.0), contraseña de prueba de bench/baseline/glitchtip/seed.py.
        let django = "pbkdf2_sha256$1200000$kkEh6M0mxheF6Y67IYE0jc$1+DiNM7neT7UvnVHgS1NQPH0s8155lXaYnkp8G/fMTA=";
        assert!(verify_password("bench-pass-local", django));
        assert!(!verify_password("bench-pass-locaL", django));
        let h = hash_password("secreto", 1000);
        assert!(h.starts_with("pbkdf2_sha256$1000$"));
        assert!(verify_password("secreto", &h));
        assert!(!verify_password("Secreto", &h));
        assert!(!verify_password("secreto", "!abcdef"));
        assert!(!verify_password("secreto", "argon2$argon2id$v=19$m=102400,t=2,p=8$x$y"));
    }
}
