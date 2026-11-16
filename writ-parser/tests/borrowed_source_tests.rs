use writ_parser::{parse, parse_borrowed};

#[test]
fn owned_source_can_be_released_after_parsing_success_or_failure() {
    for text in ["pub fn handle() {}", "pub fn handle() { let x = ; }"] {
        let summary = {
            let source = text.to_owned();
            let (tree, errors) = parse_borrowed(&source);
            (
                tree.is_some(),
                errors.iter().map(|e| format!("{e:?}")).collect::<Vec<_>>(),
            )
        };
        if text.contains("let") {
            assert!(!summary.1.is_empty());
        } else {
            assert!(summary.0);
            assert!(summary.1.is_empty());
        }
    }
}

#[test]
fn borrowed_and_legacy_parsers_preserve_output_errors_and_top_level_validation() {
    for text in ["pub fn handle() {}", "pub fn broken(", "some_value"] {
        let legacy = parse(text);
        let owned = text.to_owned();
        let borrowed = parse_borrowed(&owned);
        assert_eq!(format!("{legacy:?}"), format!("{borrowed:?}"));
        if text == "some_value" {
            assert!(!borrowed.1.is_empty());
        }
    }
}
