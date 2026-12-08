//! Respaldo y restauración sin `pg_dump` (PLAN fase 5): un archivo con el `COPY` en texto de cada tabla, tomado en
//! una sola instantánea, que se restaura en una base vacía de la misma versión de esquema.
//!
//! Formato (el CLI lo comprime con gzip):
//! ```text
//! RTBACKUP 1 <versión de esquema> <eventos: primer received> <último received>
//! TABLE <nombre>
//! <líneas de COPY en texto>
//! \.
//! ...
//! END
//! ```
//! En el formato de texto de `COPY` la barra invertida va escapada, así que una línea `\.` solo puede ser el final.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, Write};

use bytes::Bytes;
use chrono::{DateTime, Utc};
use futures_util::{SinkExt, StreamExt, pin_mut};

use crate::{Error, MIGRATIONS, Store};

const MAGIC: &str = "RTBACKUP";
const FORMAT: u32 = 1;
const CHUNK: usize = 256 << 10;

fn io(e: std::io::Error) -> Error {
    Error::Backup(e.to_string())
}

pub fn schema_version() -> i32 {
    MIGRATIONS.last().map_or(0, |m| m.0)
}

/// Filas por tabla.
#[derive(Debug, Default)]
pub struct Report {
    pub tables: Vec<(String, u64)>,
}

impl std::fmt::Display for Report {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (t, n) in &self.tables {
            writeln!(f, "{t}: {n} filas")?;
        }
        write!(
            f,
            "total: {} tablas, {} filas",
            self.tables.len(),
            self.tables.iter().map(|t| t.1).sum::<u64>()
        )
    }
}

impl Store {
    /// Tablas de datos en orden de dependencias (las referenciadas primero), sin particiones ni `schema_migrations`.
    async fn tables_in_order(&self) -> Result<Vec<String>, Error> {
        let c = self.pool().get().await?;
        let tables: BTreeSet<String> = c
            .query(
                "SELECT c.relname::text FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
                 WHERE n.nspname = 'public' AND c.relkind IN ('r', 'p') AND NOT c.relispartition
                   AND c.relname <> 'schema_migrations'",
                &[],
            )
            .await?
            .iter()
            .map(|r| r.get(0))
            .collect();
        let mut deps: BTreeMap<String, BTreeSet<String>> =
            tables.iter().map(|t| (t.clone(), BTreeSet::new())).collect();
        for r in c
            .query(
                "SELECT cl.relname::text, ref.relname::text FROM pg_constraint k
                 JOIN pg_class cl ON cl.oid = k.conrelid JOIN pg_class ref ON ref.oid = k.confrelid
                 JOIN pg_namespace n ON n.oid = cl.relnamespace
                 WHERE k.contype = 'f' AND n.nspname = 'public' AND NOT cl.relispartition",
                &[],
            )
            .await?
        {
            let (t, d): (String, String) = (r.get(0), r.get(1));
            if t != d && tables.contains(&d) {
                deps.entry(t).or_default().insert(d);
            }
        }
        let mut out = Vec::new();
        while !deps.is_empty() {
            let ready: Vec<String> = deps
                .iter()
                .filter(|(_, d)| d.iter().all(|x| out.contains(x)))
                .map(|(t, _)| t.clone())
                .collect();
            if ready.is_empty() {
                return Err(Error::Backup(format!(
                    "dependencias circulares entre {:?}",
                    deps.keys().collect::<Vec<_>>()
                )));
            }
            for t in ready {
                deps.remove(&t);
                out.push(t);
            }
        }
        Ok(out)
    }

    /// Escribe el respaldo en `out` desde una instantánea consistente.
    pub async fn backup<W: Write>(&self, out: &mut W) -> Result<Report, Error> {
        let tables = self.tables_in_order().await?;
        let mut c = self.pool().get().await?;
        let tx = c
            .build_transaction()
            .isolation_level(tokio_postgres::IsolationLevel::RepeatableRead)
            .read_only(true)
            .start()
            .await?;
        let range = tx
            .query_one("SELECT min(received), max(received) FROM events", &[])
            .await?;
        let (from, to): (Option<DateTime<Utc>>, Option<DateTime<Utc>>) = (range.get(0), range.get(1));
        let stamp = |t: Option<DateTime<Utc>>| t.map_or("-".to_string(), |t| t.to_rfc3339());
        writeln!(
            out,
            "{MAGIC} {FORMAT} {} {} {}",
            schema_version(),
            stamp(from),
            stamp(to)
        )
        .map_err(io)?;
        let mut report = Report::default();
        for t in tables {
            writeln!(out, "TABLE {t}").map_err(io)?;
            let stream = tx.copy_out(&format!("COPY (SELECT * FROM \"{t}\") TO STDOUT")).await?;
            pin_mut!(stream);
            let mut rows = 0u64;
            while let Some(chunk) = stream.next().await {
                let chunk = chunk?;
                rows += chunk.iter().filter(|b| **b == b'\n').count() as u64;
                out.write_all(&chunk).map_err(io)?;
            }
            out.write_all(b"\\.\n").map_err(io)?;
            report.tables.push((t, rows));
        }
        out.write_all(b"END\n").map_err(io)?;
        tx.commit().await?;
        Ok(report)
    }

    /// Restaura un respaldo en esta base, que debe estar vacía (recién migrada). Todo o nada: una transacción.
    pub async fn restore<R: BufRead>(&self, input: &mut R) -> Result<Report, Error> {
        let mut line = Vec::new();
        input.read_until(b'\n', &mut line).map_err(io)?;
        let header = String::from_utf8_lossy(&line).trim_end().to_string();
        let parts: Vec<&str> = header.split(' ').collect();
        if parts.len() != 5 || parts[0] != MAGIC || parts[1] != FORMAT.to_string() {
            return Err(Error::Backup("no es un respaldo de rabbit-tracer".into()));
        }
        let version: i32 = parts[2].parse().map_err(|_| Error::Backup("versión ilegible".into()))?;
        if version != schema_version() {
            return Err(Error::Backup(format!(
                "el respaldo es del esquema {version} y este binario usa el {}; restaura con la misma versión",
                schema_version()
            )));
        }
        self.migrate().await?;
        let tables = self.tables_in_order().await?;
        {
            let c = self.pool().get().await?;
            for t in &tables {
                let any: bool = c
                    .query_one(&format!("SELECT EXISTS (SELECT 1 FROM \"{t}\")"), &[])
                    .await?
                    .get(0);
                if any {
                    return Err(Error::Backup(format!(
                        "la base destino no está vacía (la tabla {t} tiene filas)"
                    )));
                }
            }
        }
        let parse_time = |s: &str| DateTime::parse_from_rfc3339(s).ok().map(|t| t.with_timezone(&Utc));
        if let (Some(from), Some(to)) = (parse_time(parts[3]), parse_time(parts[4])) {
            self.ensure_partitions_between(from, to).await?;
        }
        let mut c = self.pool().get().await?;
        let tx = c.transaction().await?;
        let mut report = Report::default();
        loop {
            line.clear();
            if input.read_until(b'\n', &mut line).map_err(io)? == 0 {
                return Err(Error::Backup("el archivo termina antes de tiempo (falta END)".into()));
            }
            let text = String::from_utf8_lossy(&line).trim_end().to_string();
            if text == "END" {
                break;
            }
            let Some(table) = text.strip_prefix("TABLE ") else {
                return Err(Error::Backup(format!("se esperaba TABLE y llegó «{text}»")));
            };
            if !tables.iter().any(|t| t == table) {
                return Err(Error::Backup(format!("tabla desconocida en el respaldo: {table}")));
            }
            let sink = tx.copy_in(&format!("COPY \"{table}\" FROM STDIN")).await?;
            pin_mut!(sink);
            let (mut buf, mut rows) = (Vec::with_capacity(CHUNK), 0u64);
            loop {
                line.clear();
                if input.read_until(b'\n', &mut line).map_err(io)? == 0 {
                    return Err(Error::Backup(format!("la tabla {table} no termina")));
                }
                if line == b"\\.\n" {
                    break;
                }
                rows += 1;
                buf.extend_from_slice(&line);
                if buf.len() >= CHUNK {
                    sink.send(Bytes::from(std::mem::take(&mut buf))).await?;
                }
            }
            if !buf.is_empty() {
                sink.send(Bytes::from(buf)).await?;
            }
            sink.finish().await?;
            report.tables.push((table.to_string(), rows));
        }
        // Las secuencias de las columnas de identidad siguen después del máximo restaurado.
        for r in tx
            .query(
                "SELECT table_name::text, column_name::text FROM information_schema.columns
                 WHERE table_schema = 'public' AND (is_identity = 'YES' OR column_default LIKE 'nextval(%')",
                &[],
            )
            .await?
        {
            let (t, col): (String, String) = (r.get(0), r.get(1));
            if !tables.contains(&t) {
                continue;
            }
            tx.execute(
                &format!(
                    "SELECT setval(pg_get_serial_sequence('\"{t}\"', '{col}'), coalesce((SELECT max(\"{col}\") FROM \"{t}\"), 0) + 1, false)"
                ),
                &[],
            )
            .await?;
        }
        tx.commit().await?;
        Ok(report)
    }

    /// Huella de cada tabla (filas y md5 de los md5 de sus filas, ordenados), para comparar dos bases. Cada fila se
    /// reduce a 32 bytes antes de ordenar: la memoria no depende del tamaño de los eventos.
    pub async fn table_fingerprints(&self) -> Result<Vec<(String, i64, String)>, Error> {
        let tables = self.tables_in_order().await?;
        let c = self.pool().get().await?;
        let mut out = Vec::new();
        for t in tables {
            let r = c
                .query_one(
                    &format!(
                        "SELECT count(*), coalesce(md5(string_agg(x, '' ORDER BY x)), '')
                         FROM (SELECT md5(t::text) AS x FROM \"{t}\" t) s"
                    ),
                    &[],
                )
                .await?;
            out.push((t, r.get(0), r.get(1)));
        }
        Ok(out)
    }
}
