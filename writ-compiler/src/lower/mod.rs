pub mod context;
pub(crate) mod dialogue;
pub(crate) mod entity;
pub mod error;
pub(crate) mod expr;
pub(crate) mod fmt_string;
pub(crate) mod operator;
pub(crate) mod optional;
pub(crate) mod stmt;

use crate::ast::decl::{
    AstAttribute, AstAttributeArg, AstAttributeDecl, AstClassDecl, AstComponentDecl,
    AstComponentMember, AstConstDecl, AstContractDecl, AstContractMember, AstEnumDecl,
    AstEnumVariant, AstExternDecl, AstFnDecl, AstFnParam, AstFnSig, AstGenericParam, AstGlobalDecl,
    AstNamespaceDecl, AstOpSig, AstOpSymbol, AstParam, AstStructDecl, AstStructField,
    AstStructMember, AstUsingDecl, AstVisibility,
};
use crate::ast::{Ast, AstDecl};
use crate::lower::context::LoweringContext;
use crate::lower::dialogue::lower_dialogue;
use crate::lower::entity::lower_entity;
use crate::lower::error::LoweringError;
use crate::lower::expr::lower_expr;
use crate::lower::operator::lower_operator_impls;
use crate::lower::optional::lower_type;
use crate::lower::stmt::lower_stmt;
use chumsky::span::SimpleSpan;
use writ_parser::cst::{
    AttrArg, Attribute, AttributeDecl, ClassDecl, ClassMember, ComponentDecl, ComponentMember,
    ConstDecl, ContractDecl, ContractMember, EnumDecl, EnumVariant, ExternDecl, FnDecl, FnParam,
    FnSig, GenericParam, GlobalDecl, Item, NamespaceDecl, OpSig, OpSymbol, Param, Spanned,
    StructDecl, StructField, StructMember, UsingDecl, Visibility,
};

/// Lowers a CST item list to a simplified AST.
///
/// # Pass Ordering
///
/// Passes execute in this order (rationale: each pass's output is required
/// by subsequent passes):
///
/// 1. **Expression helpers** (invoked from inside structural passes, not top-level):
///    - `lower_optional` — `T?` → `Option<T>`, `null` → `Option::None` (type positions + null exprs)
///    - `lower_fmt_string` — `$"..."` → string concatenation with `.into<string>()` calls
///    - `lower_compound_assign` — `a += b` → `a = a + b` (mechanical expansion)
///    - `lower_operator` — operator decls → contract impl methods
///    - `lower_concurrency` — spawn/join/cancel/defer pass-through (1:1 mapping)
///
/// 2. **Structural passes** (top-level, process Item variants):
///    - `lower_fn` — Fn items; invokes expression helpers on body
///    - `lower_dialogue` — Dlg items → Fn decls; invokes expression helpers + localization sub-pass
///    - `lower_entity` — Entity items → Struct + Impl + lifecycle registrations
///
/// Expression helpers run BEFORE structural passes because structural passes
/// invoke them when they encounter expression/type positions. The helpers are
/// not standalone top-level passes — they are called per-node during structural
/// lowering.
///
/// # Error Handling
///
/// All errors are accumulated in `LoweringContext::errors`. No pass halts on
/// error — remaining items continue lowering. The returned `Vec<LoweringError>`
/// contains all errors from all passes.
pub fn lower(items: Vec<Spanned<Item<'_>>>) -> (Ast, Vec<LoweringError>) {
    let mut ctx = LoweringContext::new();
    let mut decls = Vec::new();

    for (item, _item_span) in items {
        match item {
            Item::Fn((fn_decl, fn_span)) => {
                decls.push(AstDecl::Fn(lower_fn(fn_decl, fn_span, &mut ctx)));
            }

            // --- Structural pass-throughs ---
            Item::Namespace((ns, ns_span)) => {
                decls.push(lower_namespace(ns, ns_span, &mut ctx));
            }
            Item::Using((u, u_span)) => {
                decls.push(lower_using(u, u_span));
            }
            Item::Struct((s, s_span)) => {
                decls.push(AstDecl::Struct(lower_struct(s, s_span, &mut ctx)));
            }
            Item::Class((c, c_span)) => {
                decls.push(AstDecl::Class(lower_class(c, c_span, &mut ctx)));
            }
            Item::Enum((e, e_span)) => {
                decls.push(AstDecl::Enum(lower_enum(e, e_span, &mut ctx)));
            }
            Item::Contract((c, c_span)) => {
                decls.push(AstDecl::Contract(lower_contract(c, c_span, &mut ctx)));
            }
            Item::Impl((i, i_span)) => {
                decls.extend(lower_operator_impls(i, i_span, &mut ctx));
            }
            Item::Component((c, c_span)) => {
                decls.push(AstDecl::Component(lower_component(c, c_span, &mut ctx)));
            }
            Item::Extern((e, e_span)) => {
                decls.push(AstDecl::Extern(lower_extern(e, e_span, &mut ctx)));
            }
            Item::Const((c, c_span)) => {
                decls.push(AstDecl::Const(lower_const(c, c_span, &mut ctx)));
            }
            Item::Global((g, g_span)) => {
                decls.push(AstDecl::Global(lower_global(g, g_span, &mut ctx)));
            }
            Item::Attribute((a, a_span)) => {
                decls.push(AstDecl::Attribute(lower_attribute(a, a_span, &mut ctx)));
            }
            Item::Stmt((s, s_span)) => {
                decls.push(AstDecl::Stmt(lower_stmt((s, s_span), &mut ctx)));
            }

            // --- Structural passes deferred to later phases ---
            Item::Dlg((dlg_decl, dlg_span)) => {
                decls.push(AstDecl::Fn(lower_dialogue(dlg_decl, dlg_span, &mut ctx)));
            }
            Item::Entity((e, e_span)) => {
                decls.extend(lower_entity(e, e_span, &mut ctx));
            }
        }
    }

    (Ast { items: decls }, ctx.take_errors())
}

// =========================================================
// lower_fn and helpers
// =========================================================

pub(crate) fn lower_fn(f: FnDecl<'_>, fn_span: SimpleSpan, ctx: &mut LoweringContext) -> AstFnDecl {
    AstFnDecl {
        attrs: lower_attrs(f.attrs, ctx),
        vis: lower_vis(f.vis),
        name: f.name.0.to_string(),
        name_span: f.name.1,
        generics: f
            .generics
            .unwrap_or_default()
            .into_iter()
            .map(|(gp, gp_span)| lower_generic_param(gp, gp_span))
            .collect(),
        params: f
            .params
            .into_iter()
            .map(|(param, param_span)| lower_fn_param(param, param_span))
            .collect(),
        return_type: f.return_type.map(lower_type),
        body: f.body.into_iter().map(|s| lower_stmt(s, ctx)).collect(),
        span: fn_span,
        is_dialogue: false,
    }
}

fn lower_fn_sig(f: FnSig<'_>, sig_span: SimpleSpan, ctx: &mut LoweringContext) -> AstFnSig {
    AstFnSig {
        attrs: lower_attrs(f.attrs, ctx),
        vis: lower_vis(f.vis),
        qualifier: f.qualifier.as_ref().map(|(q, _)| q.to_string()),
        qualifier_span: f.qualifier.as_ref().map(|(_, s)| *s),
        name: f.name.0.to_string(),
        name_span: f.name.1,
        generics: f
            .generics
            .unwrap_or_default()
            .into_iter()
            .map(|(gp, gp_span)| lower_generic_param(gp, gp_span))
            .collect(),
        params: f
            .params
            .into_iter()
            .map(|(param, param_span)| lower_fn_param(param, param_span))
            .collect(),
        return_type: f.return_type.map(lower_type),
        span: sig_span,
    }
}

fn lower_op_sig(op: OpSig<'_>, op_span: SimpleSpan) -> AstOpSig {
    AstOpSig {
        vis: lower_vis(op.vis),
        symbol: lower_op_symbol(op.symbol.0),
        symbol_span: op.symbol.1,
        params: op
            .params
            .into_iter()
            .map(|(param, param_span)| lower_param(param, param_span))
            .collect(),
        return_type: op.return_type.map(lower_type),
        span: op_span,
    }
}

fn lower_op_symbol(sym: OpSymbol) -> AstOpSymbol {
    match sym {
        OpSymbol::Add => AstOpSymbol::Add,
        OpSymbol::Sub => AstOpSymbol::Sub,
        OpSymbol::Mul => AstOpSymbol::Mul,
        OpSymbol::Div => AstOpSymbol::Div,
        OpSymbol::Mod => AstOpSymbol::Mod,
        OpSymbol::Eq => AstOpSymbol::Eq,
        OpSymbol::Lt => AstOpSymbol::Lt,
        OpSymbol::Not => AstOpSymbol::Not,
        OpSymbol::Index => AstOpSymbol::Index,
        OpSymbol::IndexSet => AstOpSymbol::IndexSet,
        OpSymbol::BitAnd => AstOpSymbol::BitAnd,
        OpSymbol::BitOr => AstOpSymbol::BitOr,
    }
}

// =========================================================
// Shared helpers
// =========================================================

pub(crate) fn lower_vis(vis: Option<Visibility>) -> Option<AstVisibility> {
    match vis {
        Some(Visibility::Pub) => Some(AstVisibility::Pub),
        Some(Visibility::Priv) => Some(AstVisibility::Priv),
        None => None,
    }
}

pub(crate) fn lower_param(param: Param<'_>, param_span: SimpleSpan) -> AstParam {
    AstParam {
        name: param.name.0.to_string(),
        name_span: param.name.1,
        ty: lower_type(param.ty),
        span: param_span,
    }
}

pub(crate) fn lower_fn_param(param: FnParam<'_>, param_span: SimpleSpan) -> AstFnParam {
    match param {
        FnParam::Regular(p) => AstFnParam::Regular(lower_param(p, param_span)),
        FnParam::SelfParam { mutable } => AstFnParam::SelfParam {
            mutable,
            span: param_span,
        },
    }
}

fn lower_struct_member(
    member: StructMember<'_>,
    member_span: SimpleSpan,
    ctx: &mut LoweringContext,
) -> AstStructMember {
    match member {
        StructMember::Field(field) => {
            AstStructMember::Field(lower_struct_field(field, member_span, ctx))
        }
        StructMember::OnHook { event, body } => AstStructMember::OnHook {
            event: event.0.to_string(),
            event_span: event.1,
            body: body.into_iter().map(|s| lower_stmt(s, ctx)).collect(),
            span: member_span,
        },
    }
}

fn lower_generic_param(gp: GenericParam<'_>, gp_span: SimpleSpan) -> AstGenericParam {
    AstGenericParam {
        name: gp.name.0.to_string(),
        name_span: gp.name.1,
        bounds: gp.bounds.into_iter().map(lower_type).collect(),
        span: gp_span,
    }
}

pub(crate) fn lower_attrs(
    attrs: Vec<Spanned<Vec<Attribute<'_>>>>,
    ctx: &mut LoweringContext,
) -> Vec<AstAttribute> {
    let mut result = Vec::new();
    for (attr_block, block_span) in attrs {
        for attr in attr_block {
            let args = attr
                .args
                .into_iter()
                .map(|(arg, arg_span)| lower_attr_arg(arg, arg_span, ctx))
                .collect();
            result.push(AstAttribute {
                name: attr.name.0.to_string(),
                name_span: attr.name.1,
                args,
                span: block_span,
            });
        }
    }
    result
}

fn lower_attr_arg(
    arg: AttrArg<'_>,
    _arg_span: SimpleSpan,
    ctx: &mut LoweringContext,
) -> AstAttributeArg {
    match arg {
        AttrArg::Positional(expr) => AstAttributeArg::Positional(lower_expr(expr, ctx)),
        AttrArg::Named((name, name_span), expr) => AstAttributeArg::Named {
            name: name.to_string(),
            name_span,
            value: lower_expr(expr, ctx),
        },
    }
}

pub(crate) fn lower_struct_field(
    field: StructField<'_>,
    field_span: SimpleSpan,
    ctx: &mut LoweringContext,
) -> AstStructField {
    AstStructField {
        vis: lower_vis(field.vis),
        is_mutable: field.is_mutable,
        name: field.name.0.to_string(),
        name_span: field.name.1,
        ty: lower_type(field.ty),
        default: field.default.map(|d| lower_expr(d, ctx)),
        span: field_span,
    }
}

// =========================================================
// Structural pass-through lowering functions
// =========================================================

fn lower_namespace(
    ns: NamespaceDecl<'_>,
    ns_span: SimpleSpan,
    ctx: &mut LoweringContext,
) -> AstDecl {
    match ns {
        NamespaceDecl::Declarative(path) => {
            let segments: Vec<String> = path.iter().map(|(s, _)| s.to_string()).collect();
            ctx.set_namespace(segments.clone());
            AstDecl::Namespace(AstNamespaceDecl::Declarative {
                path: segments,
                span: ns_span,
            })
        }
        NamespaceDecl::Block(path, items) => {
            let segments: Vec<String> = path.iter().map(|(s, _)| s.to_string()).collect();
            let seg_count = segments.len();
            ctx.push_namespace(&segments);

            let mut decls = Vec::new();
            for (item, _item_span) in items {
                match item {
                    Item::Fn((fn_decl, fn_span)) => {
                        decls.push(AstDecl::Fn(lower_fn(fn_decl, fn_span, ctx)));
                    }
                    Item::Namespace((inner_ns, inner_ns_span)) => {
                        decls.push(lower_namespace(inner_ns, inner_ns_span, ctx));
                    }
                    Item::Using((u, u_span)) => {
                        decls.push(lower_using(u, u_span));
                    }
                    Item::Struct((s, s_span)) => {
                        decls.push(AstDecl::Struct(lower_struct(s, s_span, ctx)));
                    }
                    Item::Class((c, c_span)) => {
                        decls.push(AstDecl::Class(lower_class(c, c_span, ctx)));
                    }
                    Item::Enum((e, e_span)) => {
                        decls.push(AstDecl::Enum(lower_enum(e, e_span, ctx)));
                    }
                    Item::Contract((c, c_span)) => {
                        decls.push(AstDecl::Contract(lower_contract(c, c_span, ctx)));
                    }
                    Item::Impl((i, i_span)) => {
                        decls.extend(lower_operator_impls(i, i_span, ctx));
                    }
                    Item::Component((c, c_span)) => {
                        decls.push(AstDecl::Component(lower_component(c, c_span, ctx)));
                    }
                    Item::Extern((e, e_span)) => {
                        decls.push(AstDecl::Extern(lower_extern(e, e_span, ctx)));
                    }
                    Item::Const((c, c_span)) => {
                        decls.push(AstDecl::Const(lower_const(c, c_span, ctx)));
                    }
                    Item::Global((g, g_span)) => {
                        decls.push(AstDecl::Global(lower_global(g, g_span, ctx)));
                    }
                    Item::Attribute((a, a_span)) => {
                        decls.push(AstDecl::Attribute(lower_attribute(a, a_span, ctx)));
                    }
                    Item::Stmt((s, s_span)) => {
                        decls.push(AstDecl::Stmt(lower_stmt((s, s_span), ctx)));
                    }
                    Item::Dlg((dlg_decl, dlg_span)) => {
                        decls.push(AstDecl::Fn(lower_dialogue(dlg_decl, dlg_span, ctx)));
                    }
                    Item::Entity((e, e_span)) => {
                        decls.extend(lower_entity(e, e_span, ctx));
                    }
                }
            }

            ctx.pop_namespace(seg_count);

            AstDecl::Namespace(AstNamespaceDecl::Block {
                path: path.into_iter().map(|(s, _)| s.to_string()).collect(),
                items: decls,
                span: ns_span,
            })
        }
    }
}

fn lower_using(u: UsingDecl<'_>, u_span: SimpleSpan) -> AstDecl {
    AstDecl::Using(AstUsingDecl {
        alias: u.alias.map(|(s, _)| s.to_string()),
        path: u.path.into_iter().map(|(s, _)| s.to_string()).collect(),
        span: u_span,
    })
}

fn lower_struct(s: StructDecl<'_>, s_span: SimpleSpan, ctx: &mut LoweringContext) -> AstStructDecl {
    AstStructDecl {
        attrs: lower_attrs(s.attrs, ctx),
        vis: lower_vis(s.vis),
        name: s.name.0.to_string(),
        name_span: s.name.1,
        generics: s
            .generics
            .unwrap_or_default()
            .into_iter()
            .map(|(gp, gp_span)| lower_generic_param(gp, gp_span))
            .collect(),
        members: s
            .members
            .into_iter()
            .map(|(member, member_span)| lower_struct_member(member, member_span, ctx))
            .collect(),
        span: s_span,
    }
}

fn lower_class(c: ClassDecl<'_>, c_span: SimpleSpan, ctx: &mut LoweringContext) -> AstClassDecl {
    AstClassDecl {
        attrs: lower_attrs(c.attrs, ctx),
        vis: lower_vis(c.vis),
        name: c.name.0.to_string(),
        name_span: c.name.1,
        generics: c
            .generics
            .unwrap_or_default()
            .into_iter()
            .map(|(gp, gp_span)| lower_generic_param(gp, gp_span))
            .collect(),
        members: c
            .members
            .into_iter()
            .map(|(member, member_span)| lower_class_member(member, member_span, ctx))
            .collect(),
        span: c_span,
    }
}

fn lower_class_member(
    member: ClassMember<'_>,
    member_span: SimpleSpan,
    ctx: &mut LoweringContext,
) -> AstStructMember {
    match member {
        ClassMember::Field(f) => AstStructMember::Field(lower_struct_field(f, member_span, ctx)),
        ClassMember::OnHook { event, body } => AstStructMember::OnHook {
            event: event.0.to_string(),
            event_span: event.1,
            body: body.into_iter().map(|s| lower_stmt(s, ctx)).collect(),
            span: member_span,
        },
    }
}

fn lower_enum(e: EnumDecl<'_>, e_span: SimpleSpan, ctx: &mut LoweringContext) -> AstEnumDecl {
    AstEnumDecl {
        attrs: lower_attrs(e.attrs, ctx),
        vis: lower_vis(e.vis),
        name: e.name.0.to_string(),
        name_span: e.name.1,
        generics: e
            .generics
            .unwrap_or_default()
            .into_iter()
            .map(|(gp, gp_span)| lower_generic_param(gp, gp_span))
            .collect(),
        variants: e
            .variants
            .into_iter()
            .map(|(variant, variant_span)| lower_enum_variant(variant, variant_span))
            .collect(),
        span: e_span,
    }
}

fn lower_enum_variant(variant: EnumVariant<'_>, variant_span: SimpleSpan) -> AstEnumVariant {
    AstEnumVariant {
        name: variant.name.0.to_string(),
        name_span: variant.name.1,
        braces: variant.braces,
        fields: variant
            .fields
            .filter(|fields| !fields.is_empty())
            .map(|fields| {
                fields
                    .into_iter()
                    .map(|(param, param_span)| lower_param(param, param_span))
                    .collect()
            }),
        span: variant_span,
    }
}

fn lower_contract(
    c: ContractDecl<'_>,
    c_span: SimpleSpan,
    ctx: &mut LoweringContext,
) -> AstContractDecl {
    AstContractDecl {
        attrs: lower_attrs(c.attrs, ctx),
        vis: lower_vis(c.vis),
        name: c.name.0.to_string(),
        name_span: c.name.1,
        generics: c
            .generics
            .unwrap_or_default()
            .into_iter()
            .map(|(gp, gp_span)| lower_generic_param(gp, gp_span))
            .collect(),
        members: c
            .members
            .into_iter()
            .map(|(member, member_span)| match member {
                ContractMember::FnSig(sig) => {
                    AstContractMember::FnSig(lower_fn_sig(sig, member_span, ctx))
                }
                ContractMember::OpSig(op) => {
                    AstContractMember::OpSig(lower_op_sig(op, member_span))
                }
            })
            .collect(),
        span: c_span,
    }
}

fn lower_component(
    c: ComponentDecl<'_>,
    c_span: SimpleSpan,
    ctx: &mut LoweringContext,
) -> AstComponentDecl {
    AstComponentDecl {
        attrs: lower_attrs(c.attrs, ctx),
        vis: lower_vis(c.vis),
        name: c.name.0.to_string(),
        name_span: c.name.1,
        members: c
            .members
            .into_iter()
            .map(|(member, _member_span)| match member {
                ComponentMember::Field((field, field_span)) => {
                    AstComponentMember::Field(lower_struct_field(field, field_span, ctx))
                }
                ComponentMember::Fn((fn_decl, fn_span)) => {
                    AstComponentMember::Fn(lower_fn(fn_decl, fn_span, ctx))
                }
            })
            .collect(),
        span: c_span,
    }
}

fn lower_extern(
    e: ExternDecl<'_>,
    _e_span: SimpleSpan,
    ctx: &mut LoweringContext,
) -> AstExternDecl {
    match e {
        ExternDecl::Fn(vis, (sig, sig_span)) => {
            AstExternDecl::Fn(lower_vis(vis), lower_fn_sig(sig, sig_span, ctx))
        }
        ExternDecl::Component(vis, (c, c_span)) => {
            AstExternDecl::Component(lower_vis(vis), lower_component(c, c_span, ctx))
        }
    }
}

fn lower_const(c: ConstDecl<'_>, c_span: SimpleSpan, ctx: &mut LoweringContext) -> AstConstDecl {
    AstConstDecl {
        attrs: lower_attrs(c.attrs, ctx),
        vis: lower_vis(c.vis),
        name: c.name.0.to_string(),
        name_span: c.name.1,
        ty: lower_type(c.ty),
        value: lower_expr(c.value, ctx),
        span: c_span,
    }
}

fn lower_global(g: GlobalDecl<'_>, g_span: SimpleSpan, ctx: &mut LoweringContext) -> AstGlobalDecl {
    AstGlobalDecl {
        attrs: lower_attrs(g.attrs, ctx),
        vis: lower_vis(g.vis),
        name: g.name.0.to_string(),
        name_span: g.name.1,
        ty: lower_type(g.ty),
        value: lower_expr(g.value, ctx),
        span: g_span,
    }
}

fn lower_attribute(
    a: AttributeDecl<'_>,
    a_span: SimpleSpan,
    ctx: &mut LoweringContext,
) -> AstAttributeDecl {
    AstAttributeDecl {
        attrs: lower_attrs(a.attrs, ctx),
        vis: lower_vis(a.vis),
        name: a.name.0.to_string(),
        name_span: a.name.1,
        params: a
            .params
            .into_iter()
            .map(|(param, param_span)| lower_param(param, param_span))
            .collect(),
        span: a_span,
    }
}
