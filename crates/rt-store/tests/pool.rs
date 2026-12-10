mod common;

use std::time::Duration;

use common::{TestDb, at, event};

/// Conexiones de clientes a la base de la prueba (sin los procesos de autovacuum, que también la visitan).
const OPEN: &str = "SELECT count(*) FROM pg_stat_activity WHERE datname = $1 AND backend_type = 'client backend'";
const CLOSE: &str = "SELECT count(pg_terminate_backend(pid)) FROM pg_stat_activity
                     WHERE datname = $1 AND backend_type = 'client backend'";

/// Espera a que Postgres vea `want` procesos conectados a la base de la prueba.
async fn wait_for_backends(db: &TestDb, want: i64) -> i64 {
    let mut open = -1;
    for _ in 0..50 {
        open = db.backends(OPEN).await;
        if open == want {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    open
}

/// Abre `n` conexiones a la vez y las devuelve al pool.
async fn use_at_once(db: &TestDb, n: usize) {
    let mut held = Vec::new();
    for _ in 0..n {
        held.push(db.store.pool().get().await.unwrap());
    }
}

#[tokio::test]
async fn unused_connections_are_closed_and_opened_again_on_demand() {
    let db = TestDb::new().await;
    let (org, p) = db.seed().await;
    use_at_once(&db, 3).await;
    assert_eq!(db.store.pool().status().size, 3);
    assert_eq!(wait_for_backends(&db, 3).await, 3);
    // Nada lleva una hora sin uso: no se cierra ninguna.
    assert_eq!(db.store.close_idle(Duration::from_secs(3600)), 0);
    assert_eq!(db.store.pool().status().size, 3);
    // Sale primero la última devuelta: tras varias consultas seguidas, las otras dos siguen sin uso.
    tokio::time::sleep(Duration::from_millis(300)).await;
    for _ in 0..5 {
        db.scalar_i64("SELECT 1::bigint").await;
    }
    assert_eq!(db.store.close_idle(Duration::from_millis(250)), 2);
    assert_eq!(
        wait_for_backends(&db, 1).await,
        1,
        "Postgres conserva procesos de conexiones cerradas"
    );
    // Con todas cerradas, la siguiente operación abre una y guarda como siempre.
    assert_eq!(db.store.close_idle(Duration::ZERO), 1);
    assert_eq!(db.store.pool().status().size, 0);
    assert_eq!(wait_for_backends(&db, 0).await, 0);
    let s = db
        .store
        .write_batch(&[event(org, p, 1, "a", at(1, 0))], &[])
        .await
        .unwrap();
    assert_eq!(s.stored, 1);
    assert_eq!(db.scalar_i64("SELECT count(*) FROM events").await, 1);
    assert_eq!(db.store.pool().status().size, 1);
    // Un pico vuelve a abrir las que hagan falta.
    use_at_once(&db, 4).await;
    assert_eq!(db.store.pool().status().size, 4);
    db.drop().await;
}

#[tokio::test]
async fn the_pool_recovers_after_postgres_closes_its_connections() {
    let db = TestDb::new().await;
    let (org, p) = db.seed().await;
    db.store
        .write_batch(&[event(org, p, 1, "a", at(1, 0))], &[])
        .await
        .unwrap();
    use_at_once(&db, 3).await;
    // Lo que le pasa al pool cuando Postgres se reinicia: todas sus conexiones mueren del lado del servidor.
    assert_eq!(db.backends(CLOSE).await, 3);
    assert_eq!(wait_for_backends(&db, 0).await, 0);
    // Sin reiniciar nada, el pool descarta las conexiones muertas y vuelve a guardar (el procesador reintenta igual).
    let mut saved = None;
    for _ in 0..20 {
        match db.store.write_batch(&[event(org, p, 2, "b", at(2, 0))], &[]).await {
            Ok(s) => {
                saved = Some(s.stored);
                break;
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
        }
    }
    assert_eq!(saved, Some(1), "el pool no se recuperó");
    assert_eq!(db.scalar_i64("SELECT count(*) FROM events").await, 2);
    assert_eq!(db.scalar_i64("SELECT count(*) FROM issues").await, 2);
    db.drop().await;
}
