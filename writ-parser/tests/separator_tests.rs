//! Members are separated by commas. The last one before a closing brace may go
//! without, as in every other list.

fn parses(source: &'static str) -> bool {
    let (tree, errors) = writ_parser::parse(source);
    tree.is_some() && errors.is_empty()
}

#[test]
fn the_last_comma_can_be_left_out() {
    for source in [
        "extern component Health { current: int, max: int }",
        "extern component Health { current: int, max: int, }",
        "extern component Health { current: int }",
        "extern component Health { }",
        "entity Guard { name: string, use Health { current: 1, max: 2 } }",
        "entity Guard { use Health { current: 1, max: 2 }, name: string = \"A\" }",
        "entity Guard { use Health { current: 1, }, name: string, }",
        "struct Point { x: int, y: int }",
        "class Box { a: int, b: int, }",
    ] {
        assert!(parses(source), "{source}");
    }
}

#[test]
fn a_comma_between_members_is_needed() {
    for source in [
        "extern component Health { current: int max: int }",
        "entity Guard { name: string age: int }",
        "entity Guard { use Health { current: 1 } name: string }",
        "entity Guard { name: string fn go(self) {} }",
        "struct Point { x: int y: int }",
        "class Box { a: int b: int }",
    ] {
        assert!(!parses(source), "{source}");
    }
}

#[test]
fn a_component_can_be_used_without_values() {
    for source in [
        "entity Guard { use Health }",
        "entity Guard { use Health, }",
        "entity Guard { use Health, use Sprite, name: string }",
    ] {
        assert!(parses(source), "{source}");
    }
}

#[test]
fn hooks_and_methods_need_no_comma() {
    for source in [
        "class Box { a: int, on create { } on finalize { } b: int }",
        "class Box { on create { } }",
        "entity Guard { a: int, on create { } fn go(self) {} on destroy { } b: int }",
    ] {
        assert!(parses(source), "{source}");
    }
}
