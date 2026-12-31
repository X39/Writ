//! Integration tests for the type checker (Phase 23).

use writ_compiler::ast::Ast;
use writ_compiler::check::ir::{TypedAst, TypedDecl, TypedExpr, TypedStmt};
use writ_compiler::check::ty::{Ty, TyKind};
use writ_compiler::check::typecheck;
use writ_compiler::lower::lower;
use writ_compiler::resolve;
use writ_diagnostics::{Diagnostic, FileId, Severity};

// =========================================================
// Test helpers
// =========================================================

/// Parse, lower, resolve, and typecheck a single source string.
fn typecheck_src(src: &'static str) -> (TypedAst, Vec<Diagnostic>) {
    typecheck_src_with_libraries(src, &[])
}

fn typecheck_src_with_libraries(
    src: &'static str,
    libraries: &[&writ_module::Module],
) -> (TypedAst, Vec<Diagnostic>) {
    let (items, parse_errors) = writ_parser::parse(src);
    let items = items.expect("parse returned None");
    let error_msgs: Vec<String> = parse_errors.iter().map(|e| format!("{e:?}")).collect();
    assert!(error_msgs.is_empty(), "parse errors: {:?}", error_msgs);
    let (ast, lower_errors) = lower(items);
    assert!(
        lower_errors.is_empty(),
        "lowering errors: {:?}",
        lower_errors
    );

    let file_id = FileId(0);
    let asts: Vec<(FileId, &Ast)> = vec![(file_id, &ast)];
    let file_paths: Vec<(FileId, &str)> = vec![(file_id, "src/test.writ")];
    let (resolved, resolve_diags) = resolve::resolve(&asts, &file_paths, libraries);

    let resolve_errors: Vec<&Diagnostic> = resolve_diags
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .collect();
    assert!(
        resolve_errors.is_empty(),
        "resolve errors: {:?}",
        resolve_errors
    );

    let (typed_ast, _interner, _type_env, type_diags) = typecheck(resolved, &asts, libraries);
    (typed_ast, type_diags)
}

/// Check if any diagnostic has a specific error code.
fn has_error(diags: &[Diagnostic], code: &str) -> bool {
    diags
        .iter()
        .any(|d| d.code == code && d.severity == Severity::Error)
}

/// Check that no errors exist.
fn has_no_errors(diags: &[Diagnostic]) -> bool {
    !diags.iter().any(|d| d.severity == Severity::Error)
}

/// Count diagnostics with a specific code.
fn count_errors(diags: &[Diagnostic], code: &str) -> usize {
    diags.iter().filter(|d| d.code == code).count()
}

// =========================================================
// TyInterner unit tests
// =========================================================

#[test]
fn interner_dedup() {
    let mut interner = writ_compiler::check::ty::TyInterner::new();
    let a = interner.int();
    let b = interner.int();
    assert_eq!(a, b, "interning same TyKind twice must return same Ty");
}

#[test]
fn interner_convenience_constructors() {
    let mut interner = writ_compiler::check::ty::TyInterner::new();
    let int = interner.int();
    let float = interner.float();
    let bool_ty = interner.bool_ty();
    let string_ty = interner.string_ty();
    let void = interner.void();
    let error = interner.error();

    assert!(matches!(interner.kind(int), TyKind::Int));
    assert!(matches!(interner.kind(float), TyKind::Float));
    assert!(matches!(interner.kind(bool_ty), TyKind::Bool));
    assert!(matches!(interner.kind(string_ty), TyKind::String));
    assert!(matches!(interner.kind(void), TyKind::Void));
    assert!(matches!(interner.kind(error), TyKind::Error));
}

#[test]
fn interner_structural_dedup_complex() {
    let mut interner = writ_compiler::check::ty::TyInterner::new();
    let int = interner.int();
    let arr1 = interner.array(int);
    let arr2 = interner.array(int);
    assert_eq!(arr1, arr2, "Array<int> should deduplicate");
}

// =========================================================
// UnifyCtx unit tests
// =========================================================

#[test]
fn unify_new_var_and_resolve() {
    let mut interner = writ_compiler::check::ty::TyInterner::new();
    let mut unify = writ_compiler::check::unify::UnifyCtx::new();

    let var = unify.new_var();
    assert!(unify.resolve(var).is_none());

    let int_ty = interner.int();
    let infer_ty = interner.intern(TyKind::Infer(var));
    unify.unify(infer_ty, int_ty, &mut interner).unwrap();

    let resolved = unify.resolve(var);
    assert_eq!(resolved, Some(int_ty));
}

// =========================================================
// Literal type tests (TYPE-01)
// =========================================================

#[test]
fn literal_int_type() {
    let (ast, diags) = typecheck_src("pub fn test() { let x = 42; }");
    assert!(has_no_errors(&diags), "errors: {:?}", diags);
}

#[test]
fn literal_float_type() {
    let (ast, diags) = typecheck_src("pub fn test() { let x = 3.14; }");
    assert!(has_no_errors(&diags), "errors: {:?}", diags);
}

#[test]
fn literal_bool_type() {
    let (ast, diags) = typecheck_src("pub fn test() { let x = true; }");
    assert!(has_no_errors(&diags), "errors: {:?}", diags);
}

#[test]
fn literal_string_type() {
    let (ast, diags) = typecheck_src(r#"pub fn test() { let x = "hello"; }"#);
    assert!(has_no_errors(&diags), "errors: {:?}", diags);
}

// =========================================================
// Let binding inference tests (TYPE-02)
// =========================================================

#[test]
fn let_infer_from_initializer() {
    let (_ast, diags) = typecheck_src("pub fn test() { let x = 42; }");
    assert!(has_no_errors(&diags), "errors: {:?}", diags);
}

#[test]
fn let_annotated_compatible() {
    let (_ast, diags) = typecheck_src("pub fn test() { let x: int = 42; }");
    assert!(has_no_errors(&diags), "errors: {:?}", diags);
}

#[test]
fn let_annotated_mismatch() {
    let (_ast, diags) = typecheck_src("pub fn test() { let x: string = 42; }");
    assert!(
        has_error(&diags, "E0100"),
        "expected E0100 type mismatch, got: {:?}",
        diags
    );
}

#[test]
fn let_infer_from_function_return() {
    let (_ast, diags) = typecheck_src(
        "pub fn foo() -> int { 42 }
         pub fn test() { let x = foo(); }",
    );
    assert!(has_no_errors(&diags), "errors: {:?}", diags);
}

// =========================================================
// Function call checking tests (TYPE-03)
// =========================================================

#[test]
fn call_correct_arity_and_types() {
    let (_ast, diags) = typecheck_src(
        "pub fn add(a: int, b: int) -> int { a }
         pub fn test() { let r = add(1, 2); }",
    );
    assert!(has_no_errors(&diags), "errors: {:?}", diags);
}

#[test]
fn call_wrong_arity() {
    let (_ast, diags) = typecheck_src(
        "pub fn f(x: int) {}
         pub fn test() { f(1, 2); }",
    );
    assert!(
        has_error(&diags, "E0101"),
        "expected E0101 arity mismatch, got: {:?}",
        diags
    );
}

#[test]
fn call_wrong_arg_type() {
    let (_ast, diags) = typecheck_src(
        r#"pub fn f(x: int) {}
           pub fn test() { f("hello"); }"#,
    );
    assert!(
        has_error(&diags, "E0100"),
        "expected E0100 type mismatch, got: {:?}",
        diags
    );
}

#[test]
fn call_return_type_propagation() {
    let (_ast, diags) = typecheck_src(
        "pub fn f() -> bool { true }
         pub fn test() { let b: bool = f(); }",
    );
    assert!(has_no_errors(&diags), "errors: {:?}", diags);
}

#[test]
fn nested_calls() {
    let (_ast, diags) = typecheck_src(
        "pub fn inc(x: int) -> int { x }
         pub fn test() { let r = inc(inc(1)); }",
    );
    assert!(has_no_errors(&diags), "errors: {:?}", diags);
}

#[test]
fn free_overload_resolution_matches_structural_generic_patterns() {
    let (_ast, diags) = typecheck_src(
        r#"
        class Payload<T> {}
        fn choose<T>(value: Payload<T>) -> int { 1 }
        fn choose(value: bool) -> int { 2 }
        fn read(value: Payload<int>) -> int { choose(value) }
        "#,
    );
    assert!(has_no_errors(&diags), "errors: {diags:?}");
}

#[test]
fn free_generic_and_concrete_overloads_are_ambiguous_when_both_match() {
    let (_ast, diags) = typecheck_src(
        r#"
        fn choose<T>(value: T) -> int { 1 }
        fn choose(value: bool) -> int { 2 }
        fn ambiguous() -> int { choose(true) }
        "#,
    );
    assert!(
        has_error(&diags, "E0124"),
        "the spec defines no concrete-over-generic precedence: {diags:?}"
    );
}

#[test]
fn free_overload_no_match_reports_type_mismatch() {
    let (_ast, diags) = typecheck_src(
        r#"
        fn choose(value: int) -> int { 1 }
        fn choose(value: bool) -> int { 2 }
        fn invalid() -> int { choose("wrong") }
        "#,
    );
    assert!(
        has_error(&diags, "E0100"),
        "a zero-match overload set must report a type error: {diags:?}"
    );
}

#[test]
fn free_overload_no_arity_reports_arity_mismatch() {
    let (_ast, diags) = typecheck_src(
        r#"
        fn choose(value: int) -> int { 1 }
        fn choose(left: bool, right: bool) -> int { 2 }
        fn invalid() -> int { choose() }
        "#,
    );
    assert!(
        has_error(&diags, "E0101"),
        "a zero-arity-match overload set must report an arity error: {diags:?}"
    );
}

#[test]
fn duplicate_free_overload_parameter_signature_is_rejected_at_declaration() {
    let (_ast, diags) = typecheck_src(
        r#"
        fn duplicate(value: int) -> int { value }
        fn duplicate(value: int) -> bool { true }
        "#,
    );
    assert!(
        has_error(&diags, "E0001"),
        "return types do not distinguish overload signatures: {diags:?}"
    );
}

#[test]
fn duplicate_extern_overload_parameter_signature_is_rejected_at_declaration() {
    let (_ast, diags) = typecheck_src(
        r#"
        pub extern fn duplicate(value: int) -> int;
        pub extern fn duplicate(value: int) -> bool;
        "#,
    );
    assert!(
        has_error(&diags, "E0001"),
        "extern return types do not distinguish overload signatures: {diags:?}"
    );
}

#[test]
fn duplicate_generic_overload_parameter_signature_is_alpha_equivalent() {
    let (_ast, diags) = typecheck_src(
        r#"
        fn duplicate<T>(value: T) -> int { 1 }
        fn duplicate<U>(value: U) -> bool { true }
        "#,
    );
    assert!(
        has_error(&diags, "E0001"),
        "renaming a generic parameter does not create a distinct signature: {diags:?}"
    );
}

#[test]
fn conditional_function_and_fallback_may_share_a_parameter_signature() {
    let (_ast, diags) = typecheck_src(
        r#"
        [Conditional("debug")]
        pub fn configured(value: int) -> int { value + 1 }
        pub fn configured(value: int) -> int { value }
        "#,
    );
    assert!(
        has_no_errors(&diags),
        "conditional functions intentionally require an identical fallback signature: {diags:?}"
    );
}

// =========================================================
// Generic inference tests (TYPE-13)
// =========================================================

#[test]
fn generic_infer_from_arg() {
    let (_ast, diags) = typecheck_src(
        "pub fn identity<T>(x: T) -> T { x }
         pub fn test() { let r = identity(42); }",
    );
    assert!(has_no_errors(&diags), "errors: {:?}", diags);
}

#[test]
fn generic_explicit_type_arg() {
    let (_ast, diags) = typecheck_src(
        "pub fn identity<T>(x: T) -> T { x }
         pub fn test() { let r = identity<int>(42); }",
    );
    assert!(has_no_errors(&diags), "errors: {:?}", diags);
}

#[test]
fn generic_two_params() {
    let (_ast, diags) = typecheck_src(
        r#"pub fn second<A, B>(a: A, b: B) -> B { b }
           pub fn test() { let r = second(1, "hi"); }"#,
    );
    assert!(has_no_errors(&diags), "errors: {:?}", diags);
}

#[test]
fn user_generic_instances_preserve_argument_identity() {
    let (_typed, diags) = typecheck_src(
        r#"
        struct Crate<T> { value: T }
        fn consume(value: Crate<int>) -> int { 0 }
        fn invalid(value: Crate<string>) -> int { consume(value) }
        "#,
    );
    assert!(
        !has_no_errors(&diags),
        "Crate<string> must not unify with Crate<int>"
    );
}

#[test]
fn user_generic_instance_specializes_construction_and_field_access() {
    let (_typed, valid_diags) = typecheck_src(
        r#"
        struct Crate<T> { value: T }
        fn read(value: Crate<int>) -> int { return value.value; }
        fn valid() -> int {
            let value: Crate<int> = new Crate<int> { value: 7 };
            read(value)
        }
        "#,
    );
    assert!(has_no_errors(&valid_diags), "errors: {valid_diags:?}");

    let (_typed, invalid_diags) = typecheck_src(
        r#"
        struct Crate<T> { value: T }
        fn invalid(value: Crate<string>) -> int { return value.value; }
        "#,
    );
    assert!(
        !has_no_errors(&invalid_diags),
        "a Crate<string> field must retain type string"
    );
}

#[test]
fn enclosing_generic_is_preserved_in_construction_and_impl_bodies() {
    let (_typed, diags) = typecheck_src(
        r#"
        struct Crate<T> { value: T }
        impl<T> Crate<T> {
            fn replace(self, value: T) -> Crate<T> {
                return new Crate<T> { value: value };
            }
        }
        fn wrap<T>(value: T) -> Crate<T> {
            return new Crate<T> { value: value };
        }
        "#,
    );
    assert!(has_no_errors(&diags), "errors: {diags:?}");
}

#[test]
fn generic_contract_assignment_and_return_require_exact_arguments() {
    let (_typed, valid_diags) = typecheck_src(
        r#"
        contract Carries<T> { fn get(self) -> T; }
        class Crate<T> { value: T }
        impl<T> Carries<T> for Crate<T> {
            fn get(self) -> T { return self.value; }
        }
        fn as_contract(value: Crate<int>) -> Carries<int> { return value; }
        fn valid() {
            let value: Carries<int> = new Crate<int> { value: 7 };
        }
        "#,
    );
    assert!(has_no_errors(&valid_diags), "errors: {valid_diags:?}");

    let (_typed, invalid_diags) = typecheck_src(
        r#"
        contract Carries<T> { fn get(self) -> T; }
        class Crate<T> { value: T }
        impl<T> Carries<T> for Crate<T> {
            fn get(self) -> T { return self.value; }
        }
        fn wrong_return(value: Crate<int>) -> Carries<string> { return value; }
        fn wrong_assignment() {
            let value: Carries<string> = new Crate<int> { value: 7 };
        }
        "#,
    );
    assert_eq!(
        count_errors(&invalid_diags, "E0112"),
        2,
        "both exact-specialization boundaries must fail: {invalid_diags:?}"
    );
}

#[test]
fn generic_contract_and_enum_methods_specialize_from_receiver() {
    let (_typed, valid_diags) = typecheck_src(
        r#"
        contract Producer<T> { fn produce(self) -> T; }
        enum Holder<T> { Empty }
        impl<T> Holder<T> {
            fn echo(self, value: T) -> T { return value; }
        }
        fn from_contract(value: Producer<string>) -> string {
            return value.produce();
        }
        fn from_enum(value: Holder<string>) -> string {
            return value.echo("ok");
        }
        "#,
    );
    assert!(has_no_errors(&valid_diags), "errors: {valid_diags:?}");

    let (_typed, invalid_diags) = typecheck_src(
        r#"
        contract Producer<T> { fn produce(self) -> T; }
        enum Holder<T> { Empty }
        impl<T> Holder<T> {
            fn echo(self, value: T) -> T { return value; }
        }
        fn wrong_contract(value: Producer<string>) -> int {
            return value.produce();
        }
        fn wrong_enum(value: Holder<string>) -> int {
            return value.echo("no");
        }
        "#,
    );
    assert_eq!(
        count_errors(&invalid_diags, "E0100"),
        2,
        "receiver arguments must specialize both method families: {invalid_diags:?}"
    );
}

#[test]
fn generic_enum_pattern_fields_specialize_from_scrutinee() {
    let (_typed, diags) = typecheck_src(
        r#"
        enum Envelope<T> { Value(value: T) }
        fn reject_wrong_binding(value: Envelope<string>) {
            match value {
                Envelope::Value(item) => { let wrong: int = item; }
            }
        }
        "#,
    );
    assert!(
        has_error(&diags, "E0100"),
        "Envelope<string>::Value must bind its payload as string: {diags:?}"
    );
}

#[test]
fn generic_enum_unit_variant_infers_arguments_from_return_context() {
    let (_typed, diags) = typecheck_src(
        r#"
        enum Holder<T> { Empty }
        fn make() -> Holder<string> { return Holder::Empty; }
        "#,
    );
    assert!(
        has_no_errors(&diags),
        "generic enum constructor must retain inferable arguments: {diags:?}"
    );
}

#[test]
fn inferred_generic_result_matches_specialized_contract_impl() {
    let (_typed, diags) = typecheck_src(
        r#"
        contract Carries<T> { fn get(self) -> T; }
        class Crate<T> { value: T }
        impl<T> Carries<T> for Crate<T> {
            fn get(self) -> T { return self.value; }
        }
        fn make<T>(value: T) -> Crate<T> {
            return new Crate<T> { value: value };
        }
        fn as_contract() -> Carries<int> { return make(1); }
        "#,
    );
    assert!(
        has_no_errors(&diags),
        "resolved nested inference must participate in exact impl matching: {diags:?}"
    );
}

#[test]
fn impl_method_generics_infer_after_impl_generic_prefix() {
    let (_typed, diags) = typecheck_src(
        r#"
        class Crate<T> {}
        impl<T> Crate<T> {
            fn choose<U>(self, value: U) -> U { return value; }
        }
        fn choose_string(value: Crate<int>) -> string {
            return value.choose("ok");
        }
        "#,
    );
    assert!(
        has_no_errors(&diags),
        "method generics must instantiate independently of impl generics: {diags:?}"
    );
}

#[test]
fn method_generic_and_concrete_overloads_are_ambiguous_when_both_match() {
    let (_typed, diags) = typecheck_src(
        r#"
        class Picker {}
        impl Picker {
            fn choose<T>(self, value: T) -> int { 1 }
            fn choose(self, value: bool) -> int { 2 }
        }
        fn ambiguous(value: Picker) -> int { value.choose(true) }
        "#,
    );
    assert!(
        has_error(&diags, "E0124"),
        "method overloads are ambiguous whenever multiple signatures match: {diags:?}"
    );
}

#[test]
fn duplicate_method_parameter_signature_is_rejected_at_declaration() {
    let (_typed, diags) = typecheck_src(
        r#"
        class Picker {}
        impl Picker {
            fn choose(self, value: int) -> int { value }
            fn choose(self, value: int) -> bool { true }
        }
        "#,
    );
    assert!(
        has_error(&diags, "E0001"),
        "method return types do not distinguish overload signatures: {diags:?}"
    );
}

#[test]
fn immutable_and_mutable_receivers_do_not_distinguish_method_overloads() {
    let (_typed, diags) = typecheck_src(
        r#"
        class Picker {}
        impl Picker {
            fn choose(self, value: int) -> int { value }
            fn choose(mut self, value: int) -> bool { true }
        }
        "#,
    );
    assert!(
        has_error(&diags, "E0001"),
        "receiver mutability does not change its parameter type: {diags:?}"
    );
}

#[test]
fn static_and_instance_methods_with_same_regular_params_are_rejected() {
    let (_typed, diags) = typecheck_src(
        r#"
        class Picker {}
        impl Picker {
            fn choose(value: int) -> int { value }
            fn choose(self, value: int) -> bool { true }
        }
        "#,
    );
    assert!(
        has_error(&diags, "E0001"),
        "method identity excludes the receiver from its signature blob: {diags:?}"
    );
}

#[test]
fn duplicate_contract_method_parameter_signature_is_rejected_at_declaration() {
    let (_typed, diags) = typecheck_src(
        r#"
        contract Picker {
            fn choose(self, value: int) -> int;
            fn choose(self, value: int) -> bool;
        }
        "#,
    );
    assert!(
        has_error(&diags, "E0001"),
        "contract method return types do not distinguish overload signatures: {diags:?}"
    );
}

#[test]
fn overlapping_inherent_impl_specializations_are_ambiguous() {
    let (_typed, diags) = typecheck_src(
        r#"
        class Crate<T> {}
        impl<T> Crate<T> { fn marker(self) -> int { return 1; } }
        impl Crate<int> { fn marker(self) -> int { return 2; } }
        fn read(value: Crate<int>) -> int { return value.marker(); }
        "#,
    );
    assert!(
        has_error(&diags, "E0125"),
        "overlap has no spec-defined precedence and must be rejected: {diags:?}"
    );
}

// =========================================================
// Binary operator tests
// =========================================================

#[test]
fn binary_add_int() {
    let (_ast, diags) = typecheck_src("pub fn test() -> int { 1 + 2 }");
    assert!(has_no_errors(&diags), "errors: {:?}", diags);
}

#[test]
fn binary_comparison_produces_bool() {
    let (_ast, diags) = typecheck_src("pub fn test() -> bool { 1 == 2 }");
    assert!(has_no_errors(&diags), "errors: {:?}", diags);
}

#[test]
fn binary_mismatched_types() {
    let (_ast, diags) = typecheck_src(r#"pub fn test() { let x = 1 + "hello"; }"#);
    assert!(
        has_error(&diags, "E0100"),
        "expected E0100 type mismatch for int + string, got: {:?}",
        diags
    );
}

// =========================================================
// If expression tests
// =========================================================

#[test]
fn if_condition_must_be_bool() {
    let (_ast, diags) = typecheck_src("pub fn test() { if 42 { } }");
    assert!(
        has_error(&diags, "E0100"),
        "expected E0100 for non-bool condition, got: {:?}",
        diags
    );
}

// =========================================================
// Error quality tests
// =========================================================

#[test]
fn poison_type_suppresses_cascading() {
    let (_ast, diags) = typecheck_src("pub fn test() { let x = undeclared_var; let y = x; }");
    // Should have exactly 1 error for undeclared_var, not 2 cascading errors
    assert_eq!(
        count_errors(&diags, "E0102"),
        1,
        "should have 1 undefined variable error, got: {:?}",
        diags
    );
}

// =========================================================
// Empty program
// =========================================================

#[test]
fn empty_program_no_errors() {
    let (_ast, diags) = typecheck_src("");
    assert!(has_no_errors(&diags), "errors: {:?}", diags);
}

// =========================================================
// Return type checking
// =========================================================

#[test]
fn return_type_match() {
    let (_ast, diags) = typecheck_src("pub fn test() -> int { return 42; }");
    assert!(has_no_errors(&diags), "errors: {:?}", diags);
}

#[test]
fn return_type_mismatch() {
    let (_ast, diags) = typecheck_src(r#"pub fn test() -> int { return "hello"; }"#);
    assert!(
        has_error(&diags, "E0100"),
        "expected E0100 return type mismatch, got: {:?}",
        diags
    );
}

// =========================================================
// Field access tests (TYPE-04)
// =========================================================

#[test]
fn struct_field_access_correct_type() {
    let (_ast, diags) = typecheck_src(
        "pub struct Point { pub x: int, pub y: int }
         pub fn test() {
             let p = new Point { x: 1, y: 2 };
             let val: int = p.x;
         }",
    );
    // For now, `new` is a stub that returns error, so we can't fully test this path.
    // Instead test field access on a param:
    // (The above test will produce errors from the `new` stub.)
    // We'll test field access on a struct parameter below.
}

#[test]
fn struct_field_access_unknown_field() {
    let (_ast, diags) = typecheck_src(
        "pub struct Point { pub x: int, pub y: int }
         pub fn test(p: Point) {
             let val = p.z;
         }",
    );
    assert!(
        has_error(&diags, "E0106"),
        "expected E0106 unknown field, got: {:?}",
        diags
    );
}

#[test]
fn struct_field_access_valid() {
    let (_ast, diags) = typecheck_src(
        "pub struct Point { pub x: int, pub y: int }
         pub fn test(p: Point) {
             let val = p.x;
         }",
    );
    assert!(has_no_errors(&diags), "errors: {:?}", diags);
}

#[test]
fn no_field_on_primitive() {
    let (_ast, diags) = typecheck_src("pub fn test() { let x = 42; let y = x.foo; }");
    assert!(
        has_error(&diags, "E0106"),
        "expected E0106 unknown field on primitive, got: {:?}",
        diags
    );
}

// =========================================================
// Self typing tests (TYPE-06)
// =========================================================

#[test]
fn self_in_method_resolves() {
    let (_ast, diags) = typecheck_src(
        "pub struct Foo { pub x: int }
         impl Foo {
             pub fn get_x(self) -> int { self.x }
         }",
    );
    assert!(has_no_errors(&diags), "errors: {:?}", diags);
}

#[test]
fn self_outside_method_is_error() {
    let (_ast, diags) = typecheck_src("pub fn test() { let x = self; }");
    assert!(
        has_error(&diags, "E0102"),
        "expected E0102 undefined self outside method, got: {:?}",
        diags
    );
}

// =========================================================
// Match expression tests (TYPE-07)
// =========================================================

#[test]
fn match_arms_same_type() {
    let (_ast, diags) = typecheck_src(
        "pub fn test(x: int) -> int {
             match x {
                 1 => { 10 }
                 2 => { 20 }
                 _ => { 0 }
             }
         }",
    );
    assert!(has_no_errors(&diags), "errors: {:?}", diags);
}

#[test]
fn match_arms_type_mismatch() {
    let (_ast, diags) = typecheck_src(
        r#"pub fn test(x: int) {
             match x {
                 1 => { 10 }
                 _ => { "hello" }
             };
         }"#,
    );
    assert!(
        has_error(&diags, "E0100"),
        "expected E0100 match arm type mismatch, got: {:?}",
        diags
    );
}

#[test]
fn match_with_variable_binding() {
    let (_ast, diags) = typecheck_src(
        "pub fn test(x: int) -> int {
             match x {
                 n => { n }
             }
         }",
    );
    assert!(has_no_errors(&diags), "errors: {:?}", diags);
}

// =========================================================
// If/else branch type unification tests (TYPE-11)
// =========================================================

#[test]
fn if_else_compatible_types() {
    let (_ast, diags) = typecheck_src(
        "pub fn test(b: bool) -> int {
             if b { 1 } else { 2 }
         }",
    );
    assert!(has_no_errors(&diags), "errors: {:?}", diags);
}

#[test]
fn if_else_incompatible_types() {
    let (_ast, diags) = typecheck_src(
        r#"pub fn test(b: bool) {
             let x = if b { 1 } else { "hello" };
         }"#,
    );
    assert!(
        has_error(&diags, "E0100"),
        "expected E0100 branch type mismatch, got: {:?}",
        diags
    );
}

// =========================================================
// Assignment type checking tests
// =========================================================

#[test]
fn assignment_type_match() {
    let (_ast, diags) = typecheck_src("pub fn test() { let mut x = 1; x = 2; }");
    assert!(has_no_errors(&diags), "errors: {:?}", diags);
}

#[test]
fn assignment_type_mismatch() {
    let (_ast, diags) = typecheck_src(r#"pub fn test() { let mut x = 1; x = "hello"; }"#);
    assert!(
        has_error(&diags, "E0100"),
        "expected E0100 assignment type mismatch, got: {:?}",
        diags
    );
}

// =========================================================
// Mutability enforcement tests (TYPE-18)
// =========================================================

#[test]
fn immutable_reassignment_error() {
    let (_ast, diags) = typecheck_src("pub fn test() { let x = 1; x = 2; }");
    assert!(
        has_error(&diags, "E0108"),
        "expected E0108 immutable reassignment, got: {:?}",
        diags
    );
}

#[test]
fn mutable_reassignment_ok() {
    let (_ast, diags) = typecheck_src("pub fn test() { let mut x = 1; x = 2; }");
    assert!(has_no_errors(&diags), "errors: {:?}", diags);
}

#[test]
fn read_only_field_mutation_error_even_through_mutable_binding() {
    let (_ast, diags) = typecheck_src(
        "pub struct S { pub x: int }
         pub fn test() {
             let mut s = new S { x: 0 };
             s.x = 42;
         }",
    );
    assert!(
        has_error(&diags, "E0107"),
        "expected E0107 read-only field mutation, got: {:?}",
        diags
    );
}

#[test]
fn mutable_field_still_requires_a_mutable_receiver_path() {
    let (_ast, diags) = typecheck_src(
        "pub struct S { pub mut x: int }
         pub fn test(s: S) { s.x = 42; }",
    );
    assert!(
        has_error(&diags, "E0107"),
        "expected E0107 for mutation through immutable receiver, got: {:?}",
        diags
    );
}

#[test]
fn mutable_field_mutation_ok_through_mutable_binding() {
    let (_ast, diags) = typecheck_src(
        "pub struct S { pub mut x: int }
         pub fn test() {
             let mut s = new S { x: 0 };
             s.x = 42;
         }",
    );
    assert!(has_no_errors(&diags), "errors: {diags:?}");
}

#[test]
fn nested_read_only_field_blocks_mutation() {
    let (_ast, diags) = typecheck_src(
        "pub struct Inner { pub mut value: int }
         pub struct Outer { pub inner: Inner }
         pub fn test() {
             let mut outer = new Outer { inner: new Inner { value: 0 } };
             outer.inner.value = 42;
         }",
    );
    assert!(
        has_error(&diags, "E0107"),
        "expected E0107 for mutation through read-only intermediate field: {diags:?}"
    );
}

#[test]
fn array_mutation_requires_a_mutable_binding() {
    let (_ast, immutable_diags) = typecheck_src("pub fn test(values: int[]) { values[0] = 1; }");
    assert!(
        has_error(&immutable_diags, "E0107"),
        "expected immutable array receiver error: {immutable_diags:?}"
    );

    let (_ast, mutable_diags) =
        typecheck_src("pub fn test() { let mut values = [0]; values[0] = 1; }");
    assert!(
        has_no_errors(&mutable_diags),
        "mutable array binding should permit index assignment: {mutable_diags:?}"
    );
}

#[test]
fn mut_self_calls_require_mutable_places() {
    let (_ast, immutable_diags) = typecheck_src(
        "pub class Counter { pub mut value: int }
         impl Counter {
             pub fn bump(mut self) { self.value = self.value + 1; }
         }
         pub fn test(counter: Counter) { counter.bump(); }",
    );
    assert!(
        has_error(&immutable_diags, "E0107"),
        "immutable parameter must reject mut-self call: {immutable_diags:?}"
    );

    let (_ast, mutable_diags) = typecheck_src(
        "pub class Counter { pub mut value: int }
         impl Counter {
             pub fn bump(mut self) { self.value = self.value + 1; }
         }
         pub fn test() {
             let mut counter = new Counter { value: 0 };
             counter.bump();
         }",
    );
    assert!(
        has_no_errors(&mutable_diags),
        "mutable local should permit mut-self call: {mutable_diags:?}"
    );
}

#[test]
fn mut_self_calls_reject_ordinary_self_bound_methods_and_temporaries() {
    let (_ast, self_diags) = typecheck_src(
        "pub class Counter { pub mut value: int }
         impl Counter {
             pub fn bump(mut self) { self.value = self.value + 1; }
             pub fn relay(self) { self.bump(); }
         }",
    );
    assert!(
        has_error(&self_diags, "E0107"),
        "ordinary self must reject mut-self call: {self_diags:?}"
    );

    let (_ast, bound_diags) = typecheck_src(
        "pub class Counter { pub mut value: int }
         impl Counter { pub fn bump(mut self) { self.value = self.value + 1; } }
         pub fn bind(counter: Counter) { let callback = counter.bump; }",
    );
    assert!(
        has_error(&bound_diags, "E0107"),
        "binding a mut-self method must validate the receiver: {bound_diags:?}"
    );

    let (_ast, temporary_diags) = typecheck_src(
        "pub class Counter { pub mut value: int }
         impl Counter { pub fn bump(mut self) { self.value = self.value + 1; } }
         pub fn test() { new Counter { value: 0 }.bump(); }",
    );
    assert!(
        has_error(&temporary_diags, "E0107"),
        "temporary receiver must reject mut-self call: {temporary_diags:?}"
    );
}

#[test]
fn contract_mut_self_calls_require_mutable_places() {
    let (_ast, immutable_diags) = typecheck_src(
        "pub contract Increment { fn bump(mut self); }
         pub class Counter {}
         impl Increment for Counter { fn bump(mut self) {} }
         pub fn test(counter: Increment) { counter.bump(); }",
    );
    assert!(
        has_error(&immutable_diags, "E0107"),
        "contract mut-self call must reject immutable receiver: {immutable_diags:?}"
    );

    let (_ast, mutable_diags) = typecheck_src(
        "pub contract Increment { fn bump(mut self); }
         pub class Counter {}
         impl Increment for Counter { fn bump(mut self) {} }
         pub fn test() {
             let mut counter: Increment = new Counter {};
             counter.bump();
         }",
    );
    assert!(
        has_no_errors(&mutable_diags),
        "contract mut-self call should accept mutable local: {mutable_diags:?}"
    );
}

#[test]
fn imported_mut_self_calls_require_mutable_places() {
    let library_bytes = writ_compiler::compile_source(
        "pub class Counter {}
         impl Counter { pub fn bump(mut self) {} }",
    )
    .expect("compile library");
    let library = writ_module::Module::from_bytes(&library_bytes).expect("decode library");

    let (_ast, immutable_diags) = typecheck_src_with_libraries(
        "pub fn test(counter: Counter) { counter.bump(); }",
        &[&library],
    );
    assert!(
        has_error(&immutable_diags, "E0107"),
        "imported mut-self call must reject immutable receiver: {immutable_diags:?}"
    );

    let (_ast, mutable_diags) = typecheck_src_with_libraries(
        "pub fn test() {
             let mut counter = new Counter {};
             counter.bump();
         }",
        &[&library],
    );
    assert!(
        has_no_errors(&mutable_diags),
        "imported mut-self call should accept mutable local: {mutable_diags:?}"
    );
}

#[test]
fn mutating_array_methods_require_mutable_places() {
    let (_ast, immutable_diags) = typecheck_src("pub fn test(values: int[]) { values.resize(4); }");
    assert!(
        has_error(&immutable_diags, "E0107"),
        "array resize must reject immutable receiver: {immutable_diags:?}"
    );

    let (_ast, mutable_diags) =
        typecheck_src("pub fn test() { let mut values = [1]; values.resize(4); }");
    assert!(
        has_no_errors(&mutable_diags),
        "array resize should accept mutable receiver: {mutable_diags:?}"
    );
}

// =========================================================
// Array bracket access tests
// =========================================================

#[test]
fn array_index_with_int() {
    let (_ast, diags) = typecheck_src("pub fn test(arr: int[]) -> int { arr[0] }");
    assert!(has_no_errors(&diags), "errors: {:?}", diags);
}

#[test]
fn array_index_with_wrong_type() {
    let (_ast, diags) = typecheck_src(r#"pub fn test(arr: int[]) { let x = arr["hello"]; }"#);
    assert!(
        has_error(&diags, "E0100"),
        "expected E0100 non-int array index, got: {:?}",
        diags
    );
}

// =========================================================
// Void function with return value tests
// =========================================================

#[test]
fn void_fn_with_return_value_error() {
    let (_ast, diags) = typecheck_src("pub fn test() { return 42; }");
    assert!(
        has_error(&diags, "E0100"),
        "expected E0100 for returning value from void fn, got: {:?}",
        diags
    );
}

// =========================================================
// Chained field access tests
// =========================================================

#[test]
fn chained_field_access() {
    let (_ast, diags) = typecheck_src(
        "pub struct Inner { pub val: int }
         pub struct Outer { pub inner: Inner }
         pub fn test(o: Outer) -> int { o.inner.val }",
    );
    assert!(has_no_errors(&diags), "errors: {:?}", diags);
}

// =========================================================
// New construction tests (TYPE-15)
// =========================================================

#[test]
fn new_struct_all_fields() {
    let (_ast, diags) = typecheck_src(
        r#"pub struct Point { pub x: int, pub y: int }
           pub fn test() { let p = new Point { x: 1, y: 2 }; }"#,
    );
    assert!(has_no_errors(&diags), "errors: {:?}", diags);
}

#[test]
fn new_struct_missing_field() {
    let (_ast, diags) = typecheck_src(
        "pub struct Point { pub x: int, pub y: int }
         pub fn test() { let p = new Point { x: 1 }; }",
    );
    assert!(
        has_error(&diags, "E0117"),
        "expected E0117 missing field, got: {:?}",
        diags
    );
}

#[test]
fn new_struct_wrong_field_type() {
    let (_ast, diags) = typecheck_src(
        r#"pub struct Point { pub x: int, pub y: int }
           pub fn test() { let p = new Point { x: 1, y: "wrong" }; }"#,
    );
    assert!(
        has_error(&diags, "E0100"),
        "expected E0100 type mismatch in new field, got: {:?}",
        diags
    );
}

#[test]
fn new_struct_unknown_field() {
    let (_ast, diags) = typecheck_src(
        "pub struct Point { pub x: int, pub y: int }
         pub fn test() { let p = new Point { x: 1, y: 2, z: 3 }; }",
    );
    assert!(
        has_error(&diags, "E0106"),
        "expected E0106 unknown field in new, got: {:?}",
        diags
    );
}

#[test]
fn new_struct_defaults_are_complete_ordered_and_explicit_values_win() {
    let (typed, diags) = typecheck_src(
        "pub struct Config { pub first: int = 1, pub second: int = 2 }
         pub fn test() {
             let config = new Config { second: 20, first: 10 };
         }",
    );
    assert!(has_no_errors(&diags), "errors: {diags:?}");

    let body = typed
        .decls
        .iter()
        .find_map(|decl| match decl {
            TypedDecl::Fn { body, .. } => Some(body),
            _ => None,
        })
        .expect("test function");
    let TypedExpr::Block { stmts, .. } = body else {
        panic!("expected function block");
    };
    let TypedStmt::Let { value, .. } = &stmts[0] else {
        panic!("expected let statement");
    };
    let TypedExpr::New { fields, .. } = value else {
        panic!("expected construction");
    };
    assert_eq!(
        fields
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>(),
        vec!["first", "second"]
    );
    assert!(matches!(
        fields[0].1,
        TypedExpr::Literal {
            value: writ_compiler::check::ir::TypedLiteral::Int(10),
            ..
        }
    ));
    assert!(matches!(
        fields[1].1,
        TypedExpr::Literal {
            value: writ_compiler::check::ir::TypedLiteral::Int(20),
            ..
        }
    ));
}

#[test]
fn new_struct_omitted_default_is_materialized() {
    let (typed, diags) = typecheck_src(
        "pub struct Config { pub first: int = 1, pub second: int }
         pub fn test() { let config = new Config { second: 2 }; }",
    );
    assert!(has_no_errors(&diags), "errors: {diags:?}");

    let fields = typed
        .decls
        .iter()
        .find_map(|decl| match decl {
            TypedDecl::Fn {
                body: TypedExpr::Block { stmts, .. },
                ..
            } => match &stmts[0] {
                TypedStmt::Let {
                    value: TypedExpr::New { fields, .. },
                    ..
                } => Some(fields),
                _ => None,
            },
            _ => None,
        })
        .expect("normalized construction");
    assert_eq!(fields.len(), 2);
    assert_eq!(fields[0].0, "first");
    assert!(matches!(
        &fields[0].1,
        TypedExpr::FieldDefault { field, .. } if field == "first"
    ));
    let defaults = typed.decls.iter().filter_map(|decl| match decl {
        TypedDecl::FieldDefault { value, .. } => Some(value),
        _ => None,
    });
    assert!(matches!(
        defaults.collect::<Vec<_>>()[..],
        [TypedExpr::Literal {
            value: writ_compiler::check::ir::TypedLiteral::Int(1),
            ..
        }]
    ));
}

#[test]
fn new_struct_duplicate_field_is_rejected() {
    let (_typed, diags) = typecheck_src(
        "pub struct Config { pub value: int }
         pub fn test() { let config = new Config { value: 1, value: 2 }; }",
    );
    assert!(
        has_error(&diags, "E0128"),
        "expected duplicate initializer diagnostic: {diags:?}"
    );
}

#[test]
fn field_default_does_not_capture_construction_site_locals() {
    let (_typed, diags) = typecheck_src(
        "pub global mut seed: int = 7;
         pub struct Config { pub value: int = seed }
         pub fn test() {
             let seed = \"caller local\";
             let config = new Config {};
         }",
    );
    assert!(
        has_no_errors(&diags),
        "default should resolve the declaration-scope global: {diags:?}"
    );
}

// =========================================================
// Array literal tests
// =========================================================

#[test]
fn array_literal_homogeneous() {
    let (_ast, diags) = typecheck_src("pub fn test() { let a = [1, 2, 3]; }");
    assert!(has_no_errors(&diags), "errors: {:?}", diags);
}

#[test]
fn array_literal_mixed_types() {
    let (_ast, diags) = typecheck_src(r#"pub fn test() { let a = [1, "hello"]; }"#);
    assert!(
        has_error(&diags, "E0100"),
        "expected E0100 mixed array types, got: {:?}",
        diags
    );
}

#[test]
fn array_literal_empty() {
    let (_ast, diags) = typecheck_src("pub fn test() { let a = []; }");
    assert!(has_no_errors(&diags), "errors: {:?}", diags);
}

// =========================================================
// Entity singleton creation tests
// =========================================================

#[test]
fn entity_get_or_create_accepts_zero_script_fields() {
    let (_ast, diags) = typecheck_src(
        "[Singleton]
         entity Narrator {}
         pub fn test() {
             let narrator = Entity.getOrCreate<Narrator>();
         }",
    );
    assert!(has_no_errors(&diags), "errors: {diags:?}");
}

#[test]
fn entity_get_or_create_rejects_defaulted_script_fields() {
    let (_ast, diags) = typecheck_src(
        "[Singleton]
         entity Guard { health: int = 100, }
         pub fn test() {
             let guard = Entity.getOrCreate<Guard>();
         }",
    );
    let error = diags
        .iter()
        .find(|diag| diag.code == "E0130")
        .unwrap_or_else(|| panic!("expected E0130, got {diags:?}"));
    assert!(
        error
            .message
            .contains("requires a zero-script-field entity"),
        "unexpected diagnostic: {error:?}"
    );
}

// =========================================================
// Spawn / Join / Cancel tests (TYPE-14)
// =========================================================

#[test]
fn spawn_produces_task_handle() {
    let (_ast, diags) = typecheck_src(
        "pub fn work() -> int { 42 }
         pub fn test() { let h = spawn work(); }",
    );
    assert!(has_no_errors(&diags), "errors: {:?}", diags);
}

#[test]
fn spawn_accepts_concrete_instance_methods() {
    let (_ast, diags) = typecheck_src(
        "pub class Worker {}
         impl Worker { pub fn run(self, value: int) -> int { value } }
         pub fn test(worker: Worker) {
             let task = spawn worker.run(1);
         }",
    );
    assert!(has_no_errors(&diags), "errors: {:?}", diags);
}

#[test]
fn spawn_rejects_targets_without_concrete_bytecode_bodies() {
    let cases = [
        (
            "non-call",
            "pub fn test() { spawn 1; }",
            "operand is not a call",
        ),
        (
            "retired detached spelling",
            "pub fn doWork() {}
             pub fn test() { spawn detached doWork(); }",
            "operand is not a call",
        ),
        (
            "extern",
            "pub extern fn host_work() -> int;
             pub fn test() { spawn host_work(); }",
            "extern functions do not have bytecode bodies",
        ),
        (
            "virtual contract call",
            "pub contract Worker { fn run(self) -> int; }
             pub fn test(worker: Worker) { spawn worker.run(); }",
            "virtual or contract dispatch",
        ),
        (
            "delegate call",
            "pub fn test() {
                 let callback = fn() -> int { 1 };
                 spawn callback();
             }",
            "delegate calls do not name a concrete bytecode body",
        ),
        (
            "built-in call",
            "pub fn test() { spawn Some(1); }",
            "built-in operations do not have spawnable bytecode bodies",
        ),
        (
            "unresolved call",
            "pub fn work(value: int) -> int { value }
             pub fn test() { spawn work(); }",
            "call target could not be resolved",
        ),
    ];

    for (label, source, expected_message) in cases {
        let (_ast, diags) = typecheck_src(source);
        let spawn_error = diags
            .iter()
            .find(|diag| diag.code == "E0126")
            .unwrap_or_else(|| panic!("{label}: expected E0126, got {diags:?}"));
        assert!(
            spawn_error.message.contains(expected_message),
            "{label}: unexpected diagnostic: {spawn_error:?}",
        );
    }
}

#[test]
fn dialogue_transition_accepts_only_dialogue_declarations() {
    let (_ast, valid_diags) = typecheck_src(
        "dlg destination {}
         dlg start { -> destination }",
    );
    assert!(
        has_no_errors(&valid_diags),
        "valid dialogue transition: {valid_diags:?}"
    );

    let cases = [
        (
            "ordinary function",
            "fn destination() {}
             dlg start { -> destination }",
            "declared with `fn`, not `dlg`",
        ),
        (
            "extern function",
            "extern fn destination();
             dlg start { -> destination }",
            "extern function `destination` has no dialogue bytecode body",
        ),
        (
            "delegate parameter",
            "dlg start(destination: fn()) { -> destination }",
            "function values and delegates are not dialogue declarations",
        ),
    ];

    for (label, source, expected_message) in cases {
        let (_ast, diags) = typecheck_src(source);
        let transition_error = diags
            .iter()
            .find(|diag| diag.code == "E0127")
            .unwrap_or_else(|| panic!("{label}: expected E0127, got {diags:?}"));
        assert!(
            transition_error.message.contains(expected_message),
            "{label}: unexpected diagnostic: {transition_error:?}",
        );
    }
}

#[test]
fn unresolved_dialogue_transition_stops_before_codegen() {
    let error = writ_compiler::compile_source("dlg start { -> missing }")
        .expect_err("an unresolved transition target must not reach codegen");
    assert!(
        error.contains("invalid dialogue transition target"),
        "unexpected error: {error}"
    );
}

// =========================================================
// Lambda / Closure tests (TYPE-12)
// =========================================================

#[test]
fn lambda_with_typed_params() {
    let (_ast, diags) = typecheck_src("pub fn test() { let f = fn(x: int) -> int { x }; }");
    assert!(has_no_errors(&diags), "errors: {:?}", diags);
}

#[test]
fn lambda_void_return() {
    let (_ast, diags) = typecheck_src("pub fn test() { let f = fn(x: int) { let y = x; }; }");
    assert!(has_no_errors(&diags), "errors: {:?}", diags);
}

// =========================================================
// Root-qualified path resolution tests (check_path normalization)
// =========================================================

/// Helper: collect all Call node types from a TypedExpr (depth-first).
fn collect_call_types(
    expr: &TypedExpr,
    out: &mut Vec<(Ty, Option<writ_compiler::resolve::def_map::DefId>)>,
) {
    match expr {
        TypedExpr::Call {
            ty,
            args,
            callee,
            callee_def_id,
            ..
        } => {
            out.push((*ty, *callee_def_id));
            collect_call_types(callee, out);
            for a in args {
                collect_call_types(a, out);
            }
        }
        TypedExpr::Block { stmts, tail, .. } => {
            for s in stmts {
                collect_stmt_call_types(s, out);
            }
            if let Some(t) = tail {
                collect_call_types(t, out);
            }
        }
        TypedExpr::If {
            condition,
            then_branch,
            else_branch,
            ..
        } => {
            collect_call_types(condition, out);
            collect_call_types(then_branch, out);
            if let Some(e) = else_branch {
                collect_call_types(e, out);
            }
        }
        TypedExpr::Binary { left, right, .. } => {
            collect_call_types(left, out);
            collect_call_types(right, out);
        }
        TypedExpr::UnaryPrefix { expr, .. } => {
            collect_call_types(expr, out);
        }
        TypedExpr::Field { receiver, .. } => {
            collect_call_types(receiver, out);
        }
        TypedExpr::Lambda { body, .. } => {
            collect_call_types(body, out);
        }
        _ => {}
    }
}

fn collect_stmt_call_types(
    stmt: &writ_compiler::check::ir::TypedStmt,
    out: &mut Vec<(Ty, Option<writ_compiler::resolve::def_map::DefId>)>,
) {
    use writ_compiler::check::ir::TypedStmt;
    match stmt {
        TypedStmt::Let { value, .. } => {
            collect_call_types(value, out);
        }
        TypedStmt::Expr { expr, .. } => {
            collect_call_types(expr, out);
        }
        TypedStmt::Return { value, .. } => {
            if let Some(v) = value {
                collect_call_types(v, out);
            }
        }
        _ => {}
    }
}

/// Root-qualified `::log` must resolve to the `log` ExternFn def, not error.
/// Before fix: check_path joins ["::log"] → "::log", which is NOT in DefMap (registered as "log").
///             call gets ty: error — silently broken, codegen produces no instructions.
/// After fix: check_path strips the leading "::" before DefMap lookup.
///            call gets ty: void (the extern fn's return type).
#[test]
fn root_qualified_log_resolves_to_non_error_call() {
    let (typed_ast, _diags) = typecheck_src(
        r#"pub extern fn log(msg: string);
           pub fn test() { ::log("hello"); }"#,
    );

    // Find the `test` function body and check that the call is not error-typed.
    let mut call_types = Vec::new();
    for decl in &typed_ast.decls {
        if let TypedDecl::Fn { body, .. } = decl {
            collect_call_types(body, &mut call_types);
        }
    }

    assert!(
        !call_types.is_empty(),
        "should have at least one call in test body"
    );
    let (call_ty, _callee_def_id) = call_types[0];
    let mut interner = writ_compiler::check::ty::TyInterner::new();
    assert!(
        !matches!(interner.kind(call_ty), TyKind::Error),
        "::log call must not produce error type — the :: prefix must be stripped before DefMap lookup"
    );
}

/// Root-qualified `::say` must resolve without producing error-typed call.
#[test]
fn root_qualified_say_resolves_to_non_error_call() {
    let (typed_ast, _diags) = typecheck_src(
        r#"pub extern fn say(text: string);
           pub fn test() { ::say("hello"); }"#,
    );

    let mut call_types = Vec::new();
    for decl in &typed_ast.decls {
        if let TypedDecl::Fn { body, .. } = decl {
            collect_call_types(body, &mut call_types);
        }
    }

    assert!(!call_types.is_empty(), "should have at least one call");
    let (call_ty, _callee_def_id) = call_types[0];
    let mut interner = writ_compiler::check::ty::TyInterner::new();
    assert!(
        !matches!(interner.kind(call_ty), TyKind::Error),
        "::say call must not produce error type — the :: prefix must be stripped before DefMap lookup"
    );
}

/// Root-qualified `::choice` must resolve and return the correct return type (int), not error.
#[test]
fn root_qualified_choice_resolves_with_return_type() {
    let (typed_ast, _diags) = typecheck_src(
        r#"pub extern fn choice(label: string) -> int;
           pub fn test() -> int { ::choice("Pick") }"#,
    );

    let mut call_types = Vec::new();
    for decl in &typed_ast.decls {
        if let TypedDecl::Fn { body, .. } = decl {
            collect_call_types(body, &mut call_types);
        }
    }

    assert!(!call_types.is_empty(), "should have at least one call");
    let (call_ty, _callee_def_id) = call_types[0];
    let mut interner = writ_compiler::check::ty::TyInterner::new();
    let expected_int = interner.int();
    assert_eq!(
        call_ty,
        expected_int,
        "::choice() must return int (the extern fn's declared return type), not error — got {:?}",
        interner.kind(call_ty)
    );
}

/// Unqualified form `log` must still resolve (regression guard).
#[test]
fn unqualified_log_still_resolves() {
    let (_ast, diags) = typecheck_src(
        r#"pub extern fn log(msg: string);
           pub fn test() { log("hello"); }"#,
    );
    assert!(
        has_no_errors(&diags),
        "unqualified log should still resolve without error, got: {:?}",
        diags
    );
}

// =========================================================
// Phase 43: Unqualified None/Some
// =========================================================

/// LANG-02-A: `let x: bool? = None;` compiles with no errors.
/// RED until resolver and type checker inject `None` as a sub-prelude builtin.
#[test]
fn none_unqualified_with_annotation() {
    let (_ast, diags) = typecheck_src("pub fn f() { let x: bool? = None; }");
    assert!(
        has_no_errors(&diags),
        "LANG-02-A: unqualified None with annotation should compile, errors: {:?}",
        diags
    );
}

/// LANG-02-B: `let y = Some(true);` compiles with no errors (type inferred from arg).
/// RED until resolver and type checker inject `Some` as a sub-prelude builtin.
#[test]
fn some_unqualified_infers_type() {
    let (_ast, diags) = typecheck_src("pub fn f() { let y = Some(true); }");
    assert!(
        has_no_errors(&diags),
        "LANG-02-B: unqualified Some(true) should compile, errors: {:?}",
        diags
    );
}

/// LANG-02-H: `match x { None => {}, Some(v) => {} }` compiles with no errors.
/// GREEN after plan 43-03: parser accepts single-segment Some(v), check_pattern handles Option arms.
#[test]
fn none_some_in_pattern_position() {
    let (_ast, diags) =
        typecheck_src("pub fn f(x: bool?) { match x { None => {}, Some(v) => {} } }");
    assert!(
        has_no_errors(&diags),
        "LANG-02-H: None/Some pattern arms on Option should compile, errors: {:?}",
        diags
    );
}

/// LANG-02-C: user-defined function named `None` shadows the builtin — no error.
/// This may pass even before implementation because the user-defined `None` is in the DefMap.
#[test]
fn user_none_shadows_builtin() {
    let (_ast, diags) = typecheck_src("pub fn None() -> int { 0 } pub fn f() -> int { None() }");
    assert!(
        has_no_errors(&diags),
        "LANG-02-C: user-defined None() should shadow builtin without error, got: {:?}",
        diags
    );
}

/// LANG-02-E: `let x = None;` with no type annotation must produce an error.
/// Acceptable if the test panics at resolve stage (undefined None) — still RED for the right reason.
#[test]
fn bare_none_no_annotation_error() {
    let (_ast, diags) = typecheck_src("pub fn f() { let x = None; }");
    assert!(
        !has_no_errors(&diags),
        "LANG-02-E: bare None without type annotation must produce at least one error"
    );
}

// =========================================================
// Phase 44: Log Namespace
// =========================================================

#[test]
fn log_namespace_info_compiles() {
    let (_ast, diags) = typecheck_src(r#"pub fn f() { log::info("msg"); }"#);
    assert!(
        has_no_errors(&diags),
        "log::info should compile without error: {:?}",
        diags
    );
}

#[test]
fn log_all_levels_compile() {
    let (_ast, diags) = typecheck_src(
        r#"pub fn f() {
            log::trace("t");
            log::debug("d");
            log::info("i");
            log::warn("w");
            log::error("e");
        }"#,
    );
    assert!(
        has_no_errors(&diags),
        "all log levels should compile without error: {:?}",
        diags
    );
}

#[test]
fn log_root_qualified_compiles() {
    let (_ast, diags) = typecheck_src(r#"pub fn f() { ::log::debug("msg"); }"#);
    assert!(
        has_no_errors(&diags),
        "::log::debug should compile without error: {:?}",
        diags
    );
}

#[test]
fn log_bare_fails() {
    let (_ast, diags) = typecheck_src(r#"pub fn f() { log("msg"); }"#);
    assert!(
        !has_no_errors(&diags),
        "bare log(msg) without extern decl should fail"
    );
}

#[test]
fn log_namespace_not_callable() {
    let (_ast, diags) = typecheck_src(r#"pub fn f() { log(); }"#);
    assert!(!has_no_errors(&diags), "log() with no args should fail");
}

// =========================================================
// Force-unwrap operator (n!) tests
// =========================================================

/// Force-unwrap on Option<T> must not produce any type errors.
/// The desugared match's crash arm uses TypedExpr::Crash (not TypedExpr::Error),
/// so the expr_has_error pre-pass must NOT flag this as broken.
#[test]
fn force_unwrap_option_no_errors() {
    let (_ast, diags) = typecheck_src(
        r#"pub fn main() {
            let n: int? = Some(1);
            let b = n!;
        }"#,
    );
    assert!(
        has_no_errors(&diags),
        "force-unwrap should not produce errors: {:?}",
        diags
    );
}

/// Force-unwrap on Result<T, E> must not produce any type errors.
#[test]
fn force_unwrap_result_no_errors() {
    let (_ast, diags) = typecheck_src(
        r#"pub fn main() {
            let r: Result<int, string> = Ok(42);
            let v = r!;
        }"#,
    );
    assert!(
        has_no_errors(&diags),
        "force-unwrap on Result should not produce errors: {:?}",
        diags
    );
}

// =========================================================
// Contract typing and dispatch tests (BUG-CONTRACT-*)
// =========================================================

#[test]
fn test_incomplete_contract_impl_error() {
    let src = r#"
        pub contract MyContract {
            fn requiredA(self);
            fn requiredB(self);
        }
        pub class MyClass {}
        impl MyContract for MyClass {
            fn requiredA(self) {}
        }
        pub fn main() {}
    "#;
    let (_ast, diags) = typecheck_src(src);
    assert!(
        has_error(&diags, "E0123"),
        "expected E0123 for incomplete impl, got: {:?}",
        diags
    );
}

#[test]
fn test_complete_contract_impl_no_error() {
    let src = r#"
        pub contract MyContract {
            fn requiredA(self);
        }
        pub class MyClass {}
        impl MyContract for MyClass {
            fn requiredA(self) {}
        }
        pub fn main() {}
    "#;
    let (_ast, diags) = typecheck_src(src);
    assert!(has_no_errors(&diags), "unexpected errors: {:?}", diags);
}

#[test]
fn test_contract_as_type_valid() {
    // Previously asserted E0122; now that contract-as-type is supported,
    // this exact code should compile without errors.
    let src = r#"
        pub contract MyContract {
            fn doThing(self);
        }
        pub class MyClass {}
        impl MyContract for MyClass {
            fn doThing(self) {}
        }
        pub fn main() {
            let c: MyContract = new MyClass{};
        }
    "#;
    let (_ast, diags) = typecheck_src(src);
    assert!(
        has_no_errors(&diags),
        "expected no errors for valid contract assignment, got: {:?}",
        diags
    );
}

#[test]
fn test_class_method_call_no_error() {
    let src = r#"
        pub contract MyContract {
            fn doThing(self);
        }
        pub class MyClass {}
        impl MyContract for MyClass {
            fn doThing(self) {}
        }
        pub fn main() {
            let c = new MyClass{};
            c.doThing();
        }
    "#;
    let (_ast, diags) = typecheck_src(src);
    assert!(has_no_errors(&diags), "unexpected errors: {:?}", diags);
}

// =========================================================
// Contract-as-type assignability tests (Phase 84)
// =========================================================

#[test]
fn test_contract_as_type_valid_assignment() {
    let src = r#"
        pub contract Movable {
            fn move_(self);
        }
        pub class Cat {}
        impl Movable for Cat {
            fn move_(self) {}
        }
        pub fn main() {
            let m: Movable = new Cat{};
        }
    "#;
    let (_ast, diags) = typecheck_src(src);
    assert!(
        has_no_errors(&diags),
        "expected no errors for valid contract assignment, got: {:?}",
        diags
    );
}

#[test]
fn test_contract_as_type_invalid_assignment() {
    let src = r#"
        pub contract Movable {
            fn move_(self);
        }
        pub class Dog {}
        pub fn main() {
            let m: Movable = new Dog{};
        }
    "#;
    let (_ast, diags) = typecheck_src(src);
    assert!(
        has_error(&diags, "E0112"),
        "expected E0112 for type not implementing contract, got: {:?}",
        diags
    );
}

#[test]
fn test_contract_as_param_type() {
    let src = r#"
        pub contract Speakable {
            fn speak(self) -> string;
        }
        pub class Parrot {}
        impl Speakable for Parrot {
            fn speak(self) -> string { return "squawk"; }
        }
        pub fn greet(s: Speakable) -> string {
            return s.speak();
        }
    "#;
    let (_ast, diags) = typecheck_src(src);
    assert!(
        has_no_errors(&diags),
        "expected no errors for contract param type, got: {:?}",
        diags
    );
}

#[test]
fn test_contract_as_return_type() {
    let src = r#"
        pub contract Runnable {
            fn run(self);
        }
        pub class Task_ {}
        impl Runnable for Task_ {
            fn run(self) {}
        }
        pub fn make_runnable() -> Runnable {
            return new Task_{};
        }
    "#;
    let (_ast, diags) = typecheck_src(src);
    assert!(
        has_no_errors(&diags),
        "expected no errors for contract return type, got: {:?}",
        diags
    );
}

// =========================================================
// Contract method resolution tests (Phase 84-02)
// =========================================================

#[test]
fn test_contract_method_call_on_receiver() {
    let src = r#"
        pub contract Movable {
            fn move_(self);
            fn speed(self) -> int;
        }
        pub class Cat {}
        impl Movable for Cat {
            fn move_(self) {}
            fn speed(self) -> int { return 5; }
        }
        pub fn main() {
            let m: Movable = new Cat{};
            m.move_();
            let s: int = m.speed();
        }
    "#;
    let (_ast, diags) = typecheck_src(src);
    assert!(
        has_no_errors(&diags),
        "expected no errors for contract method call, got: {:?}",
        diags
    );
}

#[test]
fn test_contract_method_call_unknown_method() {
    let src = r#"
        pub contract Movable {
            fn move_(self);
        }
        pub class Cat {}
        impl Movable for Cat {
            fn move_(self) {}
        }
        pub fn main() {
            let m: Movable = new Cat{};
            m.fly();
        }
    "#;
    let (_ast, diags) = typecheck_src(src);
    assert!(
        has_error(&diags, "E0106"),
        "expected E0106 for unknown method on contract, got: {:?}",
        diags
    );
}

#[test]
fn test_contract_method_call_with_args() {
    let src = r#"
        pub contract Adder {
            fn add(self, x: int) -> int;
        }
        pub class Counter { value: int }
        impl Adder for Counter {
            fn add(self, x: int) -> int { return self.value + x; }
        }
        pub fn main() {
            let a: Adder = new Counter{ value: 0 };
            let result: int = a.add(5);
        }
    "#;
    let (_ast, diags) = typecheck_src(src);
    assert!(
        has_no_errors(&diags),
        "expected no errors for contract method with args, got: {:?}",
        diags
    );
}

// =========================================================
// Repro script tests (Phase 85 - EMIT-04)
// =========================================================

#[test]
fn test_contract_receiver_repro_complete_impl() {
    // EMIT-04: The complete-impl path of the repro script compiles without errors.
    // c.implementedFunc() on a contract-typed receiver should type-check and
    // emit correctly (CALL_VIRT emission verified separately in emit_body_tests).
    let src = r#"
        pub contract MyContract {
            fn implementedFunc(self);
        }
        pub class MyClass {}
        impl MyContract for MyClass {
            fn implementedFunc(self) {}
        }
        pub fn main() {
            let c: MyContract = new MyClass{};
            c.implementedFunc();
        }
    "#;
    let (_ast, diags) = typecheck_src(src);
    assert!(
        has_no_errors(&diags),
        "complete impl repro script should compile without errors, got: {:?}",
        diags
    );
}

#[test]
fn test_contract_receiver_repro_incomplete_impl() {
    // EMIT-04: The incomplete-impl path of the repro script catches E0123.
    // notImplementedFunc is NOT implemented by MyClass, so calling it
    // on a MyContract-typed receiver should produce E0123.
    let src = r#"
        pub contract MyContract {
            fn implementedFunc(self);
            fn notImplementedFunc(self);
        }
        pub class MyClass {}
        impl MyContract for MyClass {
            fn implementedFunc(self) {}
        }
        pub fn main() {
            let c: MyContract = new MyClass{};
            c.notImplementedFunc();
        }
    "#;
    let (_ast, diags) = typecheck_src(src);
    assert!(
        has_error(&diags, "E0123"),
        "incomplete impl repro script should produce E0123, got: {:?}",
        diags
    );
}

// =========================================================
// Reflection — typeof type checking (COMP-04, COMP-05)
// =========================================================

/// typeof(x) on a primitive type-checks without errors
#[test]
fn typeof_primitive_type() {
    let (_ast, diags) = typecheck_src("fn test(x: int) { typeof(x); }");
    assert!(has_no_errors(&diags), "errors: {:?}", diags);
}

/// typeof(f) on a struct variable type-checks without errors
#[test]
fn typeof_struct_type() {
    let (_ast, diags) = typecheck_src("struct Foo { x: int } fn test(f: Foo) { typeof(f); }");
    assert!(has_no_errors(&diags), "errors: {:?}", diags);
}

/// typeof(x) + 1 produces a type error (ReflectionType cannot be added to int)
#[test]
fn typeof_type_error_on_arithmetic() {
    let (_ast, diags) = typecheck_src("fn test(x: int) { let t = typeof(x) + 1; }");
    assert!(
        diags
            .iter()
            .any(|d| d.severity == writ_diagnostics::Severity::Error),
        "expected a type error for typeof(x) + 1, got: {:?}",
        diags
    );
}

/// typeof result is TyKind::ReflectionType — display shows "Type"
#[test]
fn typeof_result_is_reflection_type() {
    use writ_compiler::check::ty::TyKind;

    let src = "fn test(x: int) { typeof(x); }";
    let (items, _) = writ_parser::parse(src);
    let items = items.expect("parse returned None");
    let (ast, _) = writ_compiler::lower::lower(items);
    let file_id = writ_diagnostics::FileId(0);
    let asts: Vec<(writ_diagnostics::FileId, &writ_compiler::ast::Ast)> = vec![(file_id, &ast)];
    let file_paths: Vec<(writ_diagnostics::FileId, &str)> = vec![(file_id, "src/test.writ")];
    let (resolved, _) = writ_compiler::resolve::resolve(&asts, &file_paths, &[]);
    let (typed_ast, interner, _type_env, diags) =
        writ_compiler::check::typecheck(resolved, &asts, &[]);

    assert!(has_no_errors(&diags), "errors: {:?}", diags);

    // Inspect the typed expression directly. Interner indices are intentionally
    // opaque and may move as more structural types are preserved.
    let reflection_ty = typed_ast
        .decls
        .iter()
        .find_map(|decl| match decl {
            TypedDecl::Fn {
                body: TypedExpr::Block { stmts, .. },
                ..
            } => stmts.iter().find_map(|stmt| match stmt {
                TypedStmt::Expr { expr, .. } => Some(expr.ty()),
                _ => None,
            }),
            _ => None,
        })
        .expect("typeof expression must be present in typed IR");
    assert!(matches!(
        interner.kind(reflection_ty),
        TyKind::ReflectionType(_)
    ));
    assert_eq!(
        interner.display(reflection_ty),
        "Type",
        "ReflectionType should display as 'Type'"
    );
}

/// typeof(d) where d is declared as a class variable — typeof uses static type (Animal), not runtime type
#[test]
fn typeof_static_type_not_dynamic() {
    // typeof(d) should type-check without errors; it uses d's declared (static) type
    let src = r#"
        class Animal {}
        fn test(d: Animal) {
            typeof(d);
        }
    "#;
    let (_ast, diags) = typecheck_src(src);
    assert!(has_no_errors(&diags), "errors: {:?}", diags);
}

// =========================================================
// Full program test
// =========================================================

#[test]
fn full_program_typecheck() {
    let (_ast, diags) = typecheck_src(
        "pub struct Item { pub name: string, pub weight: int }
         pub fn make_item() -> Item { new Item { name: \"sword\", weight: 5 } }
         pub fn heavy(item: Item) -> bool { item.weight > 10 }
         pub fn identity<T>(x: T) -> T { x }
         pub fn test() {
             let item = make_item();
             let name = item.name;
             let w: int = item.weight;
             let h = heavy(item);
             let r = identity(42);
             let a = [1, 2, 3];
             let b = true;
             if b { 1 } else { 2 };
         }",
    );
    assert!(has_no_errors(&diags), "errors: {:?}", diags);
}

// =========================================================
// Generic constraint bounds tests (Phase 115 — GEN-01..GEN-06)
// =========================================================

#[test]
fn generic_bound_not_satisfied_emits_e0103() {
    let (_ast, diags) = typecheck_src(
        r#"pub contract EqBound { fn equals() -> bool; }
           pub struct Foo { x: int }
           pub fn check_eq<T: EqBound>(a: T, b: T) -> bool { true }
           pub fn test() { check_eq(new Foo { x: 1 }, new Foo { x: 2 }); }"#,
    );
    assert!(
        has_error(&diags, "E0103"),
        "expected E0103, got: {:?}",
        diags
    );
}

#[test]
fn generic_single_bound_satisfied() {
    let (_ast, diags) = typecheck_src(
        r#"pub contract EqBound { fn equals() -> bool; }
           pub struct Bar { x: int }
           impl EqBound for Bar { fn equals() -> bool { true } }
           pub fn check_eq<T: EqBound>(a: T, b: T) -> bool { true }
           pub fn test() { check_eq(new Bar { x: 1 }, new Bar { x: 2 }); }"#,
    );
    assert!(
        has_no_errors(&diags),
        "expected no errors, got: {:?}",
        diags
    );
}

#[test]
fn generic_multi_bound_both_satisfied() {
    let (_ast, diags) = typecheck_src(
        r#"pub contract EqBound { fn equals() -> bool; }
           pub contract OrdBound { fn compare() -> int; }
           pub struct Pair { x: int }
           impl EqBound for Pair { fn equals() -> bool { true } }
           impl OrdBound for Pair { fn compare() -> int { 0 } }
           pub fn do_compare<T: EqBound + OrdBound>(a: T, b: T) -> bool { true }
           pub fn test() { do_compare(new Pair { x: 1 }, new Pair { x: 2 }); }"#,
    );
    assert!(
        has_no_errors(&diags),
        "expected no errors, got: {:?}",
        diags
    );
}

#[test]
fn generic_multi_bound_missing_one_emits_e0103() {
    let (_ast, diags) = typecheck_src(
        r#"pub contract EqBound { fn equals() -> bool; }
           pub contract OrdBound { fn compare() -> int; }
           pub struct Half { x: int }
           impl EqBound for Half { fn equals() -> bool { true } }
           pub fn do_compare<T: EqBound + OrdBound>(a: T, b: T) -> bool { true }
           pub fn test() { do_compare(new Half { x: 1 }, new Half { x: 2 }); }"#,
    );
    assert!(
        has_error(&diags, "E0103"),
        "expected E0103 for missing Ord, got: {:?}",
        diags
    );
}

#[test]
fn generic_bound_error_has_secondary_label() {
    let (_ast, diags) = typecheck_src(
        r#"pub contract EqBound { fn equals() -> bool; }
           pub struct Nope { x: int }
           pub fn check_eq<T: EqBound>(a: T, b: T) -> bool { true }
           pub fn test() { check_eq(new Nope { x: 1 }, new Nope { x: 2 }); }"#,
    );
    let e0103 = diags
        .iter()
        .find(|d| d.code == "E0103")
        .expect("expected E0103");
    assert!(
        !e0103.secondary_labels.is_empty(),
        "expected secondary label pointing to bound declaration"
    );
}

#[test]
fn generic_bound_error_has_help_suggestion() {
    let (_ast, diags) = typecheck_src(
        r#"pub contract EqBound { fn equals() -> bool; }
           pub struct Nope { x: int }
           pub fn check_eq<T: EqBound>(a: T, b: T) -> bool { true }
           pub fn test() { check_eq(new Nope { x: 1 }, new Nope { x: 2 }); }"#,
    );
    let e0103 = diags
        .iter()
        .find(|d| d.code == "E0103")
        .expect("expected E0103");
    assert!(
        e0103.help.contains("consider adding `impl"),
        "expected help suggestion, got: {:?}",
        e0103.help
    );
}
