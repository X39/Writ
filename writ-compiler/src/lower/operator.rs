use super::{lower_fn, lower_param, lower_vis};
use crate::ast::AstDecl;
use crate::ast::decl::{AstFnDecl, AstFnParam, AstGenericParam, AstImplDecl, AstImplMember};
use crate::ast::stmt::AstStmt;
use crate::ast::types::AstType;
use crate::lower::context::LoweringContext;
use crate::lower::optional::lower_type;
use crate::lower::stmt::lower_stmt;
use chumsky::span::SimpleSpan;
use writ_parser::cst::{ImplDecl, ImplMember, OpDecl, OpSymbol};

/// Lowers an `impl` block's members by:
/// 1. Keeping regular `Fn` members in the base impl (if any exist, or if the impl has a contract).
/// 2. Extracting each `Op` member and re-emitting it as a standalone contract impl.
///
/// This ensures that `AstImplMember::Op` does not appear in the lowered output —
/// downstream phases only see contract impls, never raw operator declarations.
pub(crate) fn lower_operator_impls(
    i: ImplDecl<'_>,
    i_span: SimpleSpan,
    ctx: &mut LoweringContext,
) -> Vec<AstDecl> {
    let target_type = lower_type(i.target);
    let contract_type = i.contract.map(lower_type);
    let generics: Vec<_> = i
        .generics
        .unwrap_or_default()
        .into_iter()
        .map(|(gp, gp_span)| super::lower_generic_param(gp, gp_span))
        .collect();

    let mut fn_members: Vec<AstImplMember> = Vec::new();
    let mut operator_decls: Vec<AstDecl> = Vec::new();

    for (member, _member_span) in i.members {
        match member {
            ImplMember::Fn((fn_decl, fn_span)) => {
                fn_members.push(AstImplMember::Fn(lower_fn(fn_decl, fn_span, ctx)));
            }
            ImplMember::Op((op_decl, op_span)) => {
                let contract_impl =
                    op_to_contract_impl(&op_decl, op_span, &target_type, &generics, ctx);
                operator_decls.push(contract_impl);
            }
        }
    }

    let mut result: Vec<AstDecl> = Vec::new();

    // Emit base impl only if there are fn members OR the impl has an explicit contract.
    // Do NOT emit an empty base impl for operator-only impls without a contract.
    if !fn_members.is_empty() || contract_type.is_some() {
        result.push(AstDecl::Impl(AstImplDecl {
            generics: generics.clone(),
            contract: contract_type,
            target: target_type.clone(),
            members: fn_members,
            span: i_span,
        }));
    }

    result.extend(operator_decls);

    result
}

/// Maps a single `OpDecl` to an `AstDecl::Impl` with the appropriate contract.
///
/// The operator body is lifted into an `AstFnDecl` whose name comes from the
/// operator-to-method mapping table. The contract type is constructed from the
/// operator symbol and parameter types.
fn op_to_contract_impl(
    op_decl: &OpDecl<'_>,
    op_span: SimpleSpan,
    target_type: &AstType,
    generics: &[AstGenericParam],
    ctx: &mut LoweringContext,
) -> AstDecl {
    let (contract_name, method_name, type_args) =
        op_symbol_to_contract(&op_decl.symbol.0, op_decl, op_span);

    let contract_type = AstType::Generic {
        name: contract_name,
        args: type_args,
        span: op_span,
    };

    // Build params with implicit self injection (ENT-03)
    // IndexSet gets mut self; all other operators get immutable self
    let self_mutable = matches!(op_decl.symbol.0, OpSymbol::IndexSet);
    let mut params: Vec<AstFnParam> = Vec::new();
    params.push(AstFnParam::SelfParam {
        mutable: self_mutable,
        span: op_span,
    });
    params.extend(
        op_decl.params.iter().map(|(param, param_span)| {
            AstFnParam::Regular(lower_param(param.clone(), *param_span))
        }),
    );

    // Lower return type
    let return_type = op_decl.return_type.clone().map(lower_type);

    // Lower body statements
    let body: Vec<AstStmt> = op_decl
        .body
        .iter()
        .map(|s| lower_stmt(s.clone(), ctx))
        .collect();

    let op_fn = AstFnDecl {
        attrs: vec![],
        vis: lower_vis(op_decl.vis.clone()),
        name: method_name,
        name_span: op_decl.symbol.1,
        generics: vec![],
        params,
        return_type,
        body,
        span: op_span,
        is_dialogue: false,
    };

    AstDecl::Impl(AstImplDecl {
        generics: generics.to_vec(),
        contract: Some(contract_type),
        target: target_type.clone(),
        members: vec![AstImplMember::Fn(op_fn)],
        span: op_span,
    })
}

/// Maps an `OpSymbol` to `(contract_name, method_name, type_args)`.
///
/// The type args are constructed by calling `lower_type` on the relevant
/// parameter types from `op_decl.params`.
///
/// IMPORTANT: `Sub` is disambiguated by param count:
/// - 0 params → unary `Neg`
/// - 1 param → binary `Sub`
///
/// No `_ =>` wildcard — all variants are handled explicitly.
fn op_symbol_to_contract(
    symbol: &OpSymbol,
    op_decl: &OpDecl<'_>,
    op_span: SimpleSpan,
) -> (String, String, Vec<AstType>) {
    // Helper to get the lowered type of param at index i
    let param_type = |i: usize| -> AstType { lower_type(op_decl.params[i].0.ty.clone()) };

    // Helper to get the lowered return type
    let return_type = || -> AstType {
        op_decl
            .return_type
            .clone()
            .map(lower_type)
            .unwrap_or_else(|| AstType::Void { span: op_span })
    };

    match symbol {
        OpSymbol::Add => (
            "Add".to_string(),
            "add".to_string(),
            vec![param_type(0), return_type()],
        ),
        OpSymbol::Sub if op_decl.params.is_empty() => (
            // Unary Sub → Neg
            "Neg".to_string(),
            "neg".to_string(),
            vec![return_type()],
        ),
        OpSymbol::Sub => (
            // Binary Sub
            "Sub".to_string(),
            "sub".to_string(),
            vec![param_type(0), return_type()],
        ),
        OpSymbol::Mul => (
            "Mul".to_string(),
            "mul".to_string(),
            vec![param_type(0), return_type()],
        ),
        OpSymbol::Div => (
            "Div".to_string(),
            "div".to_string(),
            vec![param_type(0), return_type()],
        ),
        OpSymbol::Mod => (
            "Mod".to_string(),
            "mod_op".to_string(),
            vec![param_type(0), return_type()],
        ),
        OpSymbol::Eq => (
            // Return type bool is implied by the contract
            "Eq".to_string(),
            "eq".to_string(),
            vec![param_type(0)],
        ),
        OpSymbol::Lt => (
            // Return type bool is implied by the contract
            "Ord".to_string(),
            "lt".to_string(),
            vec![param_type(0)],
        ),
        OpSymbol::Not => ("Not".to_string(), "not".to_string(), vec![return_type()]),
        OpSymbol::Index => (
            "Index".to_string(),
            "index".to_string(),
            vec![param_type(0), return_type()],
        ),
        OpSymbol::IndexSet => (
            // Two type args: [index_param_type, value_param_type]
            "IndexSet".to_string(),
            "index_set".to_string(),
            vec![param_type(0), param_type(1)],
        ),
        OpSymbol::BitAnd => (
            "BitAnd".to_string(),
            "bitand".to_string(),
            vec![param_type(0), return_type()],
        ),
        OpSymbol::BitOr => (
            "BitOr".to_string(),
            "bitor".to_string(),
            vec![param_type(0), return_type()],
        ),
    }
}
