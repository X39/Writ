//! Every block has its own names (spec 1.22).

mod common;

use writ_runtime::Value;

#[test]
fn the_names_of_a_block_end_with_it() {
    let blocks = [
        "while true { let x = \"a\"; break; }",
        "atomic { let x = \"a\"; }",
    ];
    for block in blocks {
        let program = format!("pub fn main() -> int {{ let x = 1; {block} x + 1 }}");
        assert_eq!(common::run(&[&program], "main"), Value::Int(2), "{block}");
        let program = format!("pub fn main() {{ {block} let y = x; }}");
        let errors = common::compile(&[&program]).expect_err(block);
        assert_eq!(errors.len(), 1, "{block}: {errors:?}");
        assert!(errors[0].contains("undefined variable `x`"), "{errors:?}");
    }
}
