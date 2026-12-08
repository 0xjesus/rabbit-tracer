//! Búsqueda de issues de GlitchTip 6.2.6 (`apps/issue_events/services.py:filter_issue_list`): tokens con
//! `shlex.split` (si las comillas no cierran, `split()`), filtros `clave:valor` de izquierda a derecha y, desde el
//! primer token sin `:`, búsqueda de texto con todo lo que sigue.

/// Filtros de una búsqueda. Un `is:` o `level:` con valor desconocido filtra por `NULL`: cero resultados.
#[derive(Debug, Default, PartialEq)]
pub struct Search {
    pub status: Vec<Option<i16>>,
    pub level: Vec<Option<i16>>,
    pub has: Vec<String>,
    pub tags: Vec<(String, String)>,
    pub text: Option<String>,
}

pub fn status_from_label(s: &str) -> Option<i16> {
    match s {
        "unresolved" => Some(0),
        "resolved" => Some(1),
        "ignored" => Some(2),
        _ => None,
    }
}

pub fn level_from_label(s: &str) -> Option<i16> {
    ["sample", "debug", "info", "warning", "error", "fatal"]
        .iter()
        .position(|l| *l == s)
        .map(|i| i as i16)
}

/// `shlex.split` de Python en modo POSIX, sin comentarios. `None` si una comilla no cierra o queda un `\` al final.
pub fn shlex_split(s: &str) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_token = false;
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            c if c.is_whitespace() => {
                if in_token {
                    out.push(std::mem::take(&mut cur));
                    in_token = false;
                }
            }
            '\'' => {
                in_token = true;
                loop {
                    match chars.next()? {
                        '\'' => break,
                        x => cur.push(x),
                    }
                }
            }
            '"' => {
                in_token = true;
                loop {
                    match chars.next()? {
                        '"' => break,
                        '\\' => match chars.next()? {
                            x @ ('\\' | '"') => cur.push(x),
                            x => {
                                cur.push('\\');
                                cur.push(x);
                            }
                        },
                        x => cur.push(x),
                    }
                }
            }
            '\\' => {
                in_token = true;
                cur.push(chars.next()?);
            }
            x => {
                in_token = true;
                cur.push(x);
            }
        }
    }
    if in_token {
        out.push(cur);
    }
    Some(out)
}

pub fn parse(query: &str) -> Search {
    let tokens = shlex_split(query).unwrap_or_else(|| query.split_whitespace().map(str::to_owned).collect());
    let mut s = Search::default();
    for (i, t) in tokens.iter().enumerate() {
        match t.split_once(':') {
            Some((name, value)) => {
                let value = value.trim_matches('"');
                match name {
                    "is" => s.status.push(status_from_label(value)),
                    "has" => s.has.push(value.to_owned()),
                    "level" => s.level.push(level_from_label(value)),
                    _ => s.tags.push((name.to_owned(), value.to_owned())),
                }
            }
            None => {
                s.text = Some(tokens[i..].join(" "));
                break;
            }
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shlex_like_python() {
        assert_eq!(
            shlex_split(r#"a "b c" 'd e' f\ g"#).unwrap(),
            vec!["a", "b c", "d e", "f g"]
        );
        assert_eq!(shlex_split(r#""x\"y" "a\nb""#).unwrap(), vec!["x\"y", "a\\nb"]);
        assert_eq!(shlex_split(r#"is:unresolved "#).unwrap(), vec!["is:unresolved"]);
        assert_eq!(shlex_split(r#"""#), None);
        assert_eq!(shlex_split(r#"a\"#), None);
        assert_eq!(shlex_split(r#"key:"two words""#).unwrap(), vec!["key:two words"]);
        assert_eq!(shlex_split("").unwrap(), Vec::<String>::new());
    }

    #[test]
    fn filters_then_text() {
        let s = parse("is:unresolved level:error customer:acme has:browser timeout de pago is:resolved");
        assert_eq!(s.status, vec![Some(0)]);
        assert_eq!(s.level, vec![Some(4)]);
        assert_eq!(s.tags, vec![("customer".into(), "acme".into())]);
        assert_eq!(s.has, vec!["browser".to_string()]);
        assert_eq!(s.text.as_deref(), Some("timeout de pago is:resolved"));
        assert_eq!(
            parse("is:Unresolved").status,
            vec![None],
            "distingue mayúsculas: no hay resultados"
        );
        assert_eq!(parse(r#""niño""#).text.as_deref(), Some("niño"));
        assert_eq!(
            parse(r#"url:"https://x.y/z""#).tags,
            vec![("url".into(), "https://x.y/z".into())]
        );
        // Comilla sin cerrar: split() simple, y la comilla queda en el texto.
        assert_eq!(parse(r#"pago "roto"#).text.as_deref(), Some(r#"pago "roto"#));
    }
}
