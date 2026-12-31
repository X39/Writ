//! `@name` finds a local variable before it asks for a singleton of that name.

mod common;

use common::compile;

/// Which names the lines of a dialogue ask for as a singleton.
fn singletons(dialogue: &str) -> Vec<String> {
    let source: &'static str = Box::leak(dialogue.to_string().into_boxed_str());
    let (cst, errors) = writ_parser::parse(source);
    assert!(errors.is_empty(), "{errors:?}");
    let (ast, errors) = writ_compiler::lower(cst.unwrap());
    assert!(errors.is_empty(), "{errors:?}");
    let writ_compiler::ast::decl::AstDecl::Fn(function) = &ast.items[0] else {
        panic!("a dialogue becomes a function");
    };
    let first = function.body.iter().filter_map(|line| match line {
        writ_compiler::ast::stmt::AstStmt::Let { name, .. } => name.strip_prefix('_'),
        _ => None,
    });
    first.map(str::to_string).collect()
}

#[test]
fn a_local_variable_can_speak() {
    let source = "
        pub dlg talk(who: Entity) {
            $ let guide = who;
            @guide Hello.
            $ choice {
                \"Yes\" { @guide Good. }
            }
            @guide
            One more line.
        }
    ";
    compile(&[source]).unwrap();
    assert!(singletons(source).is_empty());
}

#[test]
fn a_local_variable_of_a_block_of_code_can_speak() {
    let source = "dlg talk(who: Entity) { $ { let guide = who; } @guide Hello. }";
    assert!(singletons(source).is_empty());
}

#[test]
fn a_local_variable_speaks_only_after_it_is_made() {
    let source = "dlg talk(who: Entity) { @Guide Hello. $ let Guide = who; @Guide Bye. }";
    assert_eq!(singletons(source), ["guide"]);
}

#[test]
fn a_local_variable_ends_with_its_block() {
    let source = "
        dlg talk(who: Entity, met: bool) {
            $ if met { $ let Guide = who; @Guide Again. } else { @Guide Hello. }
        }
    ";
    assert_eq!(singletons(source), ["guide"]);
    let source = "
        dlg talk(who: Entity) {
            $ choice {
                \"Yes\" { $ let Guide = who; @Guide Good. }
                \"No\" { @Guide Bad. }
            }
        }
    ";
    assert_eq!(singletons(source), ["guide"]);
}

#[test]
fn what_a_pattern_binds_can_speak() {
    let source = "
        enum Visitor { Known(who: Entity), Unknown }
        pub dlg talk(visitor: Visitor, other: Entity) {
            $ match visitor {
                Visitor::Known(friend) => { @friend Hello again. }
                Visitor::Unknown => { @other Who are you? }
            }
        }
    ";
    compile(&[source]).unwrap();
}
