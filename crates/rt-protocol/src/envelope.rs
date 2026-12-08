//! Descompresión con tope y framing tolerante del envelope (D-08).
//!
//! Comportamiento de `gt-envelope` (glitchtip-rust 0.12, MIT; ver NOTICE.md) tal como lo usa la vista de envelope de
//! GlitchTip 6.2.6: el tope descomprimido se aplica mientras se lee, la cabecera debe ser JSON, y un ítem con cabecera
//! ilegible corta el framing conservando los ítems anteriores. Con una diferencia (divergencia 1 de PLAN 3.13): el
//! framing nunca depende del tipo del ítem, así que un tipo desconocido se entrega y el llamador lo salta.

use std::io::{self, BufRead, BufReader, Read};

/// Por defecto, `GLITCHTIP_MAX_UNZIPPED_PAYLOAD_SIZE` (5 MiB).
pub const DEFAULT_MAX_UNZIPPED: u64 = 5 * 1024 * 1024;
/// Tope de ítems por envelope.
pub const DEFAULT_MAX_ITEMS: usize = 1_000;
/// Tope de una línea de cabecera (del envelope o de un ítem).
pub const MAX_HEADER_LINE: u64 = 1 << 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrameError {
    /// 400 `{"detail": "Invalid envelope header"}`.
    Malformed(&'static str),
    /// Cuerpo comprimido roto o truncado: también 400.
    Truncated,
    /// 413: el cuerpo descomprimido supera el tope.
    TooBig,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub item_type: Option<String>,
    /// Cabecera cruda del ítem (JSON), sin el salto de línea.
    pub header: Vec<u8>,
    pub payload: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Envelope {
    /// Cabecera cruda (JSON), sin el salto de línea.
    pub header: Vec<u8>,
    pub items: Vec<Item>,
}

/// Error que marca que se pasó el tope, para distinguirlo de un flujo roto.
#[derive(Debug)]
struct TooBigMarker;

impl std::fmt::Display for TooBigMarker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("decompressed body exceeds the cap")
    }
}

impl std::error::Error for TooBigMarker {}

impl From<io::Error> for FrameError {
    fn from(e: io::Error) -> Self {
        if e.get_ref().is_some_and(|inner| inner.is::<TooBigMarker>()) {
            FrameError::TooBig
        } else {
            FrameError::Truncated
        }
    }
}

/// Corta en cuanto el flujo descomprimido pasa de `remaining` bytes (el tope es inclusivo).
struct LimitReader<R> {
    inner: R,
    remaining: u64,
}

impl<R: Read> Read for LimitReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        if n as u64 > self.remaining {
            return Err(io::Error::other(TooBigMarker));
        }
        self.remaining -= n as u64;
        Ok(n)
    }
}

/// Cabecera zlib: método 8 y el par de bytes múltiplo de 31.
fn looks_like_zlib(body: &[u8]) -> bool {
    matches!(body, [b0, b1, ..] if b0 & 0x0f == 8 && ((u16::from(*b0) << 8) | u16::from(*b1)) % 31 == 0)
}

type Reader<'a> = BufReader<LimitReader<Box<dyn Read + 'a>>>;

fn reader<'a>(encoding: Option<&str>, body: &'a [u8], max: u64) -> Result<Reader<'a>, FrameError> {
    let inner: Box<dyn Read + 'a> = match encoding.map(str::to_ascii_lowercase).as_deref() {
        Some("gzip") => Box::new(flate2::read::GzDecoder::new(body)),
        Some("deflate") if looks_like_zlib(body) => Box::new(flate2::read::ZlibDecoder::new(body)),
        Some("deflate") => Box::new(flate2::read::DeflateDecoder::new(body)),
        Some("br") => Box::new(brotli::Decompressor::new(body, 8192)),
        Some("zstd") => {
            // El decodificador reserva la ventana que declara el frame antes de producir nada: se acota al tope.
            let mut d = zstd::Decoder::new(body).map_err(|_| FrameError::Truncated)?;
            let window_log = (u64::BITS - max.max(1).leading_zeros()).clamp(10, 31);
            d.window_log_max(window_log).map_err(|_| FrameError::Truncated)?;
            Box::new(d)
        }
        _ => Box::new(body),
    };
    Ok(BufReader::new(LimitReader { inner, remaining: max }))
}

/// Lee una línea de a lo más `cap` bytes, sin el `\n`. Devuelve los bytes leídos; 0 es fin limpio.
fn read_line_capped<R: BufRead>(r: &mut R, buf: &mut Vec<u8>, cap: u64) -> Result<usize, FrameError> {
    buf.clear();
    let n = r.by_ref().take(cap).read_until(b'\n', buf)?;
    if buf.last() == Some(&b'\n') {
        buf.pop();
    } else if n as u64 == cap {
        return Err(FrameError::Malformed("header line exceeds cap"));
    }
    Ok(n)
}

/// Descomprime según `Content-Encoding` (gzip, deflate con o sin envoltura zlib, br, zstd), con tope aplicado mientras
/// se lee. Cualquier otro valor, o ninguno, deja el cuerpo como está (también con tope).
pub fn decompress(encoding: Option<&str>, body: &[u8], max: u64) -> Result<Vec<u8>, FrameError> {
    let mut out = Vec::new();
    reader(encoding, body, max)?.read_to_end(&mut out)?;
    Ok(out)
}

/// Descomprime y separa el envelope en cabecera e ítems.
pub fn parse(encoding: Option<&str>, body: &[u8], max: u64, max_items: usize) -> Result<Envelope, FrameError> {
    let mut r = reader(encoding, body, max)?;
    let mut header = Vec::new();
    if read_line_capped(&mut r, &mut header, MAX_HEADER_LINE)? == 0 {
        return Err(FrameError::Malformed("empty request body"));
    }
    if serde_json::from_slice::<serde_json::Value>(&header).is_err() {
        return Err(FrameError::Malformed("invalid envelope header"));
    }
    let mut items = Vec::new();
    let mut line = Vec::new();
    loop {
        match read_line_capped(&mut r, &mut line, MAX_HEADER_LINE) {
            Ok(0) | Err(FrameError::Malformed(_)) => break,
            Ok(_) => {}
            Err(e) => return Err(e),
        }
        let Ok(item_header) = serde_json::from_slice::<serde_json::Value>(&line) else {
            break;
        };
        let item_type = item_header
            .get("type")
            .and_then(|t| t.as_str())
            .filter(|t| !t.is_empty())
            .map(str::to_owned);
        let length = match item_header.get("length") {
            None => None,
            Some(v) => Some(v.as_u64().ok_or(FrameError::Malformed("invalid item length"))?),
        };
        let mut payload = Vec::new();
        match length {
            Some(n) => {
                // Nunca se reserva memoria por el largo declarado: se lee lo que llega.
                r.by_ref().take(n).read_to_end(&mut payload)?;
                if (payload.len() as u64) < n {
                    break;
                }
                if r.fill_buf()?.first() == Some(&b'\n') {
                    r.consume(1);
                }
            }
            None => {
                if r.read_until(b'\n', &mut payload)? == 0 {
                    break;
                }
                if payload.last() == Some(&b'\n') {
                    payload.pop();
                }
            }
        }
        if items.len() >= max_items {
            return Err(FrameError::Malformed("too many envelope items"));
        }
        items.push(Item {
            item_type,
            header: std::mem::take(&mut line),
            payload,
        });
    }
    Ok(Envelope { header, items })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const EV: &[u8] = br#"{"event_id":"0123456789abcdef0123456789abcdef","message":"hola"}"#;

    fn plain(body: &[u8]) -> Result<Envelope, FrameError> {
        parse(None, body, DEFAULT_MAX_UNZIPPED, DEFAULT_MAX_ITEMS)
    }

    fn gzip(b: &[u8]) -> Vec<u8> {
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        e.write_all(b).unwrap();
        e.finish().unwrap()
    }

    #[test]
    fn newline_and_length_delimited_items() {
        let mut body = b"{\"event_id\":\"x\"}\n{\"type\":\"event\"}\n".to_vec();
        body.extend_from_slice(EV);
        body.extend_from_slice(b"\n{\"type\":\"attachment\",\"length\":5}\na\nb\x00c\n{\"type\":\"session\"}\n{}");
        let env = plain(&body).unwrap();
        assert_eq!(env.header, b"{\"event_id\":\"x\"}");
        let types: Vec<_> = env.items.iter().map(|i| i.item_type.clone().unwrap()).collect();
        assert_eq!(types, ["event", "attachment", "session"]);
        assert_eq!(env.items[0].payload, EV);
        assert_eq!(env.items[1].payload, b"a\nb\x00c");
        assert_eq!(env.items[2].payload, b"{}");
    }

    #[test]
    fn header_errors_are_malformed() {
        assert_eq!(plain(b""), Err(FrameError::Malformed("empty request body")));
        assert_eq!(
            plain(b"not json\n"),
            Err(FrameError::Malformed("invalid envelope header"))
        );
        assert_eq!(
            plain(b"{\"event_id\": not json\ngarbage\n"),
            Err(FrameError::Malformed("invalid envelope header"))
        );
        let long = vec![b' '; MAX_HEADER_LINE as usize + 10];
        assert_eq!(plain(&long), Err(FrameError::Malformed("header line exceeds cap")));
    }

    #[test]
    fn header_only_is_fine() {
        assert_eq!(plain(b"{}").unwrap().items.len(), 0);
        assert_eq!(plain(b"{}\n").unwrap().items.len(), 0);
    }

    #[test]
    fn unreadable_item_header_stops_framing_keeping_previous_items() {
        let body = b"{}\n{\"type\":\"event\"}\n{}\nnot json\n{\"type\":\"event\"}\n{}\n";
        assert_eq!(plain(body).unwrap().items.len(), 1);
    }

    #[test]
    fn unknown_item_type_does_not_stop_framing() {
        let body = b"{}\n{\"type\":\"quantum_report\"}\n{\"x\":1}\n{\"type\":\"event\"}\n{}\n";
        let env = plain(body).unwrap();
        assert_eq!(env.items.len(), 2);
        assert_eq!(env.items[1].item_type.as_deref(), Some("event"));
    }

    #[test]
    fn invalid_length_values_are_malformed() {
        for len in ["-5", "13.0", "\"13\"", "null", "18446744073709551616"] {
            let body = format!("{{}}\n{{\"type\":\"event\",\"length\":{len}}}\n{{}}\n");
            assert_eq!(
                plain(body.as_bytes()),
                Err(FrameError::Malformed("invalid item length")),
                "{len}"
            );
        }
    }

    #[test]
    fn short_length_payload_drops_the_item() {
        let body = b"{}\n{\"type\":\"event\"}\n{}\n{\"type\":\"event\",\"length\":999999}\n{}\n";
        assert_eq!(plain(body).unwrap().items.len(), 1);
    }

    #[test]
    fn length_payload_without_trailing_newline_does_not_eat_next_header() {
        let body = b"{}\n{\"type\":\"a\",\"length\":2}\nxy{\"type\":\"b\"}\n{}\n";
        let env = plain(body).unwrap();
        assert_eq!(env.items.len(), 2);
        assert_eq!(env.items[1].item_type.as_deref(), Some("b"));
    }

    #[test]
    fn item_header_without_payload_at_eof_is_dropped() {
        assert_eq!(plain(b"{}\n{\"type\":\"event\"}\n").unwrap().items.len(), 0);
    }

    #[test]
    fn too_many_items_is_malformed() {
        let mut body = b"{}\n".to_vec();
        for _ in 0..3 {
            body.extend_from_slice(b"{\"type\":\"session\"}\n{}\n");
        }
        assert_eq!(
            parse(None, &body, DEFAULT_MAX_UNZIPPED, 2),
            Err(FrameError::Malformed("too many envelope items"))
        );
        assert_eq!(parse(None, &body, DEFAULT_MAX_UNZIPPED, 3).unwrap().items.len(), 3);
    }

    #[test]
    fn all_encodings_decode() {
        let raw = b"{}\n{\"type\":\"event\"}\n{\"message\":\"comprimido\"}\n".to_vec();
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        z.write_all(&raw).unwrap();
        let zlib = z.finish().unwrap();
        let mut d = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        d.write_all(&raw).unwrap();
        let deflate = d.finish().unwrap();
        let mut br = Vec::new();
        brotli::BrotliCompress(&mut &raw[..], &mut br, &Default::default()).unwrap();
        let zst = zstd::encode_all(&raw[..], 3).unwrap();
        for (enc, body) in [
            ("gzip", gzip(&raw)),
            ("GZIP", gzip(&raw)),
            ("deflate", zlib),
            ("deflate", deflate),
            ("br", br),
            ("zstd", zst),
        ] {
            let env = parse(Some(enc), &body, DEFAULT_MAX_UNZIPPED, DEFAULT_MAX_ITEMS).unwrap();
            assert_eq!(env.items[0].payload, b"{\"message\":\"comprimido\"}", "{enc}");
        }
        // Codificación desconocida o identity: el cuerpo se toma tal cual.
        for enc in ["identity", "x-raro"] {
            assert_eq!(
                parse(Some(enc), &raw, DEFAULT_MAX_UNZIPPED, DEFAULT_MAX_ITEMS)
                    .unwrap()
                    .items
                    .len(),
                1
            );
        }
    }

    #[test]
    fn gzip_without_header_and_broken_streams() {
        // Sin Content-Encoding no se olfatea la magia: es basura y la cabecera no es JSON.
        let raw = b"{}\n{\"type\":\"event\"}\n{}\n";
        assert!(matches!(plain(&gzip(raw)), Err(FrameError::Malformed(_))));
        assert_eq!(
            parse(Some("gzip"), b"not gzip at all", DEFAULT_MAX_UNZIPPED, 10),
            Err(FrameError::Truncated)
        );
        let mut cut = gzip(raw);
        cut.truncate(cut.len() - 6);
        assert_eq!(
            parse(Some("gzip"), &cut, DEFAULT_MAX_UNZIPPED, 10),
            Err(FrameError::Truncated)
        );
    }

    #[test]
    fn size_cap_is_inclusive_and_applies_while_decompressing() {
        let body = b"{}\n{\"type\":\"event\"}\n{}\n";
        let n = body.len() as u64;
        assert!(parse(None, body, n, 10).is_ok());
        assert_eq!(parse(None, body, n - 1, 10), Err(FrameError::TooBig));
        // Bomba: 64 MiB de ceros comprimidos en unos KB, con tope de 1 MiB.
        let bomb = gzip(&vec![0u8; 64 << 20]);
        assert!(bomb.len() < 200_000);
        assert_eq!(decompress(Some("gzip"), &bomb, 1 << 20), Err(FrameError::TooBig));
        let zbomb = zstd::encode_all(&vec![0u8; 64 << 20][..], 3).unwrap();
        assert_eq!(decompress(Some("zstd"), &zbomb, 1 << 20), Err(FrameError::TooBig));
    }

    #[test]
    fn decompress_returns_whole_body() {
        assert_eq!(decompress(Some("gzip"), &gzip(EV), 1 << 20).unwrap(), EV);
        assert_eq!(decompress(None, EV, 1 << 20).unwrap(), EV);
        assert_eq!(decompress(None, EV, 3), Err(FrameError::TooBig));
    }
}
