pub mod decl;
pub mod expr;
pub mod stmt;
pub mod types;

pub use decl::AstDecl;
use decl::AstNamespaceDecl;
pub use expr::AstExpr;
pub use stmt::AstStmt;
pub use types::AstType;

/// The lowered AST: a flat list of top-level declarations.
/// No CST sugar variants. No `'src` lifetime.
#[derive(Debug, Clone, PartialEq)]
pub struct Ast {
    pub items: Vec<AstDecl>,
}

impl Ast {
    pub fn empty() -> Self {
        Self { items: Vec::new() }
    }

    /// All declarations of the file, also those inside of `namespace name { ... }`.
    pub fn decls(&self) -> Vec<&AstDecl> {
        let mut decls = Vec::new();
        let mut open = vec![self.items.iter()];
        while let Some(items) = open.last_mut() {
            match items.next() {
                Some(AstDecl::Namespace(AstNamespaceDecl::Block { items, .. })) => {
                    open.push(items.iter());
                }
                Some(decl) => decls.push(decl),
                None => {
                    open.pop();
                }
            }
        }
        decls
    }
}
