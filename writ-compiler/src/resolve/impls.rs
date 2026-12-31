//! The impl blocks behind the `Impl` definitions of a program.

use std::borrow::Cow;

use writ_diagnostics::FileId;

use crate::ast::Ast;
use crate::ast::decl::{AstDecl, AstImplDecl};

use super::def_map::DefEntry;

/// Where the methods of an impl block are written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImplPlace {
    /// In an `impl` block.
    Block,
    /// In the declaration of their type.
    Type,
}

/// The methods that one `Impl` definition stands for.
pub struct ImplBlock<'a> {
    pub decl: Cow<'a, AstImplDecl>,
    pub place: ImplPlace,
}

/// Find the impl block of a definition. The span tells them apart: the methods in an
/// entity have that of the entity.
pub fn find_impl_block<'a>(asts: &'a [(FileId, &Ast)], entry: &DefEntry) -> Option<ImplBlock<'a>> {
    let in_file = asts.iter().filter(|(file_id, _)| *file_id == entry.file_id);
    in_file
        .flat_map(|(_, ast)| &ast.items)
        .find_map(|decl| match decl {
            AstDecl::Impl(block) if block.span == entry.span => Some(ImplBlock {
                decl: Cow::Borrowed(block),
                place: ImplPlace::Block,
            }),
            AstDecl::Entity(entity) => {
                let block = entity.inherent_impl.as_ref()?;
                (block.span == entry.span).then_some(ImplBlock {
                    decl: Cow::Borrowed(block),
                    place: ImplPlace::Type,
                })
            }
            _ => None,
        })
}
