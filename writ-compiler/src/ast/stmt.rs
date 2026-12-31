use crate::ast::expr::AstExpr;
use crate::ast::types::AstType;
use chumsky::span::SimpleSpan;

/// All statement forms that survive lowering into the AST.
///
/// Key invariants:
/// - NO `DlgDecl` variant — dialogue is lowered to `Fn` before reaching the AST.
/// - YES `Transition` variant — dialogue tail-call intent survives lowering.
/// - `Atomic` survives as-is.
/// - YES `Error` variant for error recovery (R1).
/// - All data is owned (`String`, `Box<T>`, `Vec<T>`) — no `'src` lifetime.
/// - Every variant carries `span: SimpleSpan` — no exceptions.
#[derive(Debug, Clone, PartialEq)]
pub enum AstStmt {
    /// Variable declaration: `let [mut] name [: type] = expr;`
    Let {
        mutable: bool,
        name: String,
        name_span: SimpleSpan,
        ty: Option<AstType>,
        value: AstExpr,
        span: SimpleSpan,
    },
    /// Expression statement: `expr;`
    Expr { expr: AstExpr, span: SimpleSpan },
    /// For loop: `for name in expr { body }`
    For {
        binding: String,
        binding_span: SimpleSpan,
        iterable: AstExpr,
        body: Vec<AstStmt>,
        span: SimpleSpan,
    },
    /// While loop: `while condition { body }`
    While {
        condition: AstExpr,
        body: Vec<AstStmt>,
        span: SimpleSpan,
    },
    /// Break: `break [expr]`
    Break {
        value: Option<AstExpr>,
        span: SimpleSpan,
    },
    /// Continue
    Continue { span: SimpleSpan },
    /// Return: `return [expr]`
    Return {
        value: Option<AstExpr>,
        span: SimpleSpan,
    },
    /// Terminal dialogue transition: `-> target(args)`.
    Transition { call: AstExpr, span: SimpleSpan },
    /// Atomic block: `atomic { body }`
    Atomic {
        body: Vec<AstStmt>,
        span: SimpleSpan,
    },
    /// Error recovery sentinel
    Error { span: SimpleSpan },
}

impl AstStmt {
    /// Whether this is an expression whose value is dropped, because a semicolon
    /// follows it. The place of the statement then goes beyond the expression.
    pub fn drops_value(&self) -> bool {
        matches!(self, AstStmt::Expr { expr, span } if span.end > expr.span().end)
    }
}
