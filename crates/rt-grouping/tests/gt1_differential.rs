//! Prueba diferencial del motor gt1 contra GlitchTip 6.2.6 (PLAN 6.2, criterio de la fase 1).
//!
//! `compat/diff/grouping-glitchtip-6.2.6.json` tiene, para cada evento de entrada (corpus de SDK, eventos de prueba
//! de GlitchTip y casos sintéticos), lo que GlitchTip guardó: título, culprit, nivel, tipo, metadata y hash, o `null`
//! si lo rechazó. Se regenera con `compat/diff/grouping_golden.py`.

use serde_json::Value;

#[test]
fn gt1_matches_glitchtip_on_every_case() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../compat/diff/grouping-glitchtip-6.2.6.json"
    );
    let golden: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let cases = golden["cases"].as_array().unwrap();
    let mut failures = Vec::new();
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let expected = &case["expected"];
        let normalized = rt_protocol::event::normalize(&case["input"]).ok();
        let tags = normalized.as_ref().map(rt_grouping::tags);
        let got = normalized.as_ref().map(rt_grouping::gt1);
        match (expected.is_null(), got) {
            (true, None) => {}
            (true, Some(g)) => failures.push(format!("{name}: GlitchTip lo rechazó y gt1 lo aceptó ({:?})", g.title)),
            (false, None) => failures.push(format!("{name}: gt1 lo rechazó y GlitchTip lo guardó")),
            (false, Some(g)) => {
                let checks = [
                    ("title", Value::from(g.title.clone()), expected["title"].clone()),
                    ("culprit", Value::from(g.culprit.clone()), expected["culprit"].clone()),
                    ("level", Value::from(g.level), expected["level"].clone()),
                    ("type", Value::from(g.event_type as u8), expected["type"].clone()),
                    ("hash", Value::from(g.hash.clone()), expected["hashes"][0].clone()),
                    ("metadata", g.metadata.clone(), expected["metadata"].clone()),
                    (
                        "tags",
                        Value::Object(tags.clone().unwrap_or_default()),
                        expected["tags"].clone(),
                    ),
                ];
                for (field, got, want) in checks {
                    if got != want {
                        failures.push(format!("{name}: {field} = {got}, GlitchTip = {want}"));
                    }
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} diferencias de {} casos:\n{}",
        failures.len(),
        cases.len(),
        failures.join("\n")
    );
}
