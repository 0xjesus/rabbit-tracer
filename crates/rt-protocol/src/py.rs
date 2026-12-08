//! Semántica de Python y pydantic que GlitchTip aplica a los datos y que cambia títulos y hashes: `str()` de un valor
//! JSON, formateo con `%`, `str.format(**kw)`, `splitlines`, `truncatechars` y las coerciones laxas de pydantic.

use serde_json::Value;

/// `str(x)` de Python para un valor que llegó como JSON (`json.loads`): `None`, `True`, `1.0`, `{'a': 1}`.
pub fn str_of(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => repr(other),
    }
}

/// `repr(x)` de Python para un valor JSON.
pub fn repr(v: &Value) -> String {
    match v {
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Number(n) => number_str(n),
        Value::String(s) => repr_str(s),
        Value::Array(a) => format!("[{}]", a.iter().map(repr).collect::<Vec<_>>().join(", ")),
        Value::Object(o) => {
            let items: Vec<String> = o.iter().map(|(k, v)| format!("{}: {}", repr_str(k), repr(v))).collect();
            format!("{{{}}}", items.join(", "))
        }
    }
}

/// `str()` de un número de `json.loads`: entero tal cual; flotante con el `repr` de Python (`1.0`, `1e+16`, `inf`).
pub fn number_str(n: &serde_json::Number) -> String {
    if let Some(i) = n.as_i64() {
        return i.to_string();
    }
    if let Some(u) = n.as_u64() {
        return u.to_string();
    }
    float_repr(n.as_f64().unwrap_or(f64::NAN))
}

/// `repr(float)` de Python: el decimal más corto que vuelve al mismo valor, en notación científica si el exponente
/// decimal es menor que -4 o mayor o igual que 16.
pub fn float_repr(f: f64) -> String {
    if f.is_nan() {
        return "nan".into();
    }
    if f.is_infinite() {
        return if f > 0.0 { "inf".into() } else { "-inf".into() };
    }
    // `{:e}` de Rust da el decimal más corto: `1.5e16`, `-2.5e-7`.
    let sci = format!("{f:e}");
    let (mantissa, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let negative = mantissa.starts_with('-');
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let sign = if negative { "-" } else { "" };
    if !(-4..16).contains(&exp) {
        let (first, rest) = digits.split_at(1);
        let mant = if rest.is_empty() {
            first.to_string()
        } else {
            format!("{first}.{rest}")
        };
        let esign = if exp < 0 { "-" } else { "+" };
        return format!("{sign}{mant}e{esign}{:02}", exp.abs());
    }
    let point = exp + 1; // posición del punto decimal respecto a los dígitos
    let body = if point <= 0 {
        format!("0.{}{}", "0".repeat((-point) as usize), digits)
    } else if point as usize >= digits.len() {
        format!("{}{}.0", digits, "0".repeat(point as usize - digits.len()))
    } else {
        let (int, frac) = digits.split_at(point as usize);
        format!("{int}.{frac}")
    };
    format!("{sign}{body}")
}

/// `repr(str)`: comillas simples salvo que el texto tenga `'` y no `"`.
pub fn repr_str(s: &str) -> String {
    let quote = if s.contains('\'') && !s.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::with_capacity(s.len() + 2);
    out.push(quote);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || c as u32 == 0x7f => out.push_str(&format!("\\x{:02x}", c as u32)),
            c if (0x80..0xa0).contains(&(c as u32)) => out.push_str(&format!("\\x{:02x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

/// `truncatechars` de GlitchTip: si pasa de `n` caracteres, los primeros `n - 1` más `…`.
pub fn truncatechars(s: &str, n: usize) -> String {
    if s.chars().count() > n {
        s.chars()
            .take(n.saturating_sub(1))
            .chain(std::iter::once('…'))
            .collect()
    } else {
        s.to_string()
    }
}

/// Primera línea según `str.splitlines()` (cadena vacía si el texto está vacío).
pub fn first_line(s: &str) -> &str {
    let end = s
        .char_indices()
        .find(|(_, c)| {
            matches!(
                c,
                '\n' | '\r' | '\x0b' | '\x0c' | '\x1c' | '\x1d' | '\x1e' | '\u{85}' | '\u{2028}' | '\u{2029}'
            )
        })
        .map_or(s.len(), |(i, _)| i);
    &s[..end]
}

/// Error de Python al formatear, para decidir qué excepción se atrapa.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormatError {
    Type,
    Value,
    Key,
    Index,
}

/// Argumento de `%`: texto, entero o `None`.
#[derive(Debug, Clone, PartialEq)]
pub enum Arg {
    Str(String),
    Int(i128),
    None,
}

impl Arg {
    fn as_str(&self) -> String {
        match self {
            Arg::Str(s) => s.clone(),
            Arg::Int(i) => i.to_string(),
            Arg::None => "None".into(),
        }
    }

    fn as_repr(&self) -> String {
        match self {
            Arg::Str(s) => repr_str(s),
            other => other.as_str(),
        }
    }
}

/// `template % tuple(args)` con los especificadores comunes (`s r a d i u x X o c f F e E g G %`), banderas, ancho y
/// precisión. Devuelve el mismo tipo de error que Python.
pub fn percent_format(template: &str, args: &[Arg]) -> Result<String, FormatError> {
    let chars: Vec<char> = template.chars().collect();
    let mut out = String::new();
    let mut next = 0usize;
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '%' {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        i += 1;
        if i >= chars.len() {
            return Err(FormatError::Value); // "incomplete format"
        }
        if chars[i] == '(' {
            return Err(FormatError::Type); // "format requires a mapping"
        }
        let mut flags = String::new();
        while i < chars.len() && "-+ #0".contains(chars[i]) {
            flags.push(chars[i]);
            i += 1;
        }
        let take_num = |i: &mut usize| -> Result<Option<usize>, FormatError> {
            if *i < chars.len() && chars[*i] == '*' {
                *i += 1;
                return Err(FormatError::Type); // '*' toma un argumento entero; no se usa en la práctica
            }
            let start = *i;
            while *i < chars.len() && chars[*i].is_ascii_digit() {
                *i += 1;
            }
            Ok((*i > start).then(|| chars[start..*i].iter().collect::<String>().parse().unwrap_or(0)))
        };
        let width = take_num(&mut i)?;
        let precision = if i < chars.len() && chars[i] == '.' {
            i += 1;
            Some(take_num(&mut i)?.unwrap_or(0))
        } else {
            None
        };
        while i < chars.len() && "hlL".contains(chars[i]) {
            i += 1;
        }
        let Some(&conv) = chars.get(i) else {
            return Err(FormatError::Value);
        };
        i += 1;
        if conv == '%' {
            out.push('%');
            continue;
        }
        let arg = args.get(next).ok_or(FormatError::Type)?; // "not enough arguments"
        next += 1;
        let left = flags.contains('-');
        let zero = flags.contains('0') && !left;
        let sign_plus = flags.contains('+');
        let sign_space = flags.contains(' ');
        let body = match conv {
            's' | 'r' | 'a' => {
                let s = if conv == 's' { arg.as_str() } else { arg.as_repr() };
                match precision {
                    Some(p) => s.chars().take(p).collect(),
                    None => s,
                }
            }
            'd' | 'i' | 'u' | 'x' | 'X' | 'o' | 'c' => {
                let Arg::Int(n) = arg else {
                    return Err(FormatError::Type);
                };
                let n = *n;
                if conv == 'c' {
                    char::from_u32(n as u32).map(String::from).ok_or(FormatError::Value)?
                } else {
                    let mag = n.unsigned_abs();
                    let mut digits = match conv {
                        'x' => format!("{mag:x}"),
                        'X' => format!("{mag:X}"),
                        'o' => format!("{mag:o}"),
                        _ => mag.to_string(),
                    };
                    if let Some(p) = precision {
                        while digits.len() < p {
                            digits.insert(0, '0');
                        }
                    }
                    if flags.contains('#') {
                        digits.insert_str(
                            0,
                            match conv {
                                'x' => "0x",
                                'X' => "0X",
                                'o' => "0o",
                                _ => "",
                            },
                        );
                    }
                    let sign = if n < 0 {
                        "-"
                    } else if sign_plus {
                        "+"
                    } else if sign_space {
                        " "
                    } else {
                        ""
                    };
                    pad_number(sign, &digits, width, zero)
                }
            }
            'f' | 'F' | 'e' | 'E' | 'g' | 'G' => {
                let Arg::Int(n) = arg else {
                    return Err(FormatError::Type);
                };
                let f = *n as f64;
                let p = precision.unwrap_or(6);
                let digits = match conv {
                    'f' | 'F' => format!("{:.*}", p, f.abs()),
                    'e' | 'E' => {
                        let s = format!("{:.*e}", p, f.abs());
                        let (m, e) = s.split_once('e').unwrap_or((&s, "0"));
                        let e: i32 = e.parse().unwrap_or(0);
                        let s = format!("{m}e{}{:02}", if e < 0 { '-' } else { '+' }, e.abs());
                        if conv == 'E' { s.to_uppercase() } else { s }
                    }
                    _ => {
                        // %g de un entero: sin ceros sobrantes.
                        let s = format!("{}", f.abs());
                        s.trim_end_matches(".0").to_string()
                    }
                };
                let sign = if f < 0.0 {
                    "-"
                } else if sign_plus {
                    "+"
                } else if sign_space {
                    " "
                } else {
                    ""
                };
                pad_number(sign, &digits, width, zero)
            }
            _ => return Err(FormatError::Value), // "unsupported format character"
        };
        let len = body.chars().count();
        match width {
            Some(w)
                if len < w
                    && !matches!(
                        conv,
                        'd' | 'i' | 'u' | 'x' | 'X' | 'o' | 'f' | 'F' | 'e' | 'E' | 'g' | 'G'
                    ) =>
            {
                let pad = " ".repeat(w - len);
                if left {
                    out.push_str(&body);
                    out.push_str(&pad);
                } else {
                    out.push_str(&pad);
                    out.push_str(&body);
                }
            }
            Some(w) if len < w && left => {
                out.push_str(body.trim_start());
                out.push_str(&" ".repeat(w - body.trim_start().chars().count()));
            }
            _ => out.push_str(&body),
        }
    }
    if next < args.len() {
        return Err(FormatError::Type); // "not all arguments converted during string formatting"
    }
    Ok(out)
}

fn pad_number(sign: &str, digits: &str, width: Option<usize>, zero: bool) -> String {
    let len = sign.len() + digits.chars().count();
    match width {
        Some(w) if len < w && zero => format!("{sign}{}{digits}", "0".repeat(w - len)),
        Some(w) if len < w => format!("{}{sign}{digits}", " ".repeat(w - len)),
        _ => format!("{sign}{digits}"),
    }
}

/// `template.format(**kwargs)` con campos `{nombre}`, `{nombre!s}`, `{nombre!r}` y llaves dobles. Un campo posicional
/// (`{}` o `{0}`) es `IndexError`; uno que no está, `KeyError`; una especificación de formato, `ValueError`.
pub fn str_format(template: &str, kwargs: &serde_json::Map<String, Value>) -> Result<String, FormatError> {
    let mut out = String::new();
    let mut it = template.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '{' if it.peek() == Some(&'{') => {
                it.next();
                out.push('{');
            }
            '}' if it.peek() == Some(&'}') => {
                it.next();
                out.push('}');
            }
            '}' => return Err(FormatError::Value), // "Single '}' encountered"
            '{' => {
                let mut field = String::new();
                loop {
                    match it.next() {
                        Some('}') => break,
                        Some(ch) => field.push(ch),
                        None => return Err(FormatError::Value),
                    }
                }
                let (name, conv) = match field.split_once('!') {
                    Some((n, c)) => (n.to_string(), Some(c.to_string())),
                    None => (field.clone(), None),
                };
                if name.contains(':') || conv.as_deref().is_some_and(|c| c.contains(':')) {
                    return Err(FormatError::Value);
                }
                if name.is_empty() || name.chars().all(|ch| ch.is_ascii_digit()) {
                    return Err(FormatError::Index);
                }
                let v = kwargs.get(&name).ok_or(FormatError::Key)?;
                match conv.as_deref() {
                    None | Some("s") => out.push_str(&str_of(v)),
                    Some("r") | Some("a") => out.push_str(&repr(v)),
                    Some(_) => return Err(FormatError::Value),
                }
            }
            c => out.push(c),
        }
    }
    Ok(out)
}

/// `str` de pydantic con `coerce_numbers_to_str`: cadena o número; `None` si el tipo no vale.
pub fn lax_str(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(number_str(n)),
        _ => None,
    }
}

/// `int` laxo de pydantic: entero, flotante sin decimales o cadena de dígitos.
pub fn lax_int(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64().or_else(|| {
            n.as_f64()
                .filter(|f| f.fract() == 0.0 && f.abs() < 9.2e18)
                .map(|f| f as i64)
        }),
        Value::String(s) => s.trim().parse().ok(),
        Value::Bool(b) => Some(i64::from(*b)),
        _ => None,
    }
}

/// `float` laxo de pydantic: número, booleano o cadena numérica.
pub fn lax_float(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::Bool(b) => Some(f64::from(u8::from(*b))),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// `bool` laxo de pydantic: booleano, 0 o 1, o una de las cadenas que acepta.
pub fn lax_bool(v: &Value) -> Option<bool> {
    match v {
        Value::Bool(b) => Some(*b),
        Value::Number(n) => match n.as_f64() {
            Some(0.0) => Some(false),
            Some(1.0) => Some(true),
            _ => None,
        },
        Value::String(s) => match s.to_ascii_lowercase().as_str() {
            "0" | "off" | "f" | "false" | "n" | "no" => Some(false),
            "1" | "on" | "t" | "true" | "y" | "yes" => Some(true),
            _ => None,
        },
        _ => None,
    }
}

/// Veracidad de Python para un valor JSON.
pub fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// `json.dumps(v)` de Python con los separadores por defecto (`", "` y `": "`). Con `ensure_ascii` (el valor por
/// defecto de Python) todo lo que no es ASCII sale como `\uXXXX`, con pares sustitutos fuera del plano básico.
pub fn json_dumps(v: &Value, ensure_ascii: bool) -> String {
    let mut out = String::new();
    write_json(&mut out, v, ensure_ascii);
    out
}

fn write_json(out: &mut String, v: &Value, ascii: bool) {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => out.push_str(&number_str(n)),
        Value::String(s) => write_json_str(out, s, ascii),
        Value::Array(a) => {
            out.push('[');
            for (i, item) in a.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write_json(out, item, ascii);
            }
            out.push(']');
        }
        Value::Object(o) => {
            out.push('{');
            for (i, (k, item)) in o.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write_json_str(out, k, ascii);
                out.push_str(": ");
                write_json(out, item, ascii);
            }
            out.push('}');
        }
    }
}

fn write_json_str(out: &mut String, s: &str, ascii: bool) {
    use std::fmt::Write;
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 || (ascii && (c as u32) > 0x7e) => {
                let mut buf = [0u16; 2];
                for unit in c.encode_utf16(&mut buf) {
                    let _ = write!(out, "\\u{unit:04x}");
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn json_dumps_matches_python() {
        // json.dumps({"detail": [{"message": "x"}], "id": None, "n": [1, 2.5, True]})
        let v = json!({"detail": [{"message": "x"}], "id": null, "n": [1, 2.5, true]});
        assert_eq!(
            json_dumps(&v, true),
            r#"{"detail": [{"message": "x"}], "id": null, "n": [1, 2.5, true]}"#
        );
        // json.dumps("añ\u0001\"\\\n😀") y con ensure_ascii=False
        let s = json!("añ\u{1}\"\\\n😀\u{7f}");
        assert_eq!(json_dumps(&s, true), r#""a\u00f1\u0001\"\\\n\ud83d\ude00\u007f""#);
        assert_eq!(json_dumps(&s, false), "\"añ\\u0001\\\"\\\\\\n😀\u{7f}\"");
        assert_eq!(json_dumps(&json!({}), true), "{}");
        assert_eq!(json_dumps(&json!([]), true), "[]");
        assert_eq!(json_dumps(&json!(1e20), true), "1e+20");
    }

    #[test]
    fn python_str_of_json_values() {
        assert_eq!(str_of(&json!(null)), "None");
        assert_eq!(str_of(&json!(true)), "True");
        assert_eq!(str_of(&json!(1)), "1");
        assert_eq!(str_of(&json!(2.5)), "2.5");
        assert_eq!(str_of(&json!(1000.0)), "1000.0");
        assert_eq!(str_of(&json!(1e16)), "1e+16");
        assert_eq!(str_of(&json!(0.00001)), "1e-05");
        assert_eq!(str_of(&json!(0.0001)), "0.0001");
        assert_eq!(str_of(&json!(-1.5e-7)), "-1.5e-07");
        assert_eq!(str_of(&json!(123456789012345.6)), "123456789012345.6");
        assert_eq!(str_of(&json!({"a": [1, "b", null]})), "{'a': [1, 'b', None]}");
        assert_eq!(str_of(&json!(["it's"])), "[\"it's\"]");
        assert_eq!(str_of(&json!("texto")), "texto");
    }

    #[test]
    fn percent_formatting_like_python() {
        let s = |x: &str| Arg::Str(x.into());
        assert_eq!(
            percent_format("Usuario %s falló %s veces", &[s("ana"), Arg::Int(3)]),
            Ok("Usuario ana falló 3 veces".into())
        );
        assert_eq!(percent_format("%d%%", &[Arg::Int(50)]), Ok("50%".into()));
        assert_eq!(
            percent_format("%05d|%-4s|%4s|%.2s", &[Arg::Int(42), s("ab"), s("c"), s("xyz")]),
            Ok("00042|ab  |   c|xy".into())
        );
        assert_eq!(
            percent_format("%r %x %.3f", &[s("a"), Arg::Int(255), Arg::Int(2)]),
            Ok("'a' ff 2.000".into())
        );
        assert_eq!(percent_format("%s", &[Arg::None]), Ok("None".into()));
        assert_eq!(percent_format("Mal %d", &[s("no-num")]), Err(FormatError::Type));
        assert_eq!(percent_format("%s %s", &[s("a")]), Err(FormatError::Type));
        assert_eq!(percent_format("%s", &[s("a"), s("b")]), Err(FormatError::Type));
        assert_eq!(percent_format("100%", &[s("a")]), Err(FormatError::Value));
        assert_eq!(percent_format("%(k)s", &[s("a")]), Err(FormatError::Type));
        assert_eq!(percent_format("%y", &[s("a")]), Err(FormatError::Value));
    }

    #[test]
    fn str_format_like_python() {
        let kw = json!({"nombre": "Ana", "n": 3}).as_object().unwrap().clone();
        assert_eq!(
            str_format("Hola {nombre}, {n}!r {{x}}", &kw),
            Ok("Hola Ana, 3!r {x}".into())
        );
        assert_eq!(str_format("{nombre!r}", &kw), Ok("'Ana'".into()));
        assert_eq!(str_format("{falta}", &kw), Err(FormatError::Key));
        assert_eq!(str_format("{}", &kw), Err(FormatError::Index));
        assert_eq!(str_format("{n:>4}", &kw), Err(FormatError::Value));
    }

    #[test]
    fn truncation_and_lines() {
        assert_eq!(truncatechars("abc", 3), "abc");
        assert_eq!(truncatechars("abcd", 3), "ab…");
        assert_eq!(truncatechars("😀😀😀😀", 3), "😀😀…");
        assert_eq!(first_line("a\r\nb"), "a");
        assert_eq!(first_line("\nb"), "");
        assert_eq!(first_line("a\u{2028}b"), "a");
        assert_eq!(first_line("sin salto"), "sin salto");
    }

    #[test]
    fn lax_coercions() {
        assert_eq!(lax_str(&json!(7)), Some("7".into()));
        assert_eq!(lax_str(&json!(true)), None);
        assert_eq!(lax_int(&json!("12")), Some(12));
        assert_eq!(lax_int(&json!(3.0)), Some(3));
        assert_eq!(lax_int(&json!(3.5)), None);
        assert_eq!(lax_bool(&json!("true")), Some(true));
        assert_eq!(lax_bool(&json!("quizá")), None);
        assert!(!truthy(&json!({})) && truthy(&json!({"a": null})) && !truthy(&json!("")));
    }
}

/// `urllib.parse.unquote_plus`: `+` a espacio y `%XX` como UTF-8 (con reemplazo si no es válido).
pub fn unquote_plus(s: &str) -> String {
    let b = s.replace('+', " ").into_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && let Some(h) = b.get(i + 1..i + 3)
            && h.iter().all(u8::is_ascii_hexdigit)
        {
            let h = std::str::from_utf8(h).unwrap_or("00");
            out.push(u8::from_str_radix(h, 16).unwrap_or(0));
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `urllib.parse.quote_plus`: deja letras, dígitos y `_.-~`; el espacio pasa a `+` y lo demás a `%XX` en UTF-8.
pub fn quote_plus(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-' | b'~' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// `urllib.parse.parse_qsl(s, keep_blank_values)`: pares en orden, separados por `&`. Sin `keep_blank_values` se
/// descartan los valores vacíos y los pares sin `=`; con él, `a` vale `("a", "")`.
pub fn parse_qsl(s: &str, keep_blank_values: bool) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for part in s.split('&') {
        if part.is_empty() {
            continue;
        }
        let (k, v) = match part.split_once('=') {
            Some(kv) => kv,
            None if keep_blank_values => (part, ""),
            None => continue,
        };
        if v.is_empty() && !keep_blank_values {
            continue;
        }
        out.push((unquote_plus(k), unquote_plus(v)));
    }
    out
}

/// `urllib.parse.urlencode(pairs, doseq=True)` con `quote_plus`.
pub fn urlencode(pairs: &[(String, String)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", quote_plus(k), quote_plus(v)))
        .collect::<Vec<_>>()
        .join("&")
}

#[cfg(test)]
mod qs_tests {
    use super::*;

    #[test]
    fn query_strings_like_urllib() {
        assert_eq!(
            quote_plus("p=2026-12-07 08:02:03.250934+00:00"),
            "p%3D2026-12-07+08%3A02%3A03.250934%2B00%3A00"
        );
        assert_eq!(unquote_plus("a%20b+c%zz"), "a b c%zz");
        assert_eq!(
            parse_qsl("x=1&y=&x=0&z", false),
            vec![("x".into(), "1".into()), ("x".into(), "0".into())]
        );
        assert_eq!(
            parse_qsl("z&y=", true),
            vec![("z".into(), "".into()), ("y".into(), "".into())]
        );
    }
}
