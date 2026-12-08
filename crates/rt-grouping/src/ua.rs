//! Parser de User-Agent con la semántica exacta que usa GlitchTip 6.2.6 para los tags `browser`, `os.name` y
//! `device`: `user_agents` 2.2.0 sobre la API heredada `ua_parser.user_agent_parser` 1.0.2 (Apache-2.0) y las reglas
//! de uap-core en `ua-parser-builtins` 202603 (Apache-2.0), exportadas a `data/uap-202603.json`. Ver NOTICE.md.
//!
//! Memoria: compilar las 1,241 reglas cuesta 40 MB en modo ASCII y 200 MB en Unicode (las repeticiones como
//! `.{0,300}` se expanden). Para no pagarlo, sin cambiar ningún resultado:
//!
//! - De cada regla se extraen literales de los que al menos uno aparece en cualquier texto que la regla acepte. Si
//!   ninguno está en el User-Agent, la regla no puede coincidir y se salta sin compilarla.
//! - Si el User-Agent es ASCII (casi siempre) se usa la regla compilada sin Unicode: sobre texto ASCII, `\d`, `\w`,
//!   `\s`, `.` y la comparación sin mayúsculas dan lo mismo que en Unicode, y el autómata es mucho más chico.
//! - Las reglas compiladas y los resultados van a cachés con tope que se vacían al llenarse (como la caché de 200
//!   entradas de `ua_parser`).

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use regex::{Regex, RegexBuilder, bytes};
use regex_syntax::hir::{Hir, HirKind};
use serde_json::Value;

/// Lo que GlitchTip saca de un User-Agent.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UserAgent {
    pub browser_family: String,
    pub browser_version: String,
    pub os_family: String,
    pub os_version: String,
    pub device_family: String,
    pub device_brand: Option<String>,
    pub device_model: Option<String>,
}

const RULES_JSON: &str = include_str!("../data/uap-202603.json");
/// Reglas compiladas en modo ASCII que se guardan por defecto (unos 40 KB cada una con su caché). Con 256, el peor
/// caso medido (30 mil User-Agent distintos) suma 10 MB; con 1,024, 87 MB pero 15 veces más rápido en ese caso.
pub const DEFAULT_MAX_ASCII_COMPILED: usize = 256;
static MAX_ASCII_COMPILED: AtomicUsize = AtomicUsize::new(DEFAULT_MAX_ASCII_COMPILED);

/// Cambia el tope de reglas compiladas en modo ASCII que se guardan.
pub fn set_max_compiled_rules(max: usize) {
    MAX_ASCII_COMPILED.store(max.max(1), Ordering::Relaxed);
}
/// Reglas compiladas en Unicode que se guardan (hasta unos MB cada una; solo para User-Agent no ASCII).
const MAX_UNICODE_COMPILED: usize = 8;
/// User-Agent cuyo resultado se guarda.
const MAX_RESULTS: usize = 512;

struct Rule {
    id: usize,
    pattern: String,
    case_insensitive: bool,
    /// Reemplazos: familia y luego v1..v4 (navegador, sistema) o marca y modelo (dispositivo).
    repl: [Option<String>; 5],
    /// Al menos uno aparece en todo texto que la regla acepta (en minúsculas si la regla ignora mayúsculas). `None`:
    /// no se pudo deducir y la regla siempre se evalúa.
    literals: Option<Vec<String>>,
    /// Posición en el patrón del `)` que cierra cada grupo de captura (índice 0 sin usar), para `lastindex`.
    close_pos: Vec<usize>,
}

enum Compiled {
    Ascii(bytes::Regex),
    Unicode(Regex),
}

#[derive(Default)]
struct Cache {
    ascii: HashMap<usize, Arc<Compiled>>,
    unicode: HashMap<usize, Arc<Compiled>>,
}

fn cache() -> &'static Mutex<Cache> {
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    CACHE.get_or_init(Mutex::default)
}

impl Rule {
    /// ¿Puede la regla coincidir con este User-Agent? `lower` es el User-Agent en minúsculas ASCII.
    fn may_match(&self, ua: &str, lower: &str) -> bool {
        let Some(literals) = &self.literals else {
            return true;
        };
        if self.case_insensitive {
            // En Unicode, `k` y `s` sin mayúsculas también aceptan K (U+212A) y ſ (U+017F): sin prefiltro.
            !ua.is_ascii() || literals.iter().any(|l| lower.contains(l.as_str()))
        } else {
            literals.iter().any(|l| ua.contains(l.as_str()))
        }
    }

    fn compiled(&self, ascii: bool) -> Arc<Compiled> {
        let mut cache = cache().lock().unwrap_or_else(|e| e.into_inner());
        let (map, max) = if ascii {
            (&mut cache.ascii, MAX_ASCII_COMPILED.load(Ordering::Relaxed))
        } else {
            (&mut cache.unicode, MAX_UNICODE_COMPILED)
        };
        if let Some(c) = map.get(&self.id) {
            return c.clone();
        }
        let compiled = Arc::new(if ascii {
            Compiled::Ascii(
                bytes::RegexBuilder::new(&self.pattern)
                    .unicode(false)
                    .case_insensitive(self.case_insensitive)
                    .build()
                    .expect("las reglas de uap-core compilan en modo ASCII (lo comprueba la prueba diferencial)"),
            )
        } else {
            Compiled::Unicode(
                RegexBuilder::new(&self.pattern)
                    .case_insensitive(self.case_insensitive)
                    .build()
                    .expect("las reglas de uap-core compilan (lo comprueba la prueba diferencial)"),
            )
        });
        if map.len() >= max {
            map.clear();
        }
        map.insert(self.id, compiled.clone());
        compiled
    }

    /// Grupos de la coincidencia, si la regla coincide.
    fn captures<'a>(&self, ua: &'a str, lower: &str) -> Option<Caps<'a>> {
        if !self.may_match(ua, lower) {
            return None;
        }
        let spans: Vec<Option<(usize, usize)>> = match &*self.compiled(ua.is_ascii()) {
            Compiled::Ascii(re) => re
                .captures(ua.as_bytes())?
                .iter()
                .map(|m| m.map(|m| (m.start(), m.end())))
                .collect(),
            Compiled::Unicode(re) => re
                .captures(ua)?
                .iter()
                .map(|m| m.map(|m| (m.start(), m.end())))
                .collect(),
        };
        Some(Caps { ua, spans })
    }
}

/// Literales de los que al menos uno está en todo texto que `hir` acepta, o `None` si no se puede asegurar.
fn required_literals(hir: &Hir) -> Option<Vec<String>> {
    match hir.kind() {
        HirKind::Literal(lit) => Some(vec![String::from_utf8(lit.0.to_vec()).ok()?]),
        HirKind::Capture(c) => required_literals(&c.sub),
        HirKind::Repetition(r) if r.min >= 1 => required_literals(&r.sub),
        HirKind::Concat(items) => {
            // El hijo más selectivo: literales más largos y, a igualdad, menos alternativas.
            items.iter().filter_map(required_literals).max_by_key(|set| {
                (
                    set.iter().map(|l| l.len()).min().unwrap_or(0),
                    std::cmp::Reverse(set.len()),
                )
            })
        }
        HirKind::Alternation(items) => {
            let mut all = Vec::new();
            for item in items {
                all.extend(required_literals(item)?);
            }
            Some(all)
        }
        _ => None,
    }
}

fn literals_for(pattern: &str, case_insensitive: bool) -> Option<Vec<String>> {
    // Sin `case_insensitive` el literal queda como texto; la comparación sin mayúsculas se hace aparte.
    let hir = regex_syntax::ParserBuilder::new().build().parse(pattern).ok()?;
    let literals = required_literals(&hir)?;
    if literals.iter().any(String::is_empty) {
        return None;
    }
    if case_insensitive {
        if literals.iter().any(|l| !l.is_ascii()) {
            return None;
        }
        return Some(literals.iter().map(|l| l.to_ascii_lowercase()).collect());
    }
    Some(literals)
}

struct Rules {
    user_agent: Vec<Rule>,
    os: Vec<Rule>,
    device: Vec<Rule>,
}

fn rules() -> &'static Rules {
    static RULES: OnceLock<Rules> = OnceLock::new();
    RULES.get_or_init(|| {
        let data: Value = serde_json::from_str(RULES_JSON).expect("data/uap-202603.json es JSON válido");
        let mut next_id = 0;
        let mut load = |kind: &str, keys: [&str; 5]| -> Vec<Rule> {
            let empty = Vec::new();
            data[kind]
                .as_array()
                .unwrap_or(&empty)
                .iter()
                .map(|r| {
                    let pattern = r["regex"].as_str().unwrap_or_default().to_string();
                    let case_insensitive = r["i"].as_bool().unwrap_or(false);
                    next_id += 1;
                    Rule {
                        id: next_id,
                        literals: literals_for(&pattern, case_insensitive),
                        close_pos: group_close_positions(&pattern),
                        pattern,
                        case_insensitive,
                        repl: keys.map(|k| r[k].as_str().map(str::to_owned)),
                    }
                })
                .collect()
        };
        Rules {
            user_agent: load("user_agent", ["family", "v1", "v2", "", ""]),
            os: load("os", ["family", "v1", "v2", "v3", "v4"]),
            device: load("device", ["family", "brand", "model", "", ""]),
        }
    })
}

/// Posición del `)` de cierre de cada grupo de captura, en el orden de numeración de los grupos.
fn group_close_positions(pattern: &str) -> Vec<usize> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut close = vec![0];
    let mut stack: Vec<Option<usize>> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '\\' => i += 1,
            '[' => {
                // Clase de caracteres: un `]` justo al inicio (o tras `^`) es literal.
                i += 1;
                if chars.get(i) == Some(&'^') {
                    i += 1;
                }
                if chars.get(i) == Some(&']') {
                    i += 1;
                }
                while i < chars.len() && chars[i] != ']' {
                    if chars[i] == '\\' {
                        i += 1;
                    }
                    i += 1;
                }
            }
            '(' => {
                let named = chars.get(i + 1) == Some(&'?')
                    && (chars.get(i + 2) == Some(&'P') && chars.get(i + 3) == Some(&'<')
                        || chars.get(i + 2) == Some(&'<') && !matches!(chars.get(i + 3), Some('=' | '!')));
                if chars.get(i + 1) != Some(&'?') || named {
                    close.push(0);
                    stack.push(Some(close.len() - 1));
                } else {
                    stack.push(None);
                }
            }
            ')' => {
                if let Some(Some(group)) = stack.pop() {
                    close[group] = i;
                }
            }
            _ => {}
        }
        i += 1;
    }
    close
}

/// Grupos de una coincidencia, como `re.Match`: índice 0 es la coincidencia completa.
struct Caps<'a> {
    ua: &'a str,
    spans: Vec<Option<(usize, usize)>>,
}

impl Caps<'_> {
    /// Número de grupos más uno.
    fn len(&self) -> usize {
        self.spans.len()
    }

    fn get(&self, i: usize) -> Option<&str> {
        self.spans.get(i).copied().flatten().map(|(s, e)| &self.ua[s..e])
    }

    fn end(&self, i: usize) -> Option<usize> {
        self.spans.get(i).copied().flatten().map(|(_, e)| e)
    }
}

/// `match.lastindex` de Python: el último grupo de captura que se cerró. Entre los grupos que participaron, el que
/// termina más a la derecha; si empatan, el de `)` más tardío en el patrón (el que envuelve, o el que va después).
fn lastindex(caps: &Caps, close_pos: &[usize]) -> usize {
    (1..caps.len())
        .filter_map(|i| caps.end(i).map(|end| (end, close_pos.get(i).copied().unwrap_or(0), i)))
        .max()
        .map_or(0, |(_, _, i)| i)
}

fn group(caps: &Caps, i: usize) -> Option<String> {
    caps.get(i).map(str::to_owned)
}

/// `MultiReplace`: `$n` es el grupo n (`$0`, el último), se quitan espacios y vacío pasa a `None`.
fn multi_replace(template: &str, caps: &Caps) -> Option<String> {
    let groups = caps.len() - 1;
    let mut out = String::new();
    let mut chars = template.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '$'
            && let Some(d) = chars.peek().and_then(|d| d.to_digit(10))
        {
            chars.next();
            let index = d as i64 - 1;
            let index = if index < 0 { groups as i64 + index } else { index };
            if index >= 0 && (index as usize) < groups {
                out.push_str(caps.get(index as usize + 1).unwrap_or(""));
            }
            continue;
        }
        out.push(c);
    }
    let out = out.trim();
    (!out.is_empty()).then(|| out.to_string())
}

fn nonempty(s: Option<String>) -> Option<String> {
    s.filter(|s| !s.is_empty())
}

fn parse_user_agent(ua: &str, lower: &str) -> (String, [Option<String>; 3]) {
    let mut result = (None, [None, None, None]);
    for rule in &rules().user_agent {
        result = (None, [None, None, None]);
        if let Some(caps) = rule.captures(ua, lower) {
            let last = lastindex(&caps, &rule.close_pos);
            let family = match rule.repl[0].as_deref().filter(|r| !r.is_empty()) {
                Some(r) if r.contains("$1") => Some(r.replace("$1", caps.get(1).unwrap_or(""))),
                Some(r) => Some(r.to_string()),
                None => group(&caps, 1),
            };
            let v1 = match rule.repl[1].as_deref().filter(|r| !r.is_empty()) {
                Some(r) => Some(r.to_string()),
                None if last >= 2 => nonempty(group(&caps, 2)),
                None => None,
            };
            let v2 = match rule.repl[2].as_deref().filter(|r| !r.is_empty()) {
                Some(r) => Some(r.to_string()),
                None if last >= 3 => nonempty(group(&caps, 3)),
                None => None,
            };
            let v3 = if last >= 4 { nonempty(group(&caps, 4)) } else { None };
            result = (family, [v1, v2, v3]);
        }
        if result.0.as_deref().is_some_and(|f| !f.is_empty()) {
            break;
        }
    }
    let (family, versions) = result;
    (
        nonempty(family).unwrap_or_else(|| "Other".into()),
        versions.map(nonempty),
    )
}

fn parse_os(ua: &str, lower: &str) -> (String, [Option<String>; 3]) {
    let mut result: [Option<String>; 5] = Default::default();
    for rule in &rules().os {
        result = Default::default();
        if let Some(caps) = rule.captures(ua, lower) {
            let last = lastindex(&caps, &rule.close_pos);
            for (k, slot) in result.iter_mut().enumerate() {
                *slot = match rule.repl[k].as_deref().filter(|r| !r.is_empty()) {
                    Some(r) => multi_replace(r, &caps),
                    None if (k == 0 && last >= 1) || (k > 0 && last > k) => group(&caps, k + 1),
                    None => None,
                };
            }
        }
        if result[0].as_deref().is_some_and(|f| !f.is_empty()) {
            break;
        }
    }
    let [family, v1, v2, v3, _] = result;
    (nonempty(family).unwrap_or_else(|| "Other".into()), [v1, v2, v3])
}

fn parse_device(ua: &str, lower: &str) -> (String, Option<String>, Option<String>) {
    let mut result = (None, None, None);
    for rule in &rules().device {
        result = (None, None, None);
        if let Some(caps) = rule.captures(ua, lower) {
            let family = match rule.repl[0].as_deref().filter(|r| !r.is_empty()) {
                Some(r) => multi_replace(r, &caps),
                None => group(&caps, 1),
            };
            let brand = rule.repl[1]
                .as_deref()
                .filter(|r| !r.is_empty())
                .and_then(|r| multi_replace(r, &caps));
            let model = match rule.repl[2].as_deref().filter(|r| !r.is_empty()) {
                Some(r) => multi_replace(r, &caps),
                None if caps.len() > 1 => group(&caps, 1),
                None => None,
            };
            result = (family, brand, model);
        }
        if result.0.as_deref().is_some_and(|f| !f.is_empty()) {
            break;
        }
    }
    let (family, brand, model) = result;
    (family.unwrap_or_else(|| "Other".into()), brand, model)
}

/// `user_agents.parsers.parse_version` + `version_string`: las partes que son dígitos pasan a entero.
fn version_string(parts: &[Option<String>; 3]) -> String {
    parts
        .iter()
        .flatten()
        .map(|p| {
            if !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()) {
                let trimmed = p.trim_start_matches('0');
                if trimmed.is_empty() {
                    "0".to_string()
                } else {
                    trimmed.to_string()
                }
            } else {
                p.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(".")
}

/// `user_agents.parse(ua)`.
pub fn parse(ua: &str) -> UserAgent {
    static RESULTS: OnceLock<Mutex<HashMap<String, UserAgent>>> = OnceLock::new();
    let results = RESULTS.get_or_init(Mutex::default);
    if let Some(hit) = results.lock().unwrap_or_else(|e| e.into_inner()).get(ua) {
        return hit.clone();
    }
    let lower = ua.to_ascii_lowercase();
    let (browser_family, browser) = parse_user_agent(ua, &lower);
    let (os_family, os) = parse_os(ua, &lower);
    let (device_family, device_brand, device_model) = parse_device(ua, &lower);
    let parsed = UserAgent {
        browser_family,
        browser_version: version_string(&browser),
        os_family,
        os_version: version_string(&os),
        device_family,
        device_brand,
        device_model,
    };
    let mut results = results.lock().unwrap_or_else(|e| e.into_inner());
    if results.len() >= MAX_RESULTS {
        results.clear();
    }
    results.insert(ua.to_owned(), parsed.clone());
    parsed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_lastindex_follows_the_last_closed_group() {
        let close = group_close_positions(r"((a)b)(c)?");
        assert_eq!(close, vec![0, 5, 3, 8]);
        let caps = |pattern: &str, ua: &'static str| {
            let c = Regex::new(pattern).unwrap().captures(ua).unwrap();
            Caps {
                ua,
                spans: c.iter().map(|m| m.map(|m| (m.start(), m.end()))).collect(),
            }
        };
        assert_eq!(lastindex(&caps(r"((a)b)(c)?", "ab"), &close), 1);
        assert_eq!(lastindex(&caps(r"((a)b)(c)?", "abc"), &close), 3);
        let close = group_close_positions(r"(a)()");
        assert_eq!(lastindex(&caps(r"(a)()", "a"), &close), 2);
        assert_eq!(group_close_positions(r"[(\]](?:x)(?P<n>y)"), vec![0, 17]);
    }

    #[test]
    fn required_literals_are_sound() {
        assert_eq!(
            literals_for(r"(iPhone|iPad).{0,30}OS (\d+)", false),
            Some(vec!["iPhone".into(), "iPad".into()])
        );
        assert_eq!(literals_for(r"; *(SAMSUNG )?SM-(\w+)", true), Some(vec!["sm-".into()]));
        assert_eq!(literals_for(r"(?:Foo)?(\d+)", false), None);
        assert_eq!(literals_for(r"a|\d", false), None);
    }

    #[test]
    fn version_parts_are_python_ints_when_digits() {
        assert_eq!(
            version_string(&[Some("010".into()), Some("0".into()), Some("b2".into())]),
            "10.0.b2"
        );
        assert_eq!(version_string(&[Some("".into()), None, Some("3".into())]), ".3");
    }
}
