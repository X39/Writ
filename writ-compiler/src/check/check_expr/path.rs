//! Qualified path resolution during type checking.

use chumsky::span::SimpleSpan;

use super::super::env::EnumVariantSig;
use super::super::error::TypeError;
use super::super::ir::TypedExpr;
use super::super::ty::{Ty, TyKind};
use super::{CheckCtx, check_expr};
use crate::ast::expr::{AstArg, AstExpr, AstNewField};
use crate::resolve::def_map::DefKind;

pub(super) fn check_path(ctx: &mut CheckCtx, segments: &[String], span: SimpleSpan) -> TypedExpr {
    // Normalize root-qualified paths: lower/expr.rs encodes `::log` as
    // Path { segments: ["::log"] } (leading "::" prepended to first segment).
    // Strip the prefix before DefMap lookup so "::log" resolves to "log".
    let normalized_segments: Vec<String> = {
        let mut segs = segments.to_vec();
        if let Some(first) = segs.first_mut()
            && let Some(stripped) = first.strip_prefix("::")
        {
            *first = stripped.to_string();
        }
        segs
    };
    let fqn = normalized_segments.join("::");
    if let Some(def_id) = ctx.definition(&segments.join("::"), span) {
        let entry = ctx.def_map.get_entry(def_id);
        match entry.kind {
            DefKind::Fn | DefKind::ExternFn => {
                if let Some(sig) = ctx.type_env.fn_sigs.get(&def_id) {
                    let sig = sig.clone();
                    if entry.kind == DefKind::ExternFn {
                        let ty = super::ident::extern_as_value(ctx, &fqn, span);
                        return TypedExpr::Error { ty, span };
                    }
                    let (params, ret, _) = super::super::infer::instantiate_generic_fn(
                        &sig,
                        &mut ctx.interner,
                        &mut ctx.unify,
                    );
                    let ty = ctx.interner.func(params, ret);
                    return TypedExpr::GlobalRef {
                        ty,
                        span,
                        name: fqn,
                        def_id,
                    };
                }
            }
            DefKind::Const => {
                if let Some(&ty) = ctx.type_env.const_types.get(&def_id) {
                    return TypedExpr::GlobalRef {
                        ty,
                        span,
                        name: fqn,
                        def_id,
                    };
                }
            }
            DefKind::Global => {
                if let Some(&(ty, _)) = ctx.type_env.global_types.get(&def_id) {
                    return TypedExpr::GlobalRef {
                        ty,
                        span,
                        name: fqn,
                        def_id,
                    };
                }
            }
            _ => {}
        }
    }

    // Handle Option::None and Option::Some as constructor expressions.
    if normalized_segments.len() == 2 && normalized_segments[0] == "Option" {
        match normalized_segments[1].as_str() {
            "None" => {
                let infer_var = ctx.unify.new_var();
                let infer_ty = ctx.interner.intern(TyKind::Infer(infer_var));
                let opt_ty = ctx.interner.option(infer_ty);
                return TypedExpr::Var {
                    ty: opt_ty,
                    span,
                    name: "None".to_string(),
                };
            }
            "Some" => {
                // Return a function type fn(T) -> Option<T> for use as a callee.
                let infer_var = ctx.unify.new_var();
                let infer_ty = ctx.interner.intern(TyKind::Infer(infer_var));
                let opt_ty = ctx.interner.option(infer_ty);
                let fn_ty = ctx.interner.func(vec![infer_ty], opt_ty);
                return TypedExpr::Var {
                    ty: fn_ty,
                    span,
                    name: "Some".to_string(),
                };
            }
            _ => {}
        }
    }

    if let [result, variant] = &normalized_segments[..]
        && result == "Result"
        && matches!(variant.as_str(), "Ok" | "Err")
    {
        return super::ident::builtin_variant(ctx, variant, span)
            .expect("the variants of a result are built in");
    }

    // Try enum variant path like `Direction::North`
    if let Some(variant) = find_variant(ctx, segments) {
        if variant.sig.braces {
            let path = normalized_segments.join("::");
            let ty = ctx.emit_error(TypeError::VariantForm {
                form: variant.form(&path),
                variant: path,
                span,
                file: ctx.current_file,
            });
            return TypedExpr::Error { ty, span };
        }
        if variant.types.is_empty() {
            return TypedExpr::NewEnum {
                ty: variant.ty,
                span,
                tag: variant.tag,
                elements: Vec::new(),
            };
        }
        // A variant with data is a function that a call gives the data.
        return TypedExpr::Path {
            ty: ctx.interner.func(variant.types, variant.ty),
            span,
            segments: normalized_segments,
        };
    }

    // Truly unresolved: emit error
    let err_ty = ctx.emit_error(TypeError::UndefinedVariable {
        name: segments.join("::"),
        span,
        file: ctx.current_file,
    });
    TypedExpr::Error { ty: err_ty, span }
}

/// The segments of a path that starts at the root, as lowering writes them.
pub(super) fn rooted(full_name: &str) -> Vec<String> {
    let mut segments: Vec<_> = full_name.split("::").map(str::to_string).collect();
    segments[0].insert_str(0, "::");
    segments
}

/// A variant of an enum that is made here.
struct Variant {
    /// The enum, with open type arguments if it has type parameters.
    ty: Ty,
    tag: u16,
    /// The types of the fields, for these type arguments.
    types: Vec<Ty>,
    sig: EnumVariantSig,
}

impl Variant {
    /// How the variant is written.
    fn form(&self, path: &str) -> String {
        let names: Vec<_> = self.sig.fields.iter().map(|(name, _)| &name[..]).collect();
        variant_form(path, &names, self.types.len(), self.sig.braces)
    }
}

/// How a variant with fields of these names is written.
pub(super) fn variant_form(path: &str, names: &[&str], count: usize, braces: bool) -> String {
    let names = (0..count).map(|at| {
        names
            .get(at)
            .filter(|name| !name.is_empty())
            .unwrap_or(&"_")
    });
    let names = names.copied().collect::<Vec<_>>().join(", ");
    match (braces, count) {
        (_, 0) => path.to_string(),
        (true, _) => format!("{path} {{ {names} }}"),
        (false, _) => format!("{path}({names})"),
    }
}

fn find_variant(ctx: &mut CheckCtx, segments: &[String]) -> Option<Variant> {
    let (name, enum_path) = segments.split_last()?;
    if enum_path.is_empty() {
        return None;
    }
    let def_id = ctx.def_map.find(&enum_path.join("::"), ctx.place())?;
    let entry = ctx.def_map.get_entry(def_id);
    if !matches!(entry.kind, DefKind::Enum) {
        return None;
    }
    let variants = ctx.type_env.enum_variants.get(&def_id)?;
    let tag = variants.iter().position(|variant| variant.name == *name)?;
    let sig = variants[tag].clone();

    let base = ctx.interner.intern(TyKind::Enum(def_id));
    let args: Vec<_> = (0..entry.generics.len())
        .map(|_| {
            let var = ctx.unify.new_var();
            ctx.interner.intern(TyKind::Infer(var))
        })
        .collect();
    let types = sig.fields.iter().map(|(_, ty)| match args.is_empty() {
        true => *ty,
        false => super::super::infer::substitute(*ty, &args, &mut ctx.interner),
    });
    let types = types.collect();
    let ty = match args.is_empty() {
        true => base,
        false => {
            let (namespace, name) = (entry.namespace.clone(), entry.name.clone());
            ctx.interner.generic_instance(base, namespace, name, args)
        }
    };
    Some(Variant {
        ty,
        tag: tag as u16,
        types,
        sig,
    })
}

/// A variant with its fields in braces: `Shape::Label { text: "Exit", size: 12 }`.
pub(super) fn check_variant_in_braces(
    ctx: &mut CheckCtx,
    path: &AstExpr,
    fields: &[AstNewField],
    span: SimpleSpan,
) -> TypedExpr {
    let file = ctx.current_file;
    let segments = match path {
        AstExpr::Path { segments, .. } => segments.clone(),
        AstExpr::Ident { name, .. } => match ctx.def_map.imported_variant(name, ctx.place()) {
            Some(variant) => rooted(variant),
            None => vec![name.clone()],
        },
        _ => Vec::new(),
    };
    let written = segments.join("::");
    let written = written.trim_start_matches("::");
    let Some(variant) = find_variant(ctx, &segments) else {
        for field in fields {
            check_expr(ctx, &field.value);
        }
        let ty = ctx.emit_error(TypeError::NoVariant {
            name: written.to_string(),
            span: path.span(),
            file,
        });
        return TypedExpr::Error { ty, span };
    };
    if !variant.sig.braces {
        for field in fields {
            check_expr(ctx, &field.value);
        }
        let ty = ctx.emit_error(TypeError::VariantForm {
            variant: written.to_string(),
            form: variant.form(written),
            span,
            file,
        });
        return TypedExpr::Error { ty, span };
    }

    let names = &variant.sig.fields;
    let mut given: Vec<Option<(SimpleSpan, TypedExpr)>> = names.iter().map(|_| None).collect();
    for field in fields {
        let value = check_expr(ctx, &field.value);
        let Some(at) = names.iter().position(|(name, _)| *name == field.name) else {
            ctx.emit_error(TypeError::UnknownField {
                ty_name: written.to_string(),
                field_name: field.name.clone(),
                span: field.name_span,
                file,
            });
            continue;
        };
        if let Some((first_span, _)) = &given[at] {
            let first_span = *first_span;
            ctx.emit_error(TypeError::DuplicateConstructionField {
                field_name: field.name.clone(),
                first_span,
                duplicate_span: field.name_span,
                file,
            });
            continue;
        }
        ctx.check_assignable(
            variant.types[at],
            value.ty(),
            field.name_span,
            value.span(),
            Some(format!("in field `{}`", field.name)),
        );
        given[at] = Some((field.name_span, value));
    }
    let mut elements = Vec::with_capacity(given.len());
    for (one, (name, _)) in given.into_iter().zip(names) {
        match one {
            Some((_, value)) => elements.push(value),
            None => {
                ctx.emit_error(TypeError::MissingConstructionField {
                    type_name: written.to_string(),
                    field_name: name.clone(),
                    span,
                    file,
                });
            }
        }
    }
    TypedExpr::NewEnum {
        ty: ctx.unify.resolve_ty_deep(variant.ty, &mut ctx.interner),
        span,
        tag: variant.tag,
        elements,
    }
}

/// An argument can repeat the name of its field, but not use the name of another.
pub(super) fn check_argument_names(ctx: &mut CheckCtx, callee: &TypedExpr, args: &[AstArg]) {
    let Some((variant, _)) = called(ctx, callee) else {
        return;
    };
    let mut errors = Vec::new();
    for (arg, (expected, _)) in args.iter().zip(&variant.fields) {
        if let Some(found) = arg.name.as_ref().filter(|found| *found != expected) {
            errors.push(TypeError::VariantArgument {
                found: found.clone(),
                expected: Some(expected.clone()).filter(|name| !name.is_empty()),
                span: arg.span,
                file: ctx.current_file,
            });
        }
    }
    for error in errors {
        ctx.emit_error(error);
    }
}

/// The variant that a call of this path makes, if the path names a variant with data.
pub(super) fn called_variant(ctx: &CheckCtx, callee: &TypedExpr) -> Option<u16> {
    called(ctx, callee).map(|(_, tag)| tag)
}

fn called<'a>(ctx: &'a CheckCtx, callee: &TypedExpr) -> Option<(&'a EnumVariantSig, u16)> {
    let TypedExpr::Path { ty, segments, .. } = callee else {
        return None;
    };
    let TyKind::Func { ret, .. } = ctx.interner.kind(*ty) else {
        return None;
    };
    let TyKind::Enum(def_id) = ctx.interner.kind(*ret) else {
        return None;
    };
    let variants = ctx.type_env.enum_variants.get(def_id)?;
    let tag = variants
        .iter()
        .position(|one| Some(&one.name) == segments.last())?;
    Some((&variants[tag], tag as u16))
}
