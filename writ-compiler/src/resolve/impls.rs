//! The impl blocks behind the `Impl` definitions of a program.

use std::borrow::Cow;

use writ_diagnostics::FileId;

use crate::ast::Ast;
use crate::ast::decl::{
    AstClassDecl, AstDecl, AstEntityDecl, AstFnDecl, AstFnParam, AstImplDecl, AstImplMember,
    AstStructMember,
};
use crate::ast::types::AstType;

use super::def_map::DefEntry;

/// Where the methods of an impl block are written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImplPlace {
    /// In an `impl` block.
    Block,
    /// In the declaration of their type.
    Type,
    /// Also there, as lifecycle hooks. Only the runtime and `new` can call these.
    Hooks,
}

/// The methods that one `Impl` definition stands for.
pub struct ImplBlock<'a> {
    pub decl: Cow<'a, AstImplDecl>,
    pub place: ImplPlace,
}

/// Find the impl block of a definition. The span tells them apart: the methods in an
/// entity have that of the entity, and lifecycle hooks that of the name of their type.
pub fn find_impl_block<'a>(asts: &'a [(FileId, &Ast)], entry: &DefEntry) -> Option<ImplBlock<'a>> {
    let in_file = asts.iter().filter(|(file_id, _)| *file_id == entry.file_id);
    in_file
        .flat_map(|(_, ast)| ast.decls())
        .find_map(|decl| match decl {
            AstDecl::Impl(block) if block.span == entry.span => Some(ImplBlock {
                decl: Cow::Borrowed(block),
                place: ImplPlace::Block,
            }),
            AstDecl::Entity(entity) if entity.name_span == entry.span => {
                hooks(hooks_of_entity(entity))
            }
            AstDecl::Class(class) if class.name_span == entry.span => hooks(hooks_of_class(class)),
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

fn hooks(decl: Option<AstImplDecl>) -> Option<ImplBlock<'static>> {
    Some(ImplBlock {
        decl: Cow::Owned(decl?),
        place: ImplPlace::Hooks,
    })
}

/// The lifecycle hooks of an entity as methods, if it has any.
pub fn hooks_of_entity(entity: &AstEntityDecl) -> Option<AstImplDecl> {
    let hooks = entity.hooks.iter().map(|hook| AstFnDecl {
        name: format!("on_{}", hook.contract),
        ..hook.method.clone()
    });
    let members: Vec<_> = hooks.map(AstImplMember::Fn).collect();
    (!members.is_empty()).then(|| AstImplDecl {
        generics: vec![],
        contract: None,
        target: AstType::Named {
            name: entity.name.clone(),
            span: entity.name_span,
        },
        members,
        span: entity.name_span,
    })
}

/// The lifecycle hooks of a class as methods, if it has any.
pub fn hooks_of_class(class: &AstClassDecl) -> Option<AstImplDecl> {
    let hooks = class.members.iter().filter_map(|member| match member {
        AstStructMember::OnHook {
            event,
            event_span,
            body,
            span,
        } => Some(AstFnDecl {
            attrs: vec![],
            vis: None,
            name: format!("on_{event}"),
            name_span: *event_span,
            generics: vec![],
            params: vec![AstFnParam::SelfParam {
                mutable: true,
                span: *event_span,
            }],
            return_type: None,
            body: body.clone(),
            span: *span,
            is_dialogue: false,
        }),
        AstStructMember::Field(_) => None,
    });
    let members: Vec<_> = hooks.map(AstImplMember::Fn).collect();
    let span = class.name_span;
    let name = class.name.clone();
    let target = if class.generics.is_empty() {
        AstType::Named { name, span }
    } else {
        let args = class.generics.iter().map(|generic| AstType::Named {
            name: generic.name.clone(),
            span: generic.name_span,
        });
        AstType::Generic {
            name,
            args: args.collect(),
            span,
        }
    };
    (!members.is_empty()).then(|| AstImplDecl {
        generics: class.generics.clone(),
        contract: None,
        target,
        members,
        span,
    })
}
