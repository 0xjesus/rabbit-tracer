//! El parser de User-Agent contra el de GlitchTip 6.2.6 (`user-agents` 2.2.0 sobre `ua-parser` 1.0.2 y las reglas
//! `ua-parser-builtins` 202603). `compat/diff/ua-glitchtip-6.2.6.json.gz` tiene 30,540 cadenas (las pruebas de
//! uap-core, las del corpus y casos a mano) con lo que GlitchTip obtuvo para cada una.

use std::io::Read;

use serde_json::Value;

#[test]
fn user_agent_parsing_matches_glitchtip() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../compat/diff/ua-glitchtip-6.2.6.json.gz"
    );
    let mut text = String::new();
    flate2::read::GzDecoder::new(std::fs::File::open(path).unwrap())
        .read_to_string(&mut text)
        .unwrap();
    let golden: Value = serde_json::from_str(&text).unwrap();
    let rows = golden["rows"].as_array().unwrap();
    // Con 30 mil User-Agent distintos la caché por defecto se vacía sin parar; el resultado es el mismo.
    rt_grouping::ua::set_max_compiled_rules(2048);
    let mut failures = Vec::new();
    for row in rows {
        let ua = row[0].as_str().unwrap();
        let got = rt_grouping::ua::parse(ua);
        let got = serde_json::json!([
            ua,
            got.browser_family,
            got.browser_version,
            got.os_family,
            got.os_version,
            got.device_family,
            got.device_brand,
            got.device_model
        ]);
        if &got != row {
            failures.push(format!("{ua:?}\n  rt:        {got}\n  GlitchTip: {row}"));
        }
    }
    let shown: Vec<_> = failures.iter().take(15).cloned().collect();
    assert!(
        failures.is_empty(),
        "{} de {} difieren:\n{}",
        failures.len(),
        rows.len(),
        shown.join("\n")
    );
}
