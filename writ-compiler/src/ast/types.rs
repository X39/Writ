use chumsky::span::SimpleSpan;

/// Lowered type representation.
///
/// Key invariants:
/// - NO `Nullable` variant — `T?` lowers to `Generic { name: "Option", args: [T] }` before reaching AST.
/// - Every variant carries `span: SimpleSpan` — no exceptions.
/// - All data is owned (`String`, `Box<T>`, `Vec<T>`) — no `'src` lifetime.
#[derive(Debug, Clone, PartialEq)]
pub enum AstType {
    /// Named type: `int`, `string`, `Guard`
    Named { name: String, span: SimpleSpan },
    /// Generic type: `Option<T>`, `List<T>`, `Result<A, B>`
    ///
    /// NOTE: `T?` lowers to `Generic { name: "Option", args: [T] }` — no Nullable variant.
    Generic {
        name: String,
        args: Vec<AstType>,
        span: SimpleSpan,
    },
    /// Array type: `T[]`
    Array {
        elem: Box<AstType>,
        span: SimpleSpan,
    },
    /// Function type: `fn(int, string) -> bool`
    Func {
        params: Vec<AstType>,
        ret: Option<Box<AstType>>,
        span: SimpleSpan,
    },
    /// Void type
    Void { span: SimpleSpan },
}

impl AstType {
    /// A declared type inside of its own declaration, such as `Spawner<T>`.
    pub fn with_parameters(
        name: &str,
        span: SimpleSpan,
        generics: &[super::decl::AstGenericParam],
    ) -> Self {
        let name = name.to_string();
        if generics.is_empty() {
            return Self::Named { name, span };
        }
        let args = generics.iter().map(|generic| Self::Named {
            name: generic.name.clone(),
            span: generic.name_span,
        });
        let args = args.collect();
        Self::Generic { name, args, span }
    }
}
