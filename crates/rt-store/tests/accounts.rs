mod common;

use common::TestDb;
use rt_store::{Scopes, TokenAuth};

#[test]
fn scopes_use_glitchtip_bit_order() {
    assert_eq!(Scopes::from_names(["project:read"]).unwrap().bits(), 1);
    assert_eq!(
        Scopes::from_names(["event:read", "org:read"]).unwrap().bits(),
        128 + 1024
    );
    assert_eq!(Scopes::ALL.bits(), 65535);
    assert_eq!(Scopes::from_bits(128 + 1024).names(), vec!["event:read", "org:read"]);
    assert!(Scopes::from_names(["org:integrations"]).is_err());
    let s = Scopes::from_names(["event:write"]).unwrap();
    assert!(s.any(&["event:read", "event:write", "event:admin"]));
    assert!(
        !s.any(&["event:read"]),
        "sin jerarquía: event:write no implica event:read"
    );
}

#[tokio::test]
async fn users_tokens_and_membership() {
    let db = TestDb::new().await;
    let (org, project) = db.seed().await;
    let s = &db.store;
    let user = s
        .create_user("Persona@Example.com", "Persona", Some("clave-larga-123"), true)
        .await
        .unwrap();
    assert!(
        s.create_user("persona@example.COM", "", None, false).await.is_err(),
        "el correo no distingue mayúsculas"
    );
    s.add_member(org, user, 3).await.unwrap();
    let token = s
        .create_token(
            user,
            "cli",
            Scopes::from_names(["event:read", "org:read"]).unwrap(),
            None,
        )
        .await
        .unwrap();
    assert_eq!(token.len(), 64);
    assert!(token.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
    let fixed = s
        .create_token(user, "fijo", Scopes::ALL, Some(&"b".repeat(64)))
        .await
        .unwrap();
    assert_eq!(fixed, "b".repeat(64));
    // PLAN 3.7: en la base solo queda el sha256 del token, nunca el valor.
    let stored = s
        .rows_json("SELECT to_jsonb(t)::text AS fila FROM api_tokens t", &[])
        .await
        .unwrap();
    assert_eq!(stored.len(), 2);
    for row in &stored {
        let fila = row["fila"].as_str().unwrap();
        assert!(
            !fila.contains(&token) && !fila.contains(&fixed),
            "token en claro en la base: {fila}"
        );
    }
    assert!(
        stored
            .iter()
            .any(|r| r["fila"].as_str().unwrap().contains(&rt_store::sha256_hex(&token)))
    );

    let auth = s.token_auth(&token).await.unwrap().unwrap();
    assert_eq!(
        auth,
        TokenAuth {
            user_id: user,
            scopes: Scopes::from_bits(128 + 1024)
        }
    );
    assert!(s.token_auth(&"0".repeat(64)).await.unwrap().is_none());
    s.set_user_active(user, false).await.unwrap();
    assert!(
        s.token_auth(&token).await.unwrap().is_none(),
        "usuario inactivo: el token no sirve"
    );
    s.set_user_active(user, true).await.unwrap();

    assert_eq!(s.user_organization_ids(user).await.unwrap(), vec![org]);
    let other = s.create_organization("otra", "Otra").await.unwrap();
    assert_eq!(s.user_organization_ids(user).await.unwrap(), vec![org]);
    assert!(s.check_password(user, "clave-larga-123").await.unwrap());
    assert!(!s.check_password(user, "otra").await.unwrap());
    let _ = (project, other);
    db.drop().await;
}
