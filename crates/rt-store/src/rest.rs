//! Consultas de la API REST (`/api/0/`). Cada fila sale como un objeto JSON (`to_jsonb` de la fila), y el servidor
//! le da la forma de los esquemas de GlitchTip. Los parámetros van como texto y cada consulta los convierte con
//! `$n::tipo` (las sentencias se preparan con todos los parámetros de tipo `text`).

use serde_json::Value;
use tokio_postgres::types::{ToSql, Type};

use crate::{Error, Store};

impl Store {
    /// Filas de `sql` como objetos JSON, en el orden de la consulta.
    pub async fn rows_json(&self, sql: &str, params: &[String]) -> Result<Vec<Value>, Error> {
        let c = self.pool().get().await?;
        let wrapped = format!("SELECT to_jsonb(t) FROM ({sql}) t");
        let stmt = c.prepare_typed(&wrapped, &vec![Type::TEXT; params.len()]).await?;
        let rows = c.query(&stmt, &args(params)).await?;
        Ok(rows.iter().map(|r| r.get::<_, Value>(0)).collect())
    }

    /// Primera fila de `sql`, o `None`.
    pub async fn row_json(&self, sql: &str, params: &[String]) -> Result<Option<Value>, Error> {
        Ok(self.rows_json(sql, params).await?.into_iter().next())
    }

    /// `count(*)` de las filas de `sql`.
    pub async fn count_rows(&self, sql: &str, params: &[String]) -> Result<i64, Error> {
        let c = self.pool().get().await?;
        let stmt = c
            .prepare_typed(
                &format!("SELECT count(*) FROM ({sql}) t"),
                &vec![Type::TEXT; params.len()],
            )
            .await?;
        let row = c.query_one(&stmt, &args(params)).await?;
        Ok(row.get(0))
    }

    /// Ejecuta una sentencia y devuelve las filas afectadas.
    pub async fn exec_text(&self, sql: &str, params: &[String]) -> Result<u64, Error> {
        let c = self.pool().get().await?;
        let stmt = c.prepare_typed(sql, &vec![Type::TEXT; params.len()]).await?;
        Ok(c.execute(&stmt, &args(params)).await?)
    }
}

fn args(params: &[String]) -> Vec<&(dyn ToSql + Sync)> {
    params.iter().map(|p| p as &(dyn ToSql + Sync)).collect()
}
