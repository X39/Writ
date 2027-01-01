//! Type definition collection: struct, entity, enum, class.

use rustc_hash::FxHashMap;
use writ_diagnostics::{Diagnostic, FileId};

use crate::ast::Ast;
use crate::ast::decl::{AstStructMember, AstVisibility};
use crate::check::ty::TyInterner;
use crate::resolve::def_map::{DefId, DefMap, DefVis};

use crate::emit::metadata::{TypeDefKind, field_flags};
use crate::emit::module_builder::{ModuleBuilder, TypeDefHandle};

use super::encoding::{Names, emit_generics_for_typedef, encode_type_from_ast};
use super::lookup::{find_class_decl, find_entity_decl, find_enum_decl, find_struct_decl};

pub(super) fn collect_struct(
    def_id: DefId,
    def_map: &DefMap,
    asts: &[(FileId, &Ast)],
    interner: &TyInterner,
    builder: &mut ModuleBuilder,
    typedef_handles: &mut FxHashMap<DefId, TypeDefHandle>,
    _diags: &mut Vec<Diagnostic>,
) {
    let entry = def_map.get_entry(def_id);
    let names = Names {
        def_map,
        place: entry.place(),
    };
    let is_pub = matches!(entry.vis, DefVis::Pub);

    let handle = builder.add_typedef(
        &entry.name,
        &entry.namespace,
        TypeDefKind::Struct,
        if is_pub { 1 } else { 0 },
        Some(def_id),
    );
    typedef_handles.insert(def_id, handle);

    // Find AST struct and emit fields.
    if let Some(struct_decl) = find_struct_decl(asts, entry) {
        let _generic_map = super::build_generic_map(&entry.generics);
        for member in &struct_decl.members {
            match member {
                AstStructMember::Field(f) => {
                    let is_field_pub = matches!(f.vis, Some(AstVisibility::Pub));
                    let has_default = f.default.is_some();
                    let flags = field_flags(is_field_pub, has_default, false, f.is_mutable);
                    // Encode type signature as blob.
                    let type_blob =
                        encode_type_from_ast(&f.ty, interner, &entry.generics, names, builder);
                    builder.add_fielddef(handle, &f.name, type_blob, flags);
                }
                // A struct has none; those of a class are collected as an impl block.
                AstStructMember::OnHook { .. } => {}
            }
        }

        // Generics
        emit_generics_for_typedef(def_id, &entry.generics, handle, builder);
    }
}

pub(super) fn collect_entity(
    def_id: DefId,
    def_map: &DefMap,
    asts: &[(FileId, &Ast)],
    interner: &TyInterner,
    builder: &mut ModuleBuilder,
    typedef_handles: &mut FxHashMap<DefId, TypeDefHandle>,
    _diags: &mut Vec<Diagnostic>,
) {
    let entry = def_map.get_entry(def_id);
    let names = Names {
        def_map,
        place: entry.place(),
    };
    let is_pub = matches!(entry.vis, DefVis::Pub);

    let handle = builder.add_typedef(
        &entry.name,
        &entry.namespace,
        TypeDefKind::Entity,
        if is_pub { 1 } else { 0 },
        Some(def_id),
    );
    typedef_handles.insert(def_id, handle);

    if let Some(entity_decl) = find_entity_decl(asts, entry) {
        // Properties -> FieldDef
        for prop in &entity_decl.properties {
            let is_field_pub = matches!(prop.vis, Some(AstVisibility::Pub));
            let has_default = prop.default.is_some();
            let flags = field_flags(is_field_pub, has_default, false, prop.is_mutable);
            let type_blob =
                encode_type_from_ast(&prop.ty, interner, &entry.generics, names, builder);
            builder.add_fielddef(handle, &prop.name, type_blob, flags);
        }
        emit_generics_for_typedef(def_id, &entry.generics, handle, builder);
    }
}

pub(super) fn collect_enum(
    def_id: DefId,
    def_map: &DefMap,
    asts: &[(FileId, &Ast)],
    interner: &TyInterner,
    builder: &mut ModuleBuilder,
    typedef_handles: &mut FxHashMap<DefId, TypeDefHandle>,
    _diags: &mut Vec<Diagnostic>,
) {
    let entry = def_map.get_entry(def_id);
    let names = Names {
        def_map,
        place: entry.place(),
    };
    let is_pub = matches!(entry.vis, DefVis::Pub);

    let handle = builder.add_typedef(
        &entry.name,
        &entry.namespace,
        TypeDefKind::Enum,
        if is_pub { 1 } else { 0 },
        Some(def_id),
    );
    typedef_handles.insert(def_id, handle);

    if let Some(enum_decl) = find_enum_decl(asts, entry) {
        // Variant payload fields -> FieldDef
        for variant in &enum_decl.variants {
            let fields = variant.fields.iter().flatten();
            for field in fields {
                let type_blob =
                    encode_type_from_ast(&field.ty, interner, &entry.generics, names, builder);
                // Enum fields are implicitly pub (accessed by pattern matching).
                let flags = field_flags(true, false, false, false);
                builder.add_fielddef(handle, &field.name, type_blob, flags);
            }
            let count = variant.fields.as_ref().map_or(0, Vec::len) as u16;
            let flags = match variant.braces && count > 0 {
                true => writ_module::tables::VARIANT_FLAG_BRACES,
                false => 0,
            };
            builder.add_enum_variant(handle, &variant.name, count, flags);
        }

        emit_generics_for_typedef(def_id, &entry.generics, handle, builder);
    }
}

pub(super) fn collect_class(
    def_id: DefId,
    def_map: &DefMap,
    asts: &[(FileId, &Ast)],
    interner: &TyInterner,
    builder: &mut ModuleBuilder,
    typedef_handles: &mut FxHashMap<DefId, TypeDefHandle>,
    _diags: &mut Vec<Diagnostic>,
) {
    let entry = def_map.get_entry(def_id);
    let names = Names {
        def_map,
        place: entry.place(),
    };
    let is_pub = matches!(entry.vis, DefVis::Pub);

    let handle = builder.add_typedef(
        &entry.name,
        &entry.namespace,
        TypeDefKind::Class,
        if is_pub { 1 } else { 0 },
        Some(def_id),
    );
    typedef_handles.insert(def_id, handle);

    if let Some(class_decl) = find_class_decl(asts, entry) {
        let _generic_map = super::build_generic_map(&entry.generics);
        for member in &class_decl.members {
            match member {
                AstStructMember::Field(f) => {
                    let is_field_pub = matches!(f.vis, Some(AstVisibility::Pub));
                    let has_default = f.default.is_some();
                    let flags = field_flags(is_field_pub, has_default, false, f.is_mutable);
                    let type_blob =
                        encode_type_from_ast(&f.ty, interner, &entry.generics, names, builder);
                    builder.add_fielddef(handle, &f.name, type_blob, flags);
                }
                // A struct has none; those of a class are collected as an impl block.
                AstStructMember::OnHook { .. } => {}
            }
        }

        emit_generics_for_typedef(def_id, &entry.generics, handle, builder);
    }
}
