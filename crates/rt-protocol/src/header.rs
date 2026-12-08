//! Validación de la cabecera del envelope como `EnvelopeHeaderSchema` de GlitchTip 6.2.6
//! (`apps/event_ingest/schema.py:456-471`, pydantic con `coerce_numbers_to_str`). Si falla, la respuesta es 400
//! `{"detail": "Invalid envelope header"}`.

use serde_json::Value;

/// La cabecera no pasa la validación: 400 `{"detail": "Invalid envelope header"}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidHeader;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EnvelopeHeader {
    /// `event_id` en 32 hex minúsculas, si vino y no estaba en blanco.
    pub event_id: Option<String>,
    pub dsn: Option<String>,
}

/// Valida la cabecera ya leída como JSON. Una cabecera que no es objeto se acepta como vacía (así lo hace ninja).
pub fn validate(header: &Value) -> Result<EnvelopeHeader, InvalidHeader> {
    let Some(obj) = header.as_object() else {
        return Ok(EnvelopeHeader::default());
    };
    let event_id = match obj.get("event_id") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.trim().is_empty() => None,
        Some(Value::String(s)) => Some(parse_uuid(s).ok_or(InvalidHeader)?),
        Some(_) => return Err(InvalidHeader),
    };
    let dsn = match obj.get("dsn") {
        None | Some(Value::Null) => None,
        Some(v) => Some(lax_str(v).ok_or(InvalidHeader)?),
    };
    match obj.get("sdk") {
        None | Some(Value::Null) => {}
        Some(v) => validate_sdk(v)?,
    }
    match obj.get("sent_at") {
        None => {}
        Some(v) if is_datetime(v) => {}
        Some(_) => return Err(InvalidHeader),
    }
    Ok(EnvelopeHeader { event_id, dsn })
}

/// `str` con `coerce_numbers_to_str`: cadena o número.
fn lax_str(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// `str | None` con `coerce_numbers_to_str`.
fn opt_str_ok(v: Option<&Value>) -> bool {
    matches!(v, None | Some(Value::Null)) || v.and_then(lax_str).is_some()
}

/// `ClientSDKInfo`: `name` y `version` obligatorios (pueden ser null), `integrations` lista o null, `packages` objeto o
/// lista de objetos.
fn validate_sdk(v: &Value) -> Result<(), InvalidHeader> {
    let o = v.as_object().ok_or(InvalidHeader)?;
    for key in ["name", "version"] {
        let field = o.get(key).ok_or(InvalidHeader)?;
        if !opt_str_ok(Some(field)) {
            return Err(InvalidHeader);
        }
    }
    match o.get("integrations") {
        None | Some(Value::Null) => {}
        Some(Value::Array(a)) if a.iter().all(|x| opt_str_ok(Some(x))) => {}
        Some(_) => return Err(InvalidHeader),
    }
    let package_ok = |p: &Value| {
        p.as_object()
            .is_some_and(|p| opt_str_ok(p.get("name")) && opt_str_ok(p.get("version")))
    };
    match o.get("packages") {
        None | Some(Value::Null) => {}
        Some(Value::Array(a)) if a.iter().all(package_ok) => {}
        Some(p @ Value::Object(_)) if package_ok(p) => {}
        Some(_) => return Err(InvalidHeader),
    }
    Ok(())
}

/// `datetime` de pydantic en modo laxo: número (unix), cadena numérica, `YYYY-MM-DD` o `YYYY-MM-DD[T ]HH:MM[:SS[.f]]`
/// con zona opcional (`Z`, `±HH:MM`, `±HHMM`, `±HH`).
fn is_datetime(v: &Value) -> bool {
    datetime_micros(v).is_some()
}

/// Igual que [`is_datetime`], pero devuelve el instante en microsegundos unix (UTC). Sin zona se lee como UTC, que es
/// lo que hace Django con `USE_TZ` y zona por defecto UTC. Los números mayores que 2e10 se leen como milisegundos.
pub fn datetime_micros(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => unix_micros(n.as_f64()?),
        Value::String(s) => match s.parse::<f64>() {
            Ok(f) => unix_micros(f),
            Err(_) => parse_datetime(s).map(|(local, offset)| local - offset.unwrap_or(0) * 1_000_000),
        },
        _ => None,
    }
}

/// El `datetime` de [`datetime_micros`] como lo escribe `model_dump(mode="json")` de pydantic:
/// `YYYY-MM-DDTHH:MM:SS[.ffffff]` y la zona tal como vino (`Z` si es UTC, nada si no traía). Los números son UTC.
pub fn datetime_json(v: &Value) -> Option<String> {
    let (local, offset) = match v {
        Value::Number(n) => (unix_micros(n.as_f64()?)?, Some(0)),
        Value::String(s) => match s.parse::<f64>() {
            Ok(f) => (unix_micros(f)?, Some(0)),
            Err(_) => parse_datetime(s)?,
        },
        _ => return None,
    };
    let days = local.div_euclid(86_400_000_000);
    let rest = local.rem_euclid(86_400_000_000);
    let (y, m, d) = civil_from_days(days);
    let secs = rest / 1_000_000;
    let micros = rest % 1_000_000;
    let mut out = format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}",
        secs / 3600,
        secs / 60 % 60,
        secs % 60
    );
    if micros != 0 {
        out.push_str(&format!(".{micros:06}"));
    }
    match offset {
        None => {}
        Some(0) => out.push('Z'),
        Some(o) => {
            let sign = if o < 0 { '-' } else { '+' };
            out.push_str(&format!("{sign}{:02}:{:02}", o.abs() / 3600, o.abs() / 60 % 60));
        }
    }
    Some(out)
}

/// Inversa de `days_from_civil` (Howard Hinnant).
fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

fn unix_micros(f: f64) -> Option<i64> {
    if !f.is_finite() {
        return None;
    }
    let secs = if f.abs() > 2e10 { f / 1000.0 } else { f };
    let micros = (secs * 1e6).round();
    (micros.abs() < 9e18).then_some(micros as i64)
}

/// Días desde 1970-01-01 (algoritmo de Howard Hinnant).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Instante local en microsegundos y la zona en segundos (`None` = sin zona).
fn parse_datetime(s: &str) -> Option<(i64, Option<i64>)> {
    let b = s.as_bytes();
    let num = |r: std::ops::Range<usize>| -> Option<u32> {
        let part = b.get(r)?;
        part.iter()
            .all(u8::is_ascii_digit)
            .then(|| part.iter().fold(0, |a, d| a * 10 + u32::from(d - b'0')))
    };
    let (y, mo, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    if b.get(4) != Some(&b'-') || b.get(7) != Some(&b'-') || !(1..=12).contains(&mo) {
        return None;
    }
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let days = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31][mo as usize - 1];
    if d == 0 || d > days {
        return None;
    }
    let day_micros = days_from_civil(i64::from(y), i64::from(mo), i64::from(d)) * 86_400_000_000;
    if b.len() == 10 {
        return Some((day_micros, None));
    }
    if !matches!(b.get(10), Some(b'T' | b't' | b' ')) {
        return None;
    }
    let (h, mi) = (num(11..13)?, num(14..16)?);
    if b.get(13) != Some(&b':') || h > 23 || mi > 59 {
        return None;
    }
    let mut micros = day_micros + (i64::from(h) * 3600 + i64::from(mi) * 60) * 1_000_000;
    let mut i = 16;
    if b.get(i) == Some(&b':') {
        match num(i + 1..i + 3) {
            Some(sec) if sec <= 59 => {
                micros += i64::from(sec) * 1_000_000;
                i += 3;
            }
            _ => return None,
        }
        if matches!(b.get(i), Some(b'.' | b',')) {
            let start = i + 1;
            i = start;
            let mut frac = 0_i64;
            while let Some(c) = b.get(i).filter(|c| c.is_ascii_digit()) {
                if i - start < 6 {
                    frac = frac * 10 + i64::from(c - b'0');
                }
                i += 1;
            }
            if i == start {
                return None;
            }
            for _ in (i - start)..6 {
                frac *= 10;
            }
            micros += frac;
        }
    }
    match &b[i..] {
        [] => Some((micros, None)),
        [b'Z' | b'z'] => Some((micros, Some(0))),
        [sign @ (b'+' | b'-'), rest @ ..] => {
            let digits: Vec<u8> = rest.iter().copied().filter(|c| *c != b':').collect();
            let colon_ok = rest.len() != 5 || rest[2] == b':';
            if !((digits.len() == 2 || digits.len() == 4) && digits.iter().all(u8::is_ascii_digit) && colon_ok) {
                return None;
            }
            let v = |k: usize| digits.get(k).map_or(0, |c| i64::from(c - b'0'));
            let offset = (v(0) * 10 + v(1)) * 3600 + (v(2) * 10 + v(3)) * 60;
            Some((micros, Some(if *sign == b'+' { offset } else { -offset })))
        }
        _ => None,
    }
}

/// UUID en los formatos que acepta pydantic: 32 hex, con guiones en las posiciones estándar, entre llaves o `urn:uuid:`.
pub fn parse_uuid(s: &str) -> Option<String> {
    let s = s.strip_prefix("urn:uuid:").unwrap_or(s);
    let s = s.strip_prefix('{').and_then(|x| x.strip_suffix('}')).unwrap_or(s);
    let hex = match s.len() {
        32 => s.to_string(),
        36 => {
            let b = s.as_bytes();
            if [8, 13, 18, 23].iter().any(|&i| b[i] != b'-') {
                return None;
            }
            s.replace('-', "")
        }
        _ => return None,
    };
    (hex.len() == 32 && hex.bytes().all(|c| c.is_ascii_hexdigit())).then(|| hex.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ID: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn datetime_values_like_pydantic() {
        // 2026-12-07T01:02:03Z = 1796605323
        let t = 1_796_605_323_000_000_i64;
        assert_eq!(datetime_micros(&json!("2026-12-07T01:02:03Z")), Some(t));
        assert_eq!(datetime_micros(&json!("2026-12-07T01:02:03")), Some(t));
        assert_eq!(datetime_micros(&json!("2026-12-07 03:02:03+02:00")), Some(t));
        assert_eq!(datetime_micros(&json!("2026-12-07T01:02:03.5Z")), Some(t + 500_000));
        assert_eq!(
            datetime_micros(&json!("2026-12-07T01:02:03.1234567Z")),
            Some(t + 123_456)
        );
        assert_eq!(datetime_micros(&json!("2026-12-07T00:02:03-0100")), Some(t));
        assert_eq!(datetime_micros(&json!("2026-12-07")), Some(t - 3_723_000_000));
        assert_eq!(datetime_micros(&json!(1_796_605_323)), Some(t));
        assert_eq!(datetime_micros(&json!(1_796_605_323.25)), Some(t + 250_000));
        assert_eq!(datetime_micros(&json!("1796605323")), Some(t));
        // más de 2e10 se lee en milisegundos, como pydantic
        assert_eq!(datetime_micros(&json!(1_796_605_323_000_i64)), Some(t));
        assert_eq!(datetime_micros(&json!("ayer")), None);
        assert_eq!(datetime_micros(&json!(null)), None);
        assert_eq!(datetime_micros(&json!("2026-02-30")), None);
    }

    fn ok(v: Value) -> EnvelopeHeader {
        validate(&v).unwrap_or_else(|_| panic!("debió aceptar {v}"))
    }

    fn bad(v: Value) {
        assert!(validate(&v).is_err(), "debió rechazar {v}");
    }

    #[test]
    fn event_id_forms() {
        assert_eq!(ok(json!({"event_id": ID})).event_id.as_deref(), Some(ID));
        assert_eq!(
            ok(json!({"event_id": "01234567-89AB-cdef-0123-456789abcdef"}))
                .event_id
                .as_deref(),
            Some(ID)
        );
        assert_eq!(
            ok(json!({"event_id": "{01234567-89ab-cdef-0123-456789abcdef}"}))
                .event_id
                .as_deref(),
            Some(ID)
        );
        assert_eq!(
            ok(json!({"event_id": "urn:uuid:01234567-89ab-cdef-0123-456789abcdef"}))
                .event_id
                .as_deref(),
            Some(ID)
        );
        assert_eq!(ok(json!({"event_id": "  "})).event_id, None);
        assert_eq!(ok(json!({"event_id": null})).event_id, None);
        assert_eq!(ok(json!({})).event_id, None);
        bad(json!({"event_id": "nope"}));
        bad(json!({"event_id": 5}));
        bad(json!({"event_id": "0123-4567-89ab-cdef-0123-4567-89ab-cdef"}));
    }

    #[test]
    fn non_object_header_is_empty() {
        assert_eq!(ok(json!([{}])), EnvelopeHeader::default());
        assert_eq!(ok(json!(5)), EnvelopeHeader::default());
    }

    #[test]
    fn dsn_coerces_numbers_but_not_bools() {
        assert_eq!(ok(json!({"dsn": "http://k@h/1"})).dsn.as_deref(), Some("http://k@h/1"));
        assert_eq!(ok(json!({"dsn": 5})).dsn.as_deref(), Some("5"));
        bad(json!({"dsn": true}));
        bad(json!({"dsn": {}}));
    }

    #[test]
    fn sdk_needs_name_and_version_keys() {
        ok(json!({"sdk": {"name": "sentry.javascript.node", "version": "11.23.0"}}));
        ok(json!({"sdk": {"name": null, "version": null}}));
        ok(json!({"sdk": null}));
        ok(json!({"sdk": {"name": "x", "version": 1, "integrations": ["a", null], "packages": [{"name": "npm:x"}]}}));
        ok(json!({"sdk": {"name": "x", "version": "1", "packages": {"name": "npm:x", "version": "1"}}}));
        bad(json!({"sdk": {"name": "x"}}));
        bad(json!({"sdk": {"version": "1"}}));
        bad(json!({"sdk": "x"}));
        bad(json!({"sdk": {"name": "x", "version": "1", "integrations": "a"}}));
        bad(json!({"sdk": {"name": [], "version": "1"}}));
    }

    #[test]
    fn sent_at_must_be_a_datetime() {
        ok(json!({"sent_at": "2026-12-07T00:07:33.123Z"}));
        ok(json!({"sent_at": "2026-12-07T00:07:33+00:00"}));
        ok(json!({"sent_at": "2026-12-07 00:07:33"}));
        ok(json!({"sent_at": 1765000000}));
        ok(json!({"sent_at": 1765000000.5}));
        bad(json!({"sent_at": null}));
        bad(json!({"sent_at": "ayer"}));
        bad(json!({"sent_at": "2026-13-07T00:00:00Z"}));
        bad(json!({"sent_at": {}}));
    }
}
