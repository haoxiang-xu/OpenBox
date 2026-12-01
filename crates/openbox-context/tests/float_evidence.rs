use openbox_context::trim;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
struct FloatCase {
    message: String,
    archive_id: String,
}

#[test]
fn float_evidence_matches_python_json_and_archive_identity() {
    let cases: Vec<FloatCase> =
        serde_json::from_str(include_str!("fixtures/m3-float-pages.json")).unwrap();
    assert_eq!(cases.len(), 256);
    for case in cases {
        let original: Value = serde_json::from_str(&case.message).unwrap();
        let source = [
            json!({"role":"user","content":"x".repeat(2000)}),
            original,
            json!({"role":"user","content":"latest"}),
        ];
        let result = trim(&source, 250, 0).unwrap();
        let archive = result.archive().unwrap();
        let reference = archive.source_id(1).unwrap();
        let page = archive.page(&reference, 0, 4096).unwrap();
        assert_eq!(page.text, case.message);
        assert_eq!(archive.id(), case.archive_id);
    }
}
