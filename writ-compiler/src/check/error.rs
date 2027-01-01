//! Type error definitions and conversion to diagnostics.

use chumsky::span::SimpleSpan;
use writ_diagnostics::{Diagnostic, FileId, code};

/// Type errors produced during type checking.
#[derive(Debug, Clone)]
pub enum TypeError {
    TypeMismatch {
        expected: String,
        found: String,
        expected_span: SimpleSpan,
        found_span: SimpleSpan,
        file: FileId,
        help: Option<String>,
    },
    ArityMismatch {
        fn_name: String,
        expected: usize,
        found: usize,
        call_span: SimpleSpan,
        def_span: SimpleSpan,
        file: FileId,
    },
    UndefinedVariable {
        name: String,
        span: SimpleSpan,
        file: FileId,
    },
    UnsatisfiedBound {
        ty_name: String,
        bound_name: String,
        call_span: SimpleSpan,
        file: FileId,
        bound_decl_span: SimpleSpan,
        bound_decl_file: FileId,
    },
    NotCallable {
        ty_name: String,
        span: SimpleSpan,
        file: FileId,
    },
    NoEquality {
        ty_name: String,
        contract_name: String,
        span: SimpleSpan,
        file: FileId,
    },
    ExternAsValue {
        name: String,
        span: SimpleSpan,
        file: FileId,
    },
    CannotInferType {
        name: String,
        span: SimpleSpan,
        file: FileId,
    },
    UnknownField {
        ty_name: String,
        field_name: String,
        span: SimpleSpan,
        file: FileId,
    },
    ImmutableMutation {
        binding_name: String,
        binding_span: SimpleSpan,
        mutation_span: SimpleSpan,
        mutation_kind: String,
        file: FileId,
    },
    ImmutableFieldMutation {
        field_name: String,
        field_span: SimpleSpan,
        mutation_span: SimpleSpan,
        mutation_kind: String,
        file: FileId,
    },
    NonPlaceMutation {
        mutation_span: SimpleSpan,
        mutation_kind: String,
        file: FileId,
    },
    ImmutableReassignment {
        binding_name: String,
        binding_span: SimpleSpan,
        assignment_span: SimpleSpan,
        file: FileId,
    },
    MissingReturn {
        fn_name: String,
        expected_ty: String,
        fn_span: SimpleSpan,
        file: FileId,
    },
    OperatorNotImplemented {
        op: String,
        ty_name: String,
        span: SimpleSpan,
        file: FileId,
    },
    MissingContractImpl {
        ty_name: String,
        contract_name: String,
        span: SimpleSpan,
        file: FileId,
        suggestion: String,
    },
    QuestionOnNonOption {
        found_ty: String,
        span: SimpleSpan,
        file: FileId,
    },
    QuestionWrongContext {
        expected: String,
        actual: String,
        span: SimpleSpan,
        file: FileId,
    },
    TryOnNonResult {
        found_ty: String,
        span: SimpleSpan,
        file: FileId,
    },
    NonExhaustiveMatch {
        missing_variants: Vec<String>,
        match_span: SimpleSpan,
        file: FileId,
    },
    MissingConstructionField {
        type_name: String,
        field_name: String,
        span: SimpleSpan,
        file: FileId,
    },
    DuplicateConstructionField {
        field_name: String,
        first_span: SimpleSpan,
        duplicate_span: SimpleSpan,
        file: FileId,
    },
    /// A variant is made or matched in another form than the one of its declaration.
    VariantForm {
        variant: String,
        /// How it has to be written.
        form: String,
        span: SimpleSpan,
        file: FileId,
    },
    /// An argument names another field of a variant than the one at its place.
    VariantArgument {
        found: String,
        expected: Option<String>,
        span: SimpleSpan,
        file: FileId,
    },
    /// Something else than a variant before braces with fields.
    NoVariant {
        name: String,
        span: SimpleSpan,
        file: FileId,
    },
    /// A method with `self` is called on its type.
    NeedsValue {
        name: String,
        method: String,
        span: SimpleSpan,
        file: FileId,
    },
    PatternBindsTwice {
        name: String,
        span: SimpleSpan,
        file: FileId,
    },
    PatternMissesFields {
        fields: Vec<String>,
        span: SimpleSpan,
        file: FileId,
    },
    /// More than one `..` between parentheses, or one that is not there.
    MisplacedRest {
        span: SimpleSpan,
        file: FileId,
    },
    GetOrCreateWithoutDefault {
        type_name: String,
        field_name: String,
        span: SimpleSpan,
        file: FileId,
    },
    /// The value of a constant is not known while compiling.
    ValueNotConstant {
        reason: &'static str,
        span: SimpleSpan,
        file: FileId,
    },
    /// A start value reads a variable that gets its own one later.
    ReadBeforeStart {
        name: String,
        span: SimpleSpan,
        file: FileId,
    },
    /// `$ choice<Kind>` needs a type that fits (spec 1.14.4.2).
    NoChoiceKind {
        kind: String,
        reason: String,
        span: SimpleSpan,
        file: FileId,
    },
    /// The compiler gives this field its value.
    FilledByChoice {
        field: String,
        span: SimpleSpan,
        file: FileId,
    },
    /// `^n`, or a range without one of its ends, where there is no length to count with.
    OnlyInBrackets {
        what: &'static str,
        span: SimpleSpan,
        file: FileId,
    },
    /// `#key` after a text for a field that is no `Text`.
    KeyWithoutText {
        field: String,
        span: SimpleSpan,
        file: FileId,
    },
    /// An entity can only be made or found by its full type.
    EntityTypeNotFull {
        found: String,
        /// How many type arguments it needs and has, if that is the problem.
        counts: Option<(usize, usize)>,
        span: SimpleSpan,
        file: FileId,
    },
    /// An entity is indexed with something that is no component type.
    ComponentExpected {
        found: Option<String>,
        span: SimpleSpan,
        file: FileId,
    },
    /// Something in the handler of a `defer` would end the function or a loop around it.
    LeavesDefer {
        what: String,
        span: SimpleSpan,
        file: FileId,
    },
    /// The handler of a `defer` in a loop uses a variable that every round has anew.
    LoopVariableInDefer {
        name: String,
        span: SimpleSpan,
        file: FileId,
    },
    /// `Entity.findAll` or `Entity.getOrCreate` without a type that it can be asked for.
    EntityTypeExpected {
        method: String,
        /// The type that it got.
        found: Option<String>,
        span: SimpleSpan,
        file: FileId,
    },
    NotIterable {
        ty_name: String,
        span: SimpleSpan,
        file: FileId,
    },
    NoneWithoutAnnotation {
        span: SimpleSpan,
        file: FileId,
    },
    RecursiveStruct {
        /// The name of the struct that starts the cycle.
        struct_name: String,
        /// Human-readable description of the cycle chain.
        chain: String,
        span: SimpleSpan,
        file: FileId,
    },
    IncompleteContractImpl {
        ty_name: String,
        contract_name: String,
        missing_methods: Vec<String>,
        span: SimpleSpan,
        file: FileId,
    },
    AmbiguousOverload {
        fn_name: String,
        candidate_count: usize,
        call_span: SimpleSpan,
        file: FileId,
    },
    AmbiguousImpl {
        target_name: String,
        member_name: String,
        candidate_count: usize,
        span: SimpleSpan,
        file: FileId,
    },
    UnsupportedSpawnTarget {
        reason: String,
        span: SimpleSpan,
        file: FileId,
    },
    InvalidDialogueTransitionTarget {
        reason: String,
        span: SimpleSpan,
        file: FileId,
    },
}

impl From<TypeError> for Diagnostic {
    fn from(err: TypeError) -> Diagnostic {
        match err {
            TypeError::TypeMismatch {
                expected,
                found,
                expected_span,
                found_span,
                file,
                help,
            } => {
                let mut builder = Diagnostic::error(
                    code::E0100,
                    format!("type mismatch: expected `{}`, found `{}`", expected, found),
                )
                .with_primary(file, found_span, format!("found `{}` here", found))
                .with_secondary(
                    file,
                    expected_span,
                    format!("expected `{}`", expected),
                );

                if let Some(h) = help {
                    builder = builder.with_help(h);
                }
                builder.build()
            }
            TypeError::ArityMismatch {
                fn_name,
                expected,
                found,
                call_span,
                def_span,
                file,
            } => Diagnostic::error(
                code::E0101,
                format!(
                    "function `{}` expects {} argument(s), but {} were provided",
                    fn_name, expected, found
                ),
            )
            .with_primary(file, call_span, format!("{} argument(s) provided", found))
            .with_secondary(
                file,
                def_span,
                format!("`{}` defined with {} parameter(s)", fn_name, expected),
            )
            .build(),
            TypeError::UndefinedVariable { name, span, file } => {
                Diagnostic::error(code::E0102, format!("undefined variable `{}`", name))
                    .with_primary(file, span, "not found in this scope")
                    .build()
            }
            TypeError::UnsatisfiedBound {
                ty_name,
                bound_name,
                call_span,
                file,
                bound_decl_span,
                bound_decl_file,
            } => Diagnostic::error(
                code::E0103,
                format!(
                    "the contract bound `{}` is not satisfied for type `{}`",
                    bound_name, ty_name
                ),
            )
            .with_primary(file, call_span, "unsatisfied bound here")
            .with_secondary(
                bound_decl_file,
                bound_decl_span,
                format!("bound `{}` declared here", bound_name),
            )
            .with_help(format!(
                "consider adding `impl {} for {} {{ ... }}`",
                bound_name, ty_name
            ))
            .build(),
            TypeError::NotCallable {
                ty_name,
                span,
                file,
            } => Diagnostic::error(code::E0104, format!("type `{}` is not callable", ty_name))
                .with_primary(file, span, "not a function")
                .build(),
            TypeError::NoEquality {
                ty_name,
                contract_name,
                span,
                file,
            } => Diagnostic::error(
                code::E0102,
                format!("values of type `{ty_name}` have no `==`"),
            )
            .with_primary(file, span, "compared here")
            .with_help(format!(
                "the contract `{contract_name}` would have to declare `operator ==`"
            ))
            .build(),
            TypeError::ExternAsValue { name, span, file } => Diagnostic::error(
                code::E0104,
                format!("the extern function `{name}` can only be called, it is no value"),
            )
            .with_primary(file, span, "used as a value")
            .with_help("write a function that calls it, such as `fn() { ... }`")
            .build(),
            TypeError::CannotInferType { name, span, file } => {
                Diagnostic::error(code::E0105, format!("cannot infer type for `{}`", name))
                    .with_primary(file, span, "type annotation needed")
                    .build()
            }
            TypeError::UnknownField {
                ty_name,
                field_name,
                span,
                file,
            } => Diagnostic::error(
                code::E0106,
                format!("type `{}` has no field `{}`", ty_name, field_name),
            )
            .with_primary(file, span, "unknown field")
            .build(),
            TypeError::ImmutableMutation {
                binding_name,
                binding_span,
                mutation_span,
                mutation_kind,
                file,
            } => Diagnostic::error(
                code::E0107,
                format!(
                    "cannot {} on immutable binding `{}`",
                    mutation_kind, binding_name
                ),
            )
            .with_primary(file, mutation_span, format!("{} here", mutation_kind))
            .with_secondary(
                file,
                binding_span,
                format!("`{}` declared as immutable", binding_name),
            )
            .with_help(format!("consider changing to `let mut {}`", binding_name))
            .build(),
            TypeError::ImmutableFieldMutation {
                field_name,
                field_span,
                mutation_span,
                mutation_kind,
                file,
            } => Diagnostic::error(
                code::E0107,
                format!(
                    "cannot {} through read-only field `{}`",
                    mutation_kind, field_name
                ),
            )
            .with_primary(file, mutation_span, format!("{} here", mutation_kind))
            .with_secondary(file, field_span, format!("`{}` is read-only", field_name))
            .with_help(format!(
                "declare the field as `mut {}` if post-construction mutation is intended",
                field_name
            ))
            .build(),
            TypeError::NonPlaceMutation {
                mutation_span,
                mutation_kind,
                file,
            } => Diagnostic::error(
                code::E0107,
                format!("cannot {} on a temporary or non-mutable value", mutation_kind),
            )
            .with_primary(file, mutation_span, "a mutable place is required here")
            .with_help("bind the value with `let mut` before mutating it".to_string())
            .build(),
            TypeError::ImmutableReassignment {
                binding_name,
                binding_span,
                assignment_span,
                file,
            } => Diagnostic::error(
                code::E0108,
                format!("cannot assign to immutable binding `{}`", binding_name),
            )
            .with_primary(file, assignment_span, "assignment here")
            .with_secondary(
                file,
                binding_span,
                format!("`{}` declared as immutable", binding_name),
            )
            .with_help(format!("consider changing to `let mut {}`", binding_name))
            .build(),
            TypeError::MissingReturn {
                fn_name,
                expected_ty,
                fn_span,
                file,
            } => Diagnostic::error(
                code::E0109,
                format!(
                    "function `{}` must return `{}` on all code paths",
                    fn_name, expected_ty
                ),
            )
            .with_primary(file, fn_span, "missing return value")
            .build(),
            TypeError::OperatorNotImplemented {
                op,
                ty_name,
                span,
                file,
            } => Diagnostic::error(
                code::E0111,
                format!("cannot apply operator `{}` to type `{}`", op, ty_name),
            )
            .with_primary(file, span, "operator not supported")
            .build(),
            TypeError::MissingContractImpl {
                ty_name,
                contract_name,
                span,
                file,
                suggestion,
            } => Diagnostic::error(
                code::E0112,
                format!(
                    "type `{}` does not implement contract `{}`",
                    ty_name, contract_name
                ),
            )
            .with_primary(file, span, "missing implementation")
            .with_help(suggestion)
            .build(),
            TypeError::QuestionOnNonOption {
                found_ty,
                span,
                file,
            } => Diagnostic::error(
                code::E0113,
                format!("`?` operator requires `Option<T>`, found `{}`", found_ty),
            )
            .with_primary(file, span, "not an Option type")
            .build(),
            TypeError::QuestionWrongContext {
                expected,
                actual,
                span,
                file,
            } => Diagnostic::error(
                code::E0114,
                format!(
                    "`?` operator requires enclosing function to return `{}`, but it returns `{}`",
                    expected, actual
                ),
            )
            .with_primary(file, span, "? used here")
            .build(),
            TypeError::TryOnNonResult {
                found_ty,
                span,
                file,
            } => Diagnostic::error(
                code::E0115,
                format!("`try` requires `Result<T, E>`, found `{}`", found_ty),
            )
            .with_primary(file, span, "not a Result type")
            .build(),
            TypeError::NonExhaustiveMatch {
                missing_variants,
                match_span,
                file,
            } => Diagnostic::error(
                code::E0116,
                format!(
                    "non-exhaustive match: missing variant(s) {}",
                    missing_variants
                        .iter()
                        .map(|v| format!("`{}`", v))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            )
            .with_primary(file, match_span, "non-exhaustive match")
            .build(),
            TypeError::MissingConstructionField {
                type_name,
                field_name,
                span,
                file,
            } => Diagnostic::error(
                code::E0117,
                format!(
                    "missing field `{}` in construction of `{}`",
                    field_name, type_name
                ),
            )
            .with_primary(file, span, format!("missing `{}`", field_name))
            .build(),
            TypeError::DuplicateConstructionField {
                field_name,
                first_span,
                duplicate_span,
                file,
            } => Diagnostic::error(
                code::E0128,
                format!("field `{}` is initialized more than once", field_name),
            )
            .with_primary(file, duplicate_span, "duplicate initializer")
            .with_secondary(file, first_span, "first initialized here")
            .build(),
            TypeError::VariantForm {
                variant,
                form,
                span,
                file,
            } => {
                let message = format!("`{variant}` is not declared in this form");
                Diagnostic::error(code::E0143, message)
                    .with_primary(file, span, format!("this is written `{form}`"))
                    .build()
            }
            TypeError::VariantArgument {
                found,
                expected,
                span,
                file,
            } => {
                let message = format!("this argument is not for the field `{found}`");
                let place = match expected {
                    Some(expected) => format!("the field at this place is `{expected}`"),
                    None => "the field at this place has no name".to_string(),
                };
                Diagnostic::error(code::E0143, message)
                    .with_primary(file, span, place)
                    .build()
            }
            TypeError::NoVariant { name, span, file } => {
                let message = format!("`{name}` is no variant of an enum");
                Diagnostic::error(code::E0143, message)
                    .with_primary(file, span, "only a variant can stand before the fields")
                    .with_help("write `new` before the type of a struct, a class or an entity")
                    .build()
            }
            TypeError::NeedsValue {
                name,
                method,
                span,
                file,
            } => Diagnostic::error(code::E0110, format!("`{name}` needs a value"))
                .with_primary(file, span, "this function takes `self`")
                .with_help(format!("call it on a value: `value.{method}(...)`"))
                .build(),
            TypeError::PatternBindsTwice { name, span, file } => {
                let message = format!("the pattern binds `{name}` more than once");
                Diagnostic::error(code::E0144, message)
                    .with_primary(file, span, "the names have to differ")
                    .build()
            }
            TypeError::PatternMissesFields { fields, span, file } => {
                let fields: Vec<_> = fields.iter().map(|name| format!("`{name}`")).collect();
                let message = format!("the pattern does not name {}", fields.join(", "));
                Diagnostic::error(code::E0144, message)
                    .with_primary(file, span, "fields are missing here")
                    .with_help("write `..` at the end to leave out the other fields")
                    .build()
            }
            TypeError::MisplacedRest { span, file } => {
                let message = "`..` can stand once between the parentheses of a variant";
                Diagnostic::error(code::E0144, message)
                    .with_primary(file, span, "another one cannot be here")
                    .build()
            }
            TypeError::ValueNotConstant { reason, span, file } => {
                let message = "the value of a constant must be known while compiling";
                Diagnostic::error(code::E0136, message)
                    .with_primary(file, span, reason)
                    .with_help("use `global mut` for a value that is worked out while running")
                    .build()
            }
            TypeError::ReadBeforeStart { name, span, file } => {
                let message = format!("`{name}` has no value yet when this start value is worked out");
                Diagnostic::error(code::E0137, message)
                    .with_primary(file, span, "read too early")
                    .with_help(format!("declare `{name}` above, since variables start in the order in which they are written"))
                    .build()
            }
            TypeError::NoChoiceKind {
                kind,
                reason,
                span,
                file,
            } => Diagnostic::error(code::E0138, format!("`{kind}` is no kind of choice"))
                .with_primary(file, span, reason)
                .with_help("a kind implements `ChoiceKind` and has a field `options`, an array of its type of option, which has `label: Text` and `body: fn() -> Option<fn()>`")
                .build(),
            TypeError::FilledByChoice { field, span, file } => {
                let message = format!("the choice itself gives `{field}` its value");
                Diagnostic::error(code::E0139, message)
                    .with_primary(file, span, "this cannot be given in parentheses")
                    .build()
            }
            TypeError::OnlyInBrackets { what, span, file } => {
                let message = format!("{what} can only be inside `[]` of an array or a string");
                Diagnostic::error(code::E0141, message)
                    .with_primary(file, span, "there is no length to count with here")
                    .build()
            }
            TypeError::KeyWithoutText { field, span, file } => {
                let message = format!("`{field}` is no `Text`, so its value has no localization key");
                Diagnostic::error(code::E0140, message)
                    .with_primary(file, span, "for a text for the player only")
                    .with_help(format!("remove the key, or declare `{field}: Text`"))
                    .build()
            }
            TypeError::EntityTypeNotFull {
                found,
                counts,
                span,
                file,
            } => {
                let (message, help) = match counts {
                    Some((needed, given)) => (
                        format!("`{found}` has {given} type arguments, but needs {needed}"),
                        "the type arguments belong to the type of the entity, as in `Spawner<Wolf>`",
                    ),
                    None => (
                        format!("`{found}` contains a type parameter, so the host could not be told the type of the entity"),
                        "make or find the entity where its full type is known, and give it to this code",
                    ),
                };
                Diagnostic::error(code::E0135, message)
                    .with_primary(file, span, "the full type is needed here")
                    .with_help(help)
                    .build()
            }
            TypeError::ComponentExpected { found, span, file } => {
                let message = match found {
                    Some(found) => format!("there is no component type `{found}`"),
                    None => "an entity is indexed with a component type".to_string(),
                };
                Diagnostic::error(code::E0134, message)
                    .with_primary(file, span, "which component?")
                    .with_help("name the type, as in `guard[Health]`")
                    .build()
            }
            TypeError::LeavesDefer { what, span, file } => {
                let message = format!("`{what}` cannot leave the block of a `defer`");
                Diagnostic::error(code::E0132, message)
                    .with_primary(file, span, "the function is ending already")
                    .with_help("handle this case inside of the block, or in a function of its own")
                    .build()
            }
            TypeError::LoopVariableInDefer { name, span, file } => {
                let message = format!("a `defer` cannot use `{name}`, which every round of the loop around it has anew");
                Diagnostic::error(code::E0133, message)
                    .with_primary(file, span, "the block runs when the function ends, after all rounds")
                    .with_help("move the body of the loop into a function of its own, where `defer` runs at the end of each call")
                    .build()
            }
            TypeError::EntityTypeExpected {
                method,
                found,
                span,
                file,
            } => {
                let message = match found {
                    Some(found) => {
                        format!("`Entity.{method}` needs an entity type, but `{found}` is none")
                    }
                    None => format!("`Entity.{method}` needs an entity type"),
                };
                let help = format!("name the type, as in `Entity.{method}<Guard>()`");
                Diagnostic::error(code::E0131, message)
                    .with_primary(file, span, "of which entities?")
                    .with_help(help)
                    .build()
            }
            TypeError::GetOrCreateWithoutDefault {
                type_name,
                field_name,
                span,
                file,
            } => {
                let message = format!(
                    "`Entity.getOrCreate<{type_name}>()` needs a default for every field, but `{field_name}` has none"
                );
                Diagnostic::error(code::E0130, message)
                    .with_primary(file, span, "with which value should it start?")
                    .with_help(format!("give `{field_name}` a default, or make the entity with `new {type_name}`"))
                    .build()
            }
            TypeError::NotIterable {
                ty_name,
                span,
                file,
            } => Diagnostic::error(code::E0118, format!("type `{}` is not iterable", ty_name))
                .with_primary(file, span, "not iterable")
                .build(),
            TypeError::NoneWithoutAnnotation { span, file } => Diagnostic::error(
                code::E0120,
                "cannot infer type for `None` -- add a type annotation: `let x: T? = None`"
                    .to_string(),
            )
            .with_primary(file, span, "type annotation needed")
            .build(),
            TypeError::RecursiveStruct {
                struct_name,
                chain,
                span,
                file,
            } => Diagnostic::error(
                code::E0121,
                format!(
                    "recursive struct `{}` has infinite size: {}",
                    struct_name, chain
                ),
            )
            .with_primary(file, span, "recursive struct defined here")
            .with_help(
                "consider using `class` instead of `struct` for reference semantics".to_string(),
            )
            .build(),
            TypeError::IncompleteContractImpl {
                ty_name,
                contract_name,
                missing_methods,
                span,
                file,
            } => Diagnostic::error(
                code::E0123,
                format!(
                    "incomplete implementation of contract `{}` for `{}`",
                    contract_name, ty_name
                ),
            )
            .with_primary(file, span, "impl block defined here")
            .with_help(format!("missing methods: {}", missing_methods.join(", ")))
            .build(),
            TypeError::AmbiguousOverload {
                fn_name,
                candidate_count,
                call_span,
                file,
            } => Diagnostic::error(
                code::E0124,
                format!(
                    "ambiguous call to overloaded function `{}`: {} candidates match",
                    fn_name, candidate_count
                ),
            )
            .with_primary(file, call_span, "ambiguous call")
            .with_help("add explicit type annotations to disambiguate")
            .build(),
            TypeError::AmbiguousImpl {
                target_name,
                member_name,
                candidate_count,
                span,
                file,
            } => Diagnostic::error(
                code::E0125,
                format!(
                    "ambiguous implementation of `{member_name}` for `{target_name}`: {candidate_count} candidates match"
                ),
            )
            .with_primary(file, span, "overlapping implementations match here")
            .with_help("remove or narrow one of the overlapping impl blocks")
            .build(),
            TypeError::UnsupportedSpawnTarget { reason, span, file } => Diagnostic::error(
                code::E0126,
                format!("unsupported spawn target: {reason}"),
            )
            .with_primary(file, span, "this expression cannot start a task")
            .with_help(
                "spawn a direct bytecode function or a method on a concrete struct, class, entity, or enum",
            )
            .build(),
            TypeError::InvalidDialogueTransitionTarget { reason, span, file } => {
                Diagnostic::error(
                    code::E0127,
                    format!("invalid dialogue transition target: {reason}"),
                )
                .with_primary(file, span, "this transition does not target a dialogue")
                .with_help("use `->` with the name of a `dlg` declaration")
                .build()
            }
        }
    }
}
