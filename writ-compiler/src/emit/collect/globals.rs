//! Const and global definition collection.

use writ_diagnostics::FileId;

use crate::ast::Ast;
use crate::check::ty::{Ty, TyInterner};
use crate::resolve::def_map::{DefId, DefMap, DefVis};

use crate::emit::metadata::{HookKind, MetadataToken, TableId, method_flags};
use crate::emit::module_builder::ModuleBuilder;
use crate::emit::type_sig::encode_method_sig;

use super::encoding::{Names, encode_type_from_ast};
use super::lookup::{find_const_decl, find_global_decl};

const IS_PUB: u16 = 1;
const IS_CONST: u16 = 1 << 1;
const IS_MUTABLE: u16 = 1 << 2;

/// Add a constant or variable, and the method that gives its start value.
pub(super) fn collect_global(
    def_id: DefId,
    ty: Ty,
    def_map: &DefMap,
    asts: &[(FileId, &Ast)],
    interner: &TyInterner,
    builder: &mut ModuleBuilder,
) {
    let entry = def_map.get_entry(def_id);
    let names = Names {
        def_map,
        place: entry.place(),
    };
    let constant = find_const_decl(asts, entry).map(|found| (&found.ty, IS_CONST));
    let global = find_global_decl(asts, entry).map(|found| (&found.ty, IS_MUTABLE));
    let Some((declared, kind)) = constant.or(global) else {
        return;
    };
    let type_blob = encode_type_from_ast(declared, interner, &entry.generics, names, builder);
    let visible = if matches!(entry.vis, DefVis::Pub) {
        IS_PUB
    } else {
        0
    };

    let def_tokens = builder.def_token_map.clone();
    let token_for = |id| def_tokens.get(&id).copied().unwrap_or(MetadataToken::NULL);
    let signature = encode_method_sig(&[], ty, interner, &token_for, &mut builder.blob_heap);
    let flags = method_flags(false, true, false, HookKind::None);
    // No script can call this name. The definition finds the body for the method, and the
    // token of the definition itself stays that of the GlobalDef row.
    let name = format!("value {}", entry.name);
    let method = builder.add_methoddef(None, &name, signature, flags, Some(def_id), 0);
    let init = MetadataToken::new(TableId::MethodDef, (method.0 + 1) as u32);
    builder.add_global_def(&entry.name, type_blob, visible | kind, init, Some(def_id));
}
