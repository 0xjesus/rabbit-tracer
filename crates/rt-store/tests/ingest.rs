mod common;

use chrono::{Duration, Utc};
use common::{TestDb, at, event};
use rt_store::Outcome;

#[tokio::test]
async fn migrations_are_idempotent_and_partitions_cover_four_weeks() {
    let db = TestDb::new().await;
    db.store.migrate().await.unwrap();
    let created = db.store.ensure_partitions(Utc::now(), 4).await.unwrap();
    assert!(created.is_empty(), "la segunda vez no crea nada: {created:?}");
    let parts = db
        .scalar_i64("SELECT count(*) FROM pg_inherits WHERE inhparent = 'events'::regclass")
        .await;
    assert_eq!(parts, 5, "semana actual y 4 de adelanto");
    // Eventos migrados de semanas pasadas: se crean las particiones del rango, sin repetir las que ya están.
    let created = db
        .store
        .ensure_partitions_between(Utc::now() - Duration::weeks(10), Utc::now())
        .await
        .unwrap();
    assert_eq!(created.len(), 10, "las 10 semanas anteriores: {created:?}");
    let parts = db
        .scalar_i64("SELECT count(*) FROM pg_inherits WHERE inhparent = 'events'::regclass")
        .await;
    assert_eq!(parts, 15);
    db.drop().await;
}

#[tokio::test]
async fn events_with_same_hash_share_an_issue() {
    let db = TestDb::new().await;
    let (org, p) = db.seed().await;
    let batch = vec![
        event(org, p, 1, "a", at(1, 0)),
        event(org, p, 2, "a", at(1, 30)),
        event(org, p, 3, "b", at(2, 0)),
    ];
    let s = db.store.write_batch(&batch, &[]).await.unwrap();
    assert_eq!((s.stored, s.duplicates, s.issues_created), (3, 0, 2));
    assert_eq!(db.scalar_i64("SELECT count(*) FROM issues").await, 2);
    assert_eq!(db.scalar_i64("SELECT count FROM issues WHERE short_id = 1").await, 2);
    assert_eq!(db.scalar_i64("SELECT count FROM issues WHERE short_id = 2").await, 1);
    assert_eq!(
        db.scalar_i64("SELECT extract(epoch FROM last_seen - first_seen)::bigint FROM issues WHERE short_id = 1")
            .await,
        1800
    );
    // un lote posterior suma al mismo issue
    db.store
        .write_batch(&[event(org, p, 4, "a", at(3, 0))], &[])
        .await
        .unwrap();
    assert_eq!(db.scalar_i64("SELECT count FROM issues WHERE short_id = 1").await, 3);
    assert_eq!(db.scalar_i64("SELECT count(*) FROM events").await, 4);
    assert_eq!(db.scalar_i64("SELECT value FROM project_counters").await, 2);
    db.drop().await;
}

#[tokio::test]
async fn duplicate_event_ids_are_stored_once_per_project() {
    let db = TestDb::new().await;
    let (org, p) = db.seed().await;
    let p2 = db.store.create_project(org, "otro", "Otro", None).await.unwrap();
    let s = db
        .store
        .write_batch(&[event(org, p, 7, "a", at(1, 0)), event(org, p, 7, "a", at(1, 0))], &[])
        .await
        .unwrap();
    assert_eq!((s.stored, s.duplicates), (1, 1));
    let s = db
        .store
        .write_batch(
            &[event(org, p, 7, "a", at(1, 5)), event(org, p2, 7, "a", at(1, 5))],
            &[],
        )
        .await
        .unwrap();
    assert_eq!(
        (s.stored, s.duplicates),
        (1, 1),
        "el mismo event_id en otro proyecto sí se guarda"
    );
    assert_eq!(db.scalar_i64("SELECT sum(count)::bigint FROM issues").await, 2);
    db.drop().await;
}

#[tokio::test]
async fn resolved_issues_regress_like_glitchtip() {
    let db = TestDb::new().await;
    let (org, p) = db.seed().await;
    let with_release = |n, hash: &str, rel: Option<&str>| {
        let mut e = event(org, p, n, hash, at(1, 0));
        e.release = rel.map(Into::into);
        e
    };
    // a: resuelta sin release; b, c, d: resueltas en 1.0; e: ignorada
    let first: Vec<_> = ["a", "b", "c", "d", "e"]
        .iter()
        .enumerate()
        .map(|(i, h)| with_release(i as u128 + 1, h, Some("1.0")))
        .collect();
    db.store.write_batch(&first, &[]).await.unwrap();
    let c = db.store.pool().get().await.unwrap();
    c.batch_execute(
        "UPDATE issues SET status = 1 WHERE title IN ('Error: a', 'Error: b', 'Error: c', 'Error: d');
         UPDATE issues SET resolved_in_release_id = (SELECT id FROM releases WHERE version = '1.0')
          WHERE title IN ('Error: b', 'Error: c', 'Error: d');
         UPDATE issues SET status = 2 WHERE title = 'Error: e';",
    )
    .await
    .unwrap();
    let second = vec![
        with_release(11, "a", Some("1.0")), // resuelta sin release -> reabre
        with_release(12, "b", Some("1.0")), // mismo release -> sigue resuelta
        with_release(13, "c", None),        // sin release -> sigue resuelta
        with_release(14, "d", Some("0.9")), // otro release, aunque sea anterior -> reabre
        with_release(15, "e", Some("2.0")), // ignorada -> no cambia
    ];
    let s = db.store.write_batch(&second, &[]).await.unwrap();
    assert_eq!(s.regressed, 2);
    let rows = c
        .query(
            "SELECT title, status, resolved_in_release_id IS NULL, count FROM issues ORDER BY title",
            &[],
        )
        .await
        .unwrap();
    let got: Vec<(String, i16, bool, i64)> = rows.iter().map(|r| (r.get(0), r.get(1), r.get(2), r.get(3))).collect();
    assert_eq!(
        got,
        vec![
            ("Error: a".into(), 0, true, 2),
            ("Error: b".into(), 1, false, 2),
            ("Error: c".into(), 1, false, 2),
            ("Error: d".into(), 0, true, 2),
            ("Error: e".into(), 2, true, 2),
        ]
    );
    db.drop().await;
}

#[tokio::test]
async fn tags_stats_releases_and_environments() {
    let db = TestDb::new().await;
    let (org, p) = db.seed().await;
    let mut e1 = event(org, p, 1, "a", at(1, 10));
    e1.release = Some("1.0".into());
    let e2 = event(org, p, 2, "a", at(1, 50));
    let outcomes = [Outcome {
        project_id: p,
        hour: at(1, 0),
        category: "session",
        outcome: "accepted",
        reason: String::new(),
        count: 3,
    }];
    db.store.write_batch(&[e1, e2], &outcomes).await.unwrap();
    assert_eq!(
        db.scalar_i64("SELECT count FROM issue_tag_counts WHERE key = 'browser'")
            .await,
        2
    );
    assert_eq!(db.scalar_i64("SELECT count FROM issue_hourly").await, 2);
    assert_eq!(
        db.scalar_i64("SELECT count FROM stats_hourly WHERE category = 'error' AND outcome = 'accepted'")
            .await,
        2
    );
    assert_eq!(
        db.scalar_i64("SELECT count FROM stats_hourly WHERE category = 'session'")
            .await,
        3
    );
    assert_eq!(
        db.scalar_i64("SELECT count(*) FROM releases r JOIN release_projects rp ON rp.release_id = r.id")
            .await,
        1
    );
    assert_eq!(db.scalar_i64("SELECT count(*) FROM environment_projects").await, 1);
    assert_eq!(
        db.scalar_i64("SELECT count(*) FROM events WHERE release_id IS NOT NULL")
            .await,
        1
    );
    assert_eq!(
        db.scalar_i64("SELECT count(*) FROM issues WHERE first_release_id IS NOT NULL")
            .await,
        1
    );
    assert_eq!(
        db.scalar_i64("SELECT count(*) FROM projects WHERE first_event IS NOT NULL")
            .await,
        1
    );
    assert_eq!(
        db.scalar_i64("SELECT count(*) FROM issues WHERE search @@ to_tsquery('english', 'main')")
            .await,
        1
    );
    db.drop().await;
}

#[tokio::test]
async fn concurrent_batches_never_duplicate_issues() {
    let db = TestDb::new().await;
    let (org, p) = db.seed().await;
    let hashes: Vec<String> = (0..40).map(|i| format!("{i:x}")).collect();
    let mut tasks = Vec::new();
    for w in 0..4u128 {
        let store = db.store.clone();
        let mut batch: Vec<_> = hashes
            .iter()
            .enumerate()
            .map(|(i, h)| event(org, p, w * 1000 + i as u128, h, at(1, 0)))
            .collect();
        if w % 2 == 1 {
            batch.reverse();
        }
        tasks.push(tokio::spawn(async move { store.write_batch(&batch, &[]).await }));
    }
    for t in tasks {
        t.await.unwrap().unwrap();
    }
    assert_eq!(db.scalar_i64("SELECT count(*) FROM issues").await, 40);
    assert_eq!(db.scalar_i64("SELECT sum(count)::bigint FROM issues").await, 160);
    assert_eq!(db.scalar_i64("SELECT count(*) FROM events").await, 160);
    db.drop().await;
}

#[tokio::test]
async fn keys_resolve_to_projects() {
    let db = TestDb::new().await;
    let (org, p) = db.seed().await;
    let key = uuid::Uuid::from_u128(0x0123456789abcdef0123456789abcdef);
    db.store.create_key(p, key).await.unwrap();
    let keys = db.store.project_keys().await.unwrap();
    assert_eq!(keys.len(), 1);
    assert_eq!(
        (keys[0].public_key, keys[0].project_id, keys[0].organization_id),
        (key, p, org)
    );
    assert!(keys[0].is_active && keys[0].is_accepting_events && !keys[0].project_deleted);
    let _ = Duration::zero();
    db.drop().await;
}

#[tokio::test]
async fn user_reports_link_to_the_issue_of_their_event() {
    use rt_store::NewUserReport;
    let db = TestDb::new().await;
    let (org, p) = db.seed().await;
    db.store
        .write_batch(&[event(org, p, 1, "a", at(1, 0))], &[])
        .await
        .unwrap();
    let report = |id: Option<u128>, comments: &str| NewUserReport {
        project_id: p,
        event_id: id.map(uuid::Uuid::from_u128),
        name: "Persona".into(),
        email: "persona@example.com".into(),
        comments: comments.into(),
    };
    let saved = db
        .store
        .save_user_reports(&[
            report(Some(1), "falló"),
            report(Some(1), "repetido"),
            report(Some(99), "sin evento"),
            report(None, "suelto"),
        ])
        .await
        .unwrap();
    assert_eq!(saved, 3, "el repetido (mismo proyecto y event_id) se ignora");
    assert_eq!(
        db.scalar_i64("SELECT count(*) FROM user_reports WHERE issue_id IS NOT NULL")
            .await,
        1
    );
    assert_eq!(
        db.scalar_i64("SELECT count(*) FROM user_reports WHERE comments = 'falló'")
            .await,
        1
    );
    db.drop().await;
}
