//! Paginación por cursor de GlitchTip 6.2.6: `AsyncLinkHeaderPagination` (`glitchtip/api/pagination.py`) sobre
//! `CursorPagination` de django-ninja-cursor-pagination 0.1.0 (Apache 2.0, ver NOTICE.md). Keyset sobre el primer
//! campo de orden, con `offset` para desempatar; cabeceras `Link`, `X-Hits` y `X-Max-Hits`.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use rt_protocol::py;

/// Cursor decodificado: `o` (offset, 0..=100), `r` (al revés) y `p` (posición).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Cursor {
    pub offset: i64,
    pub reverse: bool,
    pub position: Option<String>,
}

pub const MAX_PAGE: i64 = 100;
const OFFSET_CUTOFF: i64 = 100;
pub const MAX_HITS: i64 = 1000;

impl Cursor {
    /// `decode_cursor`: base64 de una query string; `None` = cursor inválido (`Invalid cursor.`).
    pub fn decode(encoded: Option<&str>) -> Option<Self> {
        let Some(encoded) = encoded else {
            return Some(Self::default());
        };
        let raw: String = encoded
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '='))
            .collect();
        let bytes = STANDARD.decode(raw).ok()?;
        let qs = String::from_utf8(bytes).ok()?;
        let tokens = py::parse_qsl(&qs, true);
        let get = |k: &str| tokens.iter().find(|(t, _)| t == k).map(|(_, v)| v.clone());
        let offset: i64 = get("o").map_or(Some(0), |o| o.trim().parse().ok())?;
        let reverse: i64 = get("r").map_or(Some(0), |r| r.trim().parse().ok())?;
        Some(Self {
            offset: offset.clamp(0, OFFSET_CUTOFF),
            reverse: reverse != 0,
            position: get("p"),
        })
    }

    fn encode(&self) -> String {
        let mut tokens = Vec::new();
        if self.offset != 0 {
            tokens.push(("o".to_string(), self.offset.to_string()));
        }
        if self.reverse {
            tokens.push(("r".to_string(), "1".to_string()));
        }
        if let Some(p) = &self.position {
            tokens.push(("p".to_string(), p.clone()));
        }
        STANDARD.encode(py::urlencode(&tokens))
    }
}

/// `_replace_query_param(url, "cursor", valor)`: query reordenada alfabéticamente y codificada con `quote_plus`.
fn replace_cursor(base_url: &str, cursor: &str) -> String {
    let (head, query) = base_url.split_once('?').unwrap_or((base_url, ""));
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    for (k, v) in py::parse_qsl(query, true) {
        match groups.iter_mut().find(|(g, _)| *g == k) {
            Some((_, vals)) => vals.push(v),
            None => groups.push((k, vec![v])),
        }
    }
    match groups.iter_mut().find(|(g, _)| g == "cursor") {
        Some((_, vals)) => *vals = vec![cursor.to_string()],
        None => groups.push(("cursor".into(), vec![cursor.to_string()])),
    }
    groups.sort_by(|a, b| a.0.cmp(&b.0));
    let pairs: Vec<(String, String)> = groups
        .into_iter()
        .flat_map(|(k, vs)| vs.into_iter().map(move |v| (k.clone(), v)))
        .collect();
    format!("{head}?{}", py::urlencode(&pairs))
}

/// Resultado de una página: los elementos y las cabeceras.
pub struct Page<T> {
    pub items: Vec<T>,
    pub link: String,
    pub hits: i64,
}

/// Lo que el paginador pide a la consulta: orden invertido o no, filtro de posición (`<` o `>`), offset y límite.
pub struct Fetch {
    pub reverse_order: bool,
    pub position: Option<(String, bool)>,
    pub offset: i64,
    pub limit: i64,
}

/// `apaginate_queryset`. `positions[i]` es `str()` del campo de orden del elemento `i`. `fetch` devuelve las filas
/// con su posición; `count` el total (solo se llama si hay más de una página).
pub async fn paginate<T, F, Fut, C, CFut, E>(
    base_url: &str,
    limit: Option<i64>,
    cursor: &Cursor,
    order_desc: bool,
    fetch: F,
    count: C,
) -> Result<Page<T>, E>
where
    F: FnOnce(Fetch) -> Fut,
    Fut: std::future::Future<Output = Result<Vec<(T, String)>, E>>,
    C: FnOnce() -> CFut,
    CFut: std::future::Future<Output = Result<i64, E>>,
{
    // `pagination.limit or PAGINATION_PER_PAGE`: 0 cuenta como falta.
    let limit = match limit {
        Some(l) if l != 0 => l,
        _ => 50,
    }
    .clamp(0, MAX_PAGE);
    let position = cursor.position.clone().map(|p| (p, cursor.reverse != order_desc));
    let results = fetch(Fetch {
        reverse_order: cursor.reverse,
        position,
        offset: cursor.offset,
        limit: limit + 1,
    })
    .await?;
    let (mut page, rest): (Vec<_>, Vec<_>) = {
        let mut it = results.into_iter();
        let page: Vec<_> = it.by_ref().take(limit as usize).collect();
        (page, it.collect())
    };
    let following = rest.last().map(|(_, p)| p.clone());
    let (has_next, has_previous, next_position, previous_position) = if cursor.reverse {
        page.reverse();
        let has_next = cursor.position.is_some() || cursor.offset > 0;
        let has_previous = following.is_some();
        (
            has_next,
            has_previous,
            if has_next { cursor.position.clone() } else { None },
            following,
        )
    } else {
        let has_next = following.is_some();
        let has_previous = cursor.position.is_some() || cursor.offset > 0;
        (
            has_next,
            has_previous,
            following,
            if has_previous { cursor.position.clone() } else { None },
        )
    };
    let positions: Vec<String> = page.iter().map(|(_, p)| p.clone()).collect();
    let next = has_next.then(|| {
        next_link(
            base_url,
            &positions,
            cursor,
            has_previous,
            limit,
            &next_position,
            &previous_position,
        )
    });
    let previous = has_previous.then(|| {
        previous_link(
            base_url,
            &positions,
            cursor,
            has_next,
            limit,
            &next_position,
            &previous_position,
        )
    });
    let hits = if has_next || has_previous {
        count().await?
    } else {
        page.len() as i64
    };
    let mut links = Vec::new();
    for (url, label) in [(previous, "previous"), (next, "next")] {
        match url {
            Some(url) => {
                let query = url.split_once('?').map_or("", |(_, q)| q);
                let c = py::parse_qsl(query, false)
                    .into_iter()
                    .find(|(k, _)| k == "cursor")
                    .map(|(_, v)| v)
                    .unwrap_or_default();
                links.push(format!(r#"<{url}>; rel="{label}"; results="true"; cursor="{c}""#));
            }
            None => links.push(format!(r#"<{base_url}>; rel="{label}"; results="false""#)),
        }
    }
    // `response["Link"] = {", ".join(links)}`: un set de Python de un elemento, enviado como su `str()`.
    let link = format!("{{{}}}", py::repr_str(&links.join(", ")));
    Ok(Page {
        items: page.into_iter().map(|(t, _)| t).collect(),
        link,
        hits,
    })
}

fn next_link(
    base_url: &str,
    page: &[String],
    cursor: &Cursor,
    has_previous: bool,
    limit: i64,
    next_position: &Option<String>,
    previous_position: &Option<String>,
) -> String {
    let mut compare = if !page.is_empty() && cursor.reverse && cursor.offset != 0 {
        page.last().cloned()
    } else {
        next_position.clone()
    };
    let mut offset = 0;
    let mut position = None;
    let mut unique = false;
    for p in page.iter().rev() {
        if Some(p) != compare.as_ref() {
            unique = true;
            position = Some(p.clone());
            break;
        }
        compare = Some(p.clone());
        offset += 1;
    }
    if !page.is_empty() && !unique {
        if !has_previous {
            offset = limit;
            position = None;
        } else if cursor.reverse {
            offset = 0;
            position = previous_position.clone();
        } else {
            offset = cursor.offset + limit;
            position = previous_position.clone();
        }
    }
    if page.is_empty() {
        position = next_position.clone();
    }
    replace_cursor(
        base_url,
        &Cursor {
            offset,
            reverse: false,
            position,
        }
        .encode(),
    )
}

fn previous_link(
    base_url: &str,
    page: &[String],
    cursor: &Cursor,
    has_next: bool,
    limit: i64,
    next_position: &Option<String>,
    previous_position: &Option<String>,
) -> String {
    let mut compare = if !page.is_empty() && !cursor.reverse && cursor.offset != 0 {
        page.first().cloned()
    } else {
        previous_position.clone()
    };
    let mut offset = 0;
    let mut position = None;
    let mut unique = false;
    for p in page {
        if Some(p) != compare.as_ref() {
            unique = true;
            position = Some(p.clone());
            break;
        }
        compare = Some(p.clone());
        offset += 1;
    }
    if !page.is_empty() && !unique {
        if !has_next {
            offset = limit;
            position = None;
        } else if cursor.reverse {
            offset = cursor.offset + limit;
            position = next_position.clone();
        } else {
            offset = 0;
            position = next_position.clone();
        }
    }
    if page.is_empty() {
        position = previous_position.clone();
    }
    replace_cursor(
        base_url,
        &Cursor {
            offset,
            reverse: true,
            position,
        }
        .encode(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_round_trip_matches_glitchtip() {
        // Cursor real de GlitchTip 6.2.6 (compat/diff/rest-glitchtip-6.2.6.json, «issues limit 2»).
        let c = Cursor {
            offset: 0,
            reverse: false,
            position: Some("2026-12-07 08:02:03.250934+00:00".into()),
        };
        assert_eq!(c.encode(), "cD0yMDI2LTEyLTA3KzA4JTNBMDIlM0EwMy4yNTA5MzQlMkIwMCUzQTAw");
        assert_eq!(Cursor::decode(Some(&c.encode())), Some(c));
        assert_eq!(Cursor::decode(Some("bz01MDAmcj0x")).unwrap().offset, 100);
        assert_eq!(Cursor::decode(Some("bz14")), None);
    }

    #[test]
    fn replace_cursor_sorts_and_quotes() {
        assert_eq!(
            replace_cursor("http://h/api/0/x/?sort=-last_seen&limit=2", "cD0y=="),
            "http://h/api/0/x/?cursor=cD0y%3D%3D&limit=2&sort=-last_seen"
        );
    }

    #[tokio::test]
    async fn first_page_links_like_glitchtip() {
        let rows: Vec<(u32, String)> = (0..3).map(|i| (i, format!("p{i}"))).collect();
        let page = paginate::<_, _, _, _, _, ()>(
            "http://h/api/0/x/?limit=2",
            Some(2),
            &Cursor::default(),
            true,
            |f| async move {
                assert_eq!((f.offset, f.limit, f.position), (0, 3, None));
                Ok(rows)
            },
            || async { Ok(7) },
        )
        .await
        .unwrap();
        assert_eq!(page.items, vec![0, 1]);
        assert_eq!(page.hits, 7);
        let next = Cursor {
            offset: 0,
            reverse: false,
            position: Some("p1".into()),
        }
        .encode();
        // En la URL va con `quote_plus` (`=` pasa a `%3D`); en el atributo `cursor="..."`, decodificado.
        let q = py::quote_plus(&next);
        assert_eq!(
            page.link,
            format!(
                "{{'<http://h/api/0/x/?limit=2>; rel=\"previous\"; results=\"false\", \
                 <http://h/api/0/x/?cursor={q}&limit=2>; rel=\"next\"; results=\"true\"; cursor=\"{next}\"'}}"
            )
        );
    }
}
