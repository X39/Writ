//! `new` struct/class/entity construction and array literal type checking.

use chumsky::span::SimpleSpan;

use super::super::env::{ComponentSig, FieldSig, LocalEnv};
use super::super::error::TypeError;
use super::super::ir::{TypedDecl, TypedExpr};
use super::super::ty::{Ty, TyKind};
use super::CheckCtx;
use super::check_expr;
use crate::ast::expr::{AstExpr, AstNewField};
use crate::ast::types::AstType;
use crate::resolve::def_map::DefId;
use writ_diagnostics::{Diagnostic, code};

pub(super) fn check_new_construction(
    ctx: &mut CheckCtx,
    ast_ty: &AstType,
    fields: &[AstNewField],
    span: SimpleSpan,
) -> TypedExpr {
    let resolved_ty = ctx.resolve_ast_type(ast_ty);

    if ctx.is_error(resolved_ty) {
        // Can't resolve the type
        return TypedExpr::Error {
            ty: ctx.interner.error(),
            span,
        };
    }

    let Some(target) = construction_target(ctx, resolved_ty, span) else {
        return TypedExpr::Error {
            ty: ctx.interner.error(),
            span,
        };
    };
    let given = fields.iter().map(|field| Given {
        name: field.name.clone(),
        name_span: field.name_span,
        value: check_expr(ctx, &field.value),
    });
    let given = given.collect();
    construct(ctx, resolved_ty, target, given, span)
}

/// A field of a new object and its value.
pub(super) struct Given {
    pub name: String,
    pub name_span: SimpleSpan,
    pub value: TypedExpr,
}

/// What `new` has to know of a type: its definition and its fields. For a type that cannot
/// be made it is an error.
pub(super) fn construction_target(
    ctx: &mut CheckCtx,
    resolved_ty: Ty,
    span: SimpleSpan,
) -> Option<(DefId, Vec<FieldSig>)> {
    let (def_id, mut expected_fields) = match ctx.interner.kind(resolved_ty).clone() {
        TyKind::Struct(did) => {
            let fields = ctx
                .type_env
                .struct_fields
                .get(&did)
                .cloned()
                .unwrap_or_default();
            (did, fields)
        }
        TyKind::Class(did) => {
            let fields = ctx
                .type_env
                .struct_fields
                .get(&did)
                .cloned()
                .unwrap_or_default();
            (did, fields)
        }
        TyKind::Entity(did) => {
            if !is_full_entity_type(ctx, resolved_ty, did, span) {
                return None;
            }
            let fields = ctx
                .type_env
                .entity_fields
                .get(&did)
                .cloned()
                .unwrap_or_default();
            (did, fields)
        }
        _ => {
            let ty_name = ctx.display_ty(resolved_ty);
            ctx.emit_error(TypeError::TypeMismatch {
                expected: "struct, class, or entity type".to_string(),
                found: ty_name,
                expected_span: span,
                found_span: span,
                file: ctx.current_file,
                help: Some("new requires a struct, class, or entity type".to_string()),
            });
            return None;
        }
    };

    // Generic fields contain GenericParam ordinals in TypeEnv. Substitute the
    // arguments preserved by the resolved nominal instance so construction and
    // later assignment share exactly the same concrete type identity.
    if let Some(type_args) = ctx
        .interner
        .generic_args(resolved_ty)
        .map(|args| args.to_vec())
    {
        for field in &mut expected_fields {
            field.ty = super::super::infer::substitute(field.ty, &type_args, &mut ctx.interner);
        }
    }

    Some((def_id, expected_fields))
}

/// Make an object of a type with these values. The other fields get their defaults.
pub(super) fn construct(
    ctx: &mut CheckCtx,
    resolved_ty: Ty,
    (def_id, expected_fields): (DefId, Vec<FieldSig>),
    given: Vec<Given>,
    span: SimpleSpan,
) -> TypedExpr {
    // Emit W0006 if the constructed type is deprecated and defined in a different file.
    if let Some(msg) = ctx.type_env.deprecated_items.get(&def_id) {
        let entry = ctx.def_map.get_entry(def_id);
        if entry.file_id != ctx.current_file {
            let type_name = entry.name.clone();
            let warning_msg = if msg.is_empty() {
                format!("`{}` is deprecated", type_name)
            } else {
                format!("`{}` is deprecated: {}", type_name, msg)
            };
            ctx.diags.push(
                Diagnostic::warning(code::W0006, warning_msg)
                    .with_primary(ctx.current_file, span, "deprecated type constructed here")
                    .build(),
            );
        }
    }

    // Check explicit initializers once, retaining only the first initializer
    // for each known field. The final TypedExpr::New is normalized below.
    let mut explicit_fields: Vec<(String, SimpleSpan, TypedExpr)> = Vec::new();
    for field in given {
        let typed_value = field.value;
        let value_ty = typed_value.ty();

        // Find this field in the expected fields
        let field_def = expected_fields
            .iter()
            .find(|field_sig| field_sig.name == field.name);

        if let Some(field_sig) = field_def {
            if let Some((_, first_span, _)) = explicit_fields
                .iter()
                .find(|(name, _, _)| name == &field.name)
            {
                ctx.diags.push(
                    TypeError::DuplicateConstructionField {
                        field_name: field.name.clone(),
                        first_span: *first_span,
                        duplicate_span: field.name_span,
                        file: ctx.current_file,
                    }
                    .into(),
                );
                continue;
            }

            // Check type compatibility
            ctx.check_assignable(
                field_sig.ty,
                value_ty,
                field.name_span,
                typed_value.span(),
                Some(format!("in field `{}`", field.name)),
            );
            explicit_fields.push((field.name.clone(), field.name_span, typed_value));
        } else {
            // Unknown field
            ctx.emit_error(TypeError::UnknownField {
                ty_name: ctx.display_ty(resolved_ty),
                field_name: field.name.clone(),
                span: field.name_span,
                file: ctx.current_file,
            });
        }
    }

    // Produce one initializer per declaration field, in declaration order.
    // Explicit values win over defaults. A construction with a missing value
    // always carries a diagnostic, so successful New nodes are complete.
    let mut typed_fields = Vec::with_capacity(expected_fields.len());
    for field in &expected_fields {
        if let Some(index) = explicit_fields
            .iter()
            .position(|(name, _, _)| name == &field.name)
        {
            let (_, _, value) = explicit_fields.remove(index);
            typed_fields.push((field.name.clone(), value));
            continue;
        }

        if field.has_default {
            let default = TypedExpr::FieldDefault {
                ty: field.ty,
                span,
                owner: def_id,
                field: field.name.clone(),
            };
            typed_fields.push((field.name.clone(), default));
        } else {
            ctx.diags.push(
                TypeError::MissingConstructionField {
                    type_name: ctx.display_ty(resolved_ty),
                    field_name: field.name.clone(),
                    span,
                    file: ctx.current_file,
                }
                .into(),
            );
        }
    }

    TypedExpr::New {
        ty: resolved_ty,
        span,
        target_def_id: def_id,
        fields: typed_fields,
    }
}

/// The host has to be told the type of an entity, so code cannot use its own type
/// parameters in it.
pub(super) fn is_full_entity_type(
    ctx: &mut CheckCtx,
    ty: Ty,
    def_id: DefId,
    span: SimpleSpan,
) -> bool {
    let args = ctx.interner.generic_args(ty).unwrap_or_default();
    let given = args.len();
    let is_open = args.iter().any(|&arg| ctx.interner.has_type_parameter(arg));
    let needed = ctx.def_map.get_entry(def_id).generics.len();
    if needed == given && !is_open {
        return true;
    }
    ctx.emit_error(TypeError::EntityTypeNotFull {
        found: ctx.display_ty(ty),
        counts: (needed != given).then_some((needed, given)),
        span,
        file: ctx.current_file,
    });
    false
}

/// Check the defaults of all fields of a type.
pub(in crate::check) fn check_field_defaults(ctx: &mut CheckCtx, owner: DefId) -> Vec<TypedDecl> {
    let types = ctx.type_env;
    let fields = types.struct_fields.get(&owner);
    let fields = fields
        .or_else(|| types.entity_fields.get(&owner))
        .or_else(|| types.component_fields.get(&owner));
    let mut defaults = Vec::new();
    for field in fields.into_iter().flatten() {
        let Some(default) = &field.default else {
            continue;
        };
        let value = check_default_in_declaration_scope(ctx, field, default);
        defaults.push(TypedDecl::FieldDefault {
            owner,
            component: None,
            field: field.name.clone(),
            ty: field.ty,
            value,
        });
    }
    let components = types.entity_components.get(&owner);
    for component in components.into_iter().flatten() {
        check_component_values(ctx, owner, component, &mut defaults);
    }
    defaults
}

/// Check the values that an entity type gives to one of its components with `use`.
fn check_component_values(
    ctx: &mut CheckCtx,
    owner: DefId,
    component: &ComponentSig,
    values: &mut Vec<TypedDecl>,
) {
    let entry = ctx.def_map.get_entry(owner);
    let Some(def_id) = component.def_id else {
        return;
    };
    let Some(fields) = ctx.type_env.component_fields.get(&def_id) else {
        return;
    };
    let mut seen: Vec<(&str, SimpleSpan)> = Vec::new();
    for (name, name_span, value) in &component.values {
        if let Some((_, first_span)) = seen.iter().find(|(own, _)| own == name) {
            ctx.emit_error(TypeError::DuplicateConstructionField {
                field_name: name.clone(),
                first_span: *first_span,
                duplicate_span: *name_span,
                file: entry.file_id,
            });
            continue;
        }
        seen.push((name, *name_span));
        let Some(field) = fields.iter().find(|field| field.name == *name) else {
            ctx.emit_error(TypeError::UnknownField {
                ty_name: component.name.clone(),
                field_name: name.clone(),
                span: *name_span,
                file: entry.file_id,
            });
            continue;
        };
        // The code belongs to the entity type.
        let field = FieldSig {
            span: *name_span,
            decl_file: entry.file_id,
            decl_namespace: entry.namespace.clone(),
            decl_generics: super::super::env_build::build_generic_map(&entry.generics),
            ..field.clone()
        };
        let value = check_default_in_declaration_scope(ctx, &field, value);
        values.push(TypedDecl::FieldDefault {
            owner,
            component: Some(def_id),
            field: field.name,
            ty: field.ty,
            value,
        });
    }
}

fn check_default_in_declaration_scope(
    ctx: &mut CheckCtx<'_>,
    field: &FieldSig,
    default: &AstExpr,
) -> TypedExpr {
    let caller_local_env = std::mem::replace(&mut ctx.local_env, LocalEnv::new());
    let caller_self_type = ctx.self_type.take();
    let caller_fn_ret = ctx.current_fn_ret.take();
    let caller_file = std::mem::replace(&mut ctx.current_file, field.decl_file);
    let caller_namespace =
        std::mem::replace(&mut ctx.current_namespace, field.decl_namespace.clone());
    let caller_generics = std::mem::replace(&mut ctx.current_generics, field.decl_generics.clone());
    let caller_bounds = std::mem::take(&mut ctx.current_bounds);

    let typed = check_expr(ctx, default);
    ctx.check_assignable(
        field.ty,
        typed.ty(),
        field.span,
        typed.span(),
        Some(format!("in default for field `{}`", field.name)),
    );
    // One value cannot fit every type that `T` may be.
    let found = ctx.unify.resolve_ty_deep(typed.ty(), &mut ctx.interner);
    let types = super::super::infer::match_type_pattern(field.ty, found, &ctx.interner);
    let fits = |(ordinal, ty): &(u32, _)| {
        matches!(ctx.interner.kind(*ty), TyKind::GenericParam(own) if own == ordinal)
            || ctx.is_error(*ty)
    };
    if !types.unwrap_or_default().iter().all(fits) {
        ctx.emit_error(TypeError::TypeMismatch {
            expected: ctx.display_ty(field.ty),
            found: ctx.display_ty(found),
            expected_span: field.span,
            found_span: typed.span(),
            file: ctx.current_file,
            help: Some(format!("in default for field `{}`", field.name)),
        });
    }

    ctx.local_env = caller_local_env;
    ctx.self_type = caller_self_type;
    ctx.current_fn_ret = caller_fn_ret;
    ctx.current_file = caller_file;
    ctx.current_namespace = caller_namespace;
    ctx.current_generics = caller_generics;
    ctx.current_bounds = caller_bounds;
    typed
}

pub(super) fn check_array_lit(
    ctx: &mut CheckCtx,
    elements: &[AstExpr],
    span: SimpleSpan,
) -> TypedExpr {
    if elements.is_empty() {
        // Empty array: infer element type later
        let var = ctx.unify.new_var();
        let elem_ty = ctx.interner.intern(TyKind::Infer(var));
        let array_ty = ctx.interner.array(elem_ty);
        return TypedExpr::ArrayLit {
            ty: array_ty,
            span,
            elements: Vec::new(),
        };
    }

    let typed_elements: Vec<TypedExpr> = elements.iter().map(|e| check_expr(ctx, e)).collect();

    // Unify all element types
    let first_ty = typed_elements[0].ty();
    let mut elem_ty = first_ty;
    for (i, te) in typed_elements.iter().enumerate().skip(1) {
        let ty = te.ty();
        if !ctx.is_error(elem_ty)
            && !ctx.is_error(ty)
            && ctx.unify.unify(elem_ty, ty, &mut ctx.interner).is_err()
        {
            ctx.emit_error(TypeError::TypeMismatch {
                expected: ctx.display_ty(elem_ty),
                found: ctx.display_ty(ty),
                expected_span: typed_elements[0].span(),
                found_span: te.span(),
                file: ctx.current_file,
                help: Some(format!("array element {} has different type", i)),
            });
            elem_ty = ctx.interner.error();
            break;
        }
    }

    let array_ty = ctx.interner.array(elem_ty);
    TypedExpr::ArrayLit {
        ty: array_ty,
        span,
        elements: typed_elements,
    }
}
