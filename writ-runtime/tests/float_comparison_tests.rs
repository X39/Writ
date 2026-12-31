use writ_runtime::{NullHost, RuntimeBuilder, Value};

/// Compare two floats with every operator, in a program written in Writ.
fn compare(a: f64, b: f64) -> [bool; 6] {
    let source = "
        pub fn less(a: float, b: float) -> bool { a < b }
        pub fn more(a: float, b: float) -> bool { a > b }
        pub fn at_most(a: float, b: float) -> bool { a <= b }
        pub fn at_least(a: float, b: float) -> bool { a >= b }
        pub fn same(a: float, b: float) -> bool { a == b }
        pub fn other(a: float, b: float) -> bool { a != b }
    ";
    let bytes = writ_compiler::compile_source(source).unwrap();
    let module = writ_module::Module::from_bytes(&bytes).unwrap();
    let mut runtime = RuntimeBuilder::new(module)
        .with_host(NullHost::default())
        .build()
        .unwrap();
    ["less", "more", "at_most", "at_least", "same", "other"].map(|name| {
        let method = runtime.find_method(name).unwrap();
        let args = vec![Value::Float(a), Value::Float(b)];
        match runtime.call_sync(method, args) {
            Ok(Value::Bool(answer)) => answer,
            other => panic!("{name}({a}, {b}) gave {other:?}"),
        }
    })
}

#[test]
fn floats_are_compared_as_floats() {
    assert_eq!(compare(1.25, 1.5), [true, false, true, false, false, true]);
    assert_eq!(compare(1.5, 1.25), [false, true, false, true, false, true]);
    assert_eq!(
        compare(-1.5, -1.25),
        [true, false, true, false, false, true]
    );
    assert_eq!(compare(1.5, 1.5), [false, false, true, true, true, false]);
    assert_eq!(compare(0.0, -0.0), [false, false, true, true, true, false]);
}

#[test]
fn nothing_is_less_or_more_than_not_a_number() {
    let answers = [false, false, false, false, false, true];
    assert_eq!(compare(f64::NAN, 1.0), answers);
    assert_eq!(compare(1.0, f64::NAN), answers);
    assert_eq!(compare(f64::NAN, f64::NAN), answers);
}
