//! Credenciales de ingesta: de dónde sale la llave pública del DSN y cómo se valida.
//!
//! Reproduce `auth_from_request` y `UUID(...)` de GlitchTip 6.2.6 (`apps/event_ingest/authentication.py:56-81`,
//! `:155-163`) y `parse_auth_header` (`sentry/utils/auth.py`), con el comportamiento del port en Rust de
//! glitchtip-rust 0.12 (`crates/gt-ingest/src/auth.rs`, MIT). Ver NOTICE.md.

/// Llave pública del DSN: 16 bytes. Se muestra como 32 hex en minúsculas, sin guiones.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PublicKey(pub [u8; 16]);

impl PublicKey {
    /// Acepta lo mismo que `uuid.UUID(str)` de Python: 32 dígitos hex con o sin guiones, entre llaves o con prefijo
    /// `urn:uuid:`.
    pub fn parse(raw: &str) -> Option<Self> {
        let s = raw.replace("urn:", "").replace("uuid:", "");
        let s = s.trim_matches(|c| c == '{' || c == '}').replace('-', "");
        if s.len() != 32 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let mut out = [0u8; 16];
        for (i, byte) in out.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok()?;
        }
        Some(Self(out))
    }

    pub fn hex(&self) -> String {
        self.0.iter().map(|b| format!("{b:02x}")).collect()
    }
}

/// Dónde puede venir la credencial en una petición de ingesta.
#[derive(Debug, Default, Clone, Copy)]
pub struct RequestAuth<'a> {
    pub query: Option<&'a str>,
    pub authorization: Option<&'a str>,
    pub x_sentry_auth: Option<&'a str>,
}

/// La llave tal como vino (sin validar). `None` = no hay credencial ("Unable to find authentication information").
pub fn extract_key(req: &RequestAuth<'_>) -> Option<String> {
    // Query: el primer *nombre* que coincida, y de ese nombre el último valor (QueryDict de Django).
    if let Some(q) = req.query {
        let pairs: Vec<(String, String)> = q
            .split('&')
            .filter(|p| !p.is_empty())
            .map(|p| match p.split_once('=') {
                Some((k, v)) => (url_decode(k), url_decode(v)),
                None => (url_decode(p), String::new()),
            })
            .collect();
        if let Some((name, _)) = pairs.iter().find(|(k, _)| k == "sentry_key" || k == "glitchtip_key") {
            return pairs.iter().rev().find(|(k, _)| k == name).map(|(_, v)| v.clone());
        }
    }
    let authorization = req.authorization.unwrap_or("");
    if authorization
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case("bearer "))
    {
        return Some(authorization[7..].trim().to_string());
    }
    // `META.get("HTTP_X_SENTRY_AUTH", META.get("HTTP_AUTHORIZATION"))`: una X-Sentry-Auth vacía gana y no cuenta.
    let header = req.x_sentry_auth.unwrap_or(authorization);
    if header.is_empty() {
        return None;
    }
    let pairs = parse_auth_header(header);
    let get = |name: &str| pairs.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone());
    // Cabecera sin llave: GlitchTip llama a UUID(None) y responde "badly formed"; aquí, cadena vacía.
    Some(get("sentry_key").or_else(|| get("glitchtip_key")).unwrap_or_default())
}

/// Decodifica un componente de query como `QueryDict`: `+` es espacio y un `%` inválido pasa tal cual.
fn url_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' => match b
                .get(i + 1..i + 3)
                .and_then(|h| std::str::from_utf8(h).ok())
                .and_then(|h| u8::from_str_radix(h, 16).ok())
            {
                Some(v) => {
                    out.push(v);
                    i += 2;
                }
                None => out.push(b'%'),
            },
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `parse_auth_header`: todo después del primer espacio, separado por comas en pares `k=v`. Un par sin `=` invalida
/// toda la cabecera (en Python `dict()` falla y devuelve `{}`).
pub fn parse_auth_header(header: &str) -> Vec<(String, String)> {
    let Some((_, rest)) = header.split_once(' ') else {
        return Vec::new();
    };
    let mut pairs = Vec::new();
    for piece in rest.split(',') {
        match piece.trim().split_once('=') {
            Some((k, v)) => pairs.push((k.to_string(), v.to_string())),
            None => return Vec::new(),
        }
    }
    pairs
}

/// La llave del campo `dsn` de la cabecera del envelope (`http://<llave>@host/1`). Divergencia 2 de PLAN 3.13.
pub fn key_from_dsn(dsn: &str) -> Option<String> {
    let (_, rest) = dsn.split_once("://")?;
    let authority = rest.split('/').next()?;
    let (userinfo, _) = authority.rsplit_once('@')?;
    let key = userinfo.split(':').next()?;
    (!key.is_empty()).then(|| key.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEX: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn public_key_accepts_python_uuid_forms() {
        let k = PublicKey::parse(HEX).unwrap();
        assert_eq!(k.hex(), HEX);
        for form in [
            "01234567-89ab-cdef-0123-456789abcdef",
            "0123456789ABCDEF0123456789ABCDEF",
            "{01234567-89ab-cdef-0123-456789abcdef}",
            "urn:uuid:01234567-89ab-cdef-0123-456789abcdef",
            "0123-4567-89ab-cdef-0123-4567-89ab-cdef",
        ] {
            assert_eq!(PublicKey::parse(form), Some(k), "{form}");
        }
    }

    #[test]
    fn public_key_rejects_bad_forms() {
        for bad in [
            "",
            "nothex",
            "0123456789abcdef0123456789abcde",
            "0123456789abcdef0123456789abcdef0",
            "g123456789abcdef0123456789abcdef",
            " 0123456789abcdef0123456789abcdef",
        ] {
            assert_eq!(PublicKey::parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn query_key_wins_and_takes_last_value_of_first_matching_name() {
        let r = RequestAuth {
            query: Some("a=1&glitchtip_key=g1&sentry_key=s&glitchtip_key=g2"),
            authorization: Some("Bearer x"),
            x_sentry_auth: None,
        };
        assert_eq!(extract_key(&r).as_deref(), Some("g2"));
    }

    #[test]
    fn query_values_are_percent_decoded() {
        let r = RequestAuth {
            query: Some("sentry_key=ab%63+d"),
            ..Default::default()
        };
        assert_eq!(extract_key(&r).as_deref(), Some("abc d"));
    }

    #[test]
    fn bearer_then_x_sentry_auth_then_authorization() {
        let bearer = RequestAuth {
            authorization: Some("bEaReR  k1 "),
            x_sentry_auth: Some("Sentry sentry_key=k2"),
            ..Default::default()
        };
        assert_eq!(extract_key(&bearer).as_deref(), Some("k1"));
        let xsa = RequestAuth {
            authorization: Some("Sentry sentry_key=k3"),
            x_sentry_auth: Some("Sentry sentry_version=7, sentry_key=k2"),
            ..Default::default()
        };
        assert_eq!(extract_key(&xsa).as_deref(), Some("k2"));
        let authz = RequestAuth {
            authorization: Some("Sentry sentry_key=k3,sentry_secret=x"),
            ..Default::default()
        };
        assert_eq!(extract_key(&authz).as_deref(), Some("k3"));
        let gk = RequestAuth {
            x_sentry_auth: Some("Sentry glitchtip_key=k4"),
            ..Default::default()
        };
        assert_eq!(extract_key(&gk).as_deref(), Some("k4"));
    }

    #[test]
    fn missing_credentials() {
        assert_eq!(extract_key(&RequestAuth::default()), None);
        assert_eq!(
            extract_key(&RequestAuth {
                query: Some("x=1"),
                ..Default::default()
            }),
            None
        );
        // Cabecera presente pero sin llave: en GlitchTip termina como "badly formed" (UUID(None)), no como "missing".
        let no_key = RequestAuth {
            x_sentry_auth: Some("Sentry sentry_version=7"),
            ..Default::default()
        };
        assert_eq!(extract_key(&no_key).as_deref(), Some(""));
    }

    #[test]
    fn auth_header_pair_without_equals_poisons_everything() {
        assert_eq!(parse_auth_header("Sentry sentry_key=a, junk"), vec![]);
        assert_eq!(parse_auth_header("nospace"), vec![]);
        assert_eq!(
            parse_auth_header("Sentry  sentry_key = a ,b=c=d"),
            vec![("sentry_key ".into(), " a".into()), ("b".into(), "c=d".into())]
        );
    }

    #[test]
    fn key_from_envelope_dsn() {
        assert_eq!(
            key_from_dsn(&format!("https://{HEX}@o1.ingest.example/1")).as_deref(),
            Some(HEX)
        );
        assert_eq!(
            key_from_dsn(&format!("http://{HEX}:secret@localhost:7289/1")).as_deref(),
            Some(HEX)
        );
        assert_eq!(key_from_dsn("http://localhost/1"), None);
        assert_eq!(key_from_dsn("no es un dsn"), None);
    }
}
