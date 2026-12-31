//! Operators of types that are not built in. Each is a method of a contract of
//! writ-runtime: `a + b` calls the method of `Add<B, R>`.

use chumsky::span::SimpleSpan;

use super::super::error::TypeError;
use super::super::infer;
use super::super::ir::TypedExpr;
use super::super::mutability;
use super::super::ty::{Ty, TyKind};
use super::CheckCtx;
use crate::resolve::def_map::DefId;

/// An operator that a type has.
#[derive(Clone, Copy)]
pub(super) struct Operator {
    /// The contract with its types, such as `Add<Money, Money>`.
    pub contract: Ty,
    pub result: Ty,
}

/// The definition behind a type, also of the types that are built in.
fn definition_of(ctx: &CheckCtx, ty: Ty) -> Option<DefId> {
    let name = match ctx.interner.kind(ty) {
        TyKind::Struct(id) | TyKind::Class(id) | TyKind::Entity(id) | TyKind::Enum(id) => {
            return Some(*id);
        }
        TyKind::Int => "writ::Int",
        TyKind::Float => "writ::Float",
        TyKind::Bool => "writ::Bool",
        TyKind::String => "writ::String",
        TyKind::Array(_) => "writ::Array",
        TyKind::Option(_) => "writ::Option",
        TyKind::Result(..) => "writ::Result",
        _ => return None,
    };
    ctx.def_map.get(name)
}

/// Every form of one contract that a type has: `Money` can have both
/// `Add<Money, Money>` and `Add<int, Money>`.
fn contracts_of(ctx: &mut CheckCtx, ty: Ty, contract: DefId) -> Vec<Ty> {
    match *ctx.interner.kind(ty) {
        TyKind::GenericParam(ordinal) => {
            let bounds = ctx.current_bounds.iter();
            bounds
                .filter(|(of, _)| *of == ordinal)
                .map(|(_, bound)| *bound)
                .filter(|bound| *ctx.interner.kind(*bound) == TyKind::Contract(contract))
                .collect()
        }
        TyKind::Contract(id) if id == contract => vec![ty],
        TyKind::Contract(id) => {
            let name = &ctx.def_map.get_entry(contract).name;
            let operators = ctx.type_env.contract_operators.get(&id);
            let operators = operators.into_iter().flatten();
            let own: Vec<_> = operators.filter(|sig| sig.name == *name).cloned().collect();
            let of = ctx.interner.generic_args(ty).map(<[_]>::to_vec);
            let entry = ctx.def_map.get_entry(contract);
            let (namespace, name) = (entry.namespace.clone(), entry.name.clone());
            let method = ctx.type_env.contract_methods.get(&contract);
            let result_is_open = method
                .and_then(|methods| methods.first())
                .is_some_and(|sig| matches!(ctx.interner.kind(sig.ret), TyKind::GenericParam(_)));
            let base = ctx.interner.contract(contract);
            own.into_iter()
                .map(|sig| {
                    let result = result_is_open.then_some(sig.ret);
                    let mut args: Vec<_> = sig.params.iter().map(|(_, ty)| *ty).collect();
                    args.extend(result);
                    if let Some(of) = &of {
                        for arg in &mut args {
                            *arg = infer::substitute(*arg, of, &mut ctx.interner);
                        }
                    }
                    ctx.interner
                        .generic_instance(base, namespace.clone(), name.clone(), args)
                })
                .collect()
        }
        _ => {
            let Some(definition) = definition_of(ctx, ty) else {
                return Vec::new();
            };
            let implementations = ctx.type_env.impl_index.get(&definition);
            let found: Vec<_> = implementations
                .into_iter()
                .flatten()
                .filter(|implementation| implementation.contract_def_id == Some(contract))
                .filter_map(|implementation| {
                    // The types that are built in stand for themselves.
                    let built_in = !matches!(
                        ctx.interner.kind(ty),
                        TyKind::Struct(_) | TyKind::Class(_) | TyKind::Entity(_) | TyKind::Enum(_)
                    );
                    let bindings = if built_in {
                        let inside = match *ctx.interner.kind(ty) {
                            TyKind::Array(inner) | TyKind::Option(inner) => vec![inner],
                            TyKind::Result(ok, err) => vec![ok, err],
                            _ => Vec::new(),
                        };
                        (0..).zip(inside).collect()
                    } else {
                        infer::match_type_pattern(implementation.target_ty, ty, &ctx.interner)?
                    };
                    Some((implementation.contract_ty?, bindings))
                })
                .collect();
            found
                .into_iter()
                .map(|(contract, bindings)| {
                    infer::substitute_bindings(contract, &bindings, &mut ctx.interner)
                })
                .collect()
        }
    }
}

/// Whether a type satisfies the bound `T: Contract` or `T: Contract<X>`.
pub(super) fn satisfies(ctx: &mut CheckCtx, ty: Ty, bound: Ty) -> bool {
    let TyKind::Contract(contract) = *ctx.interner.kind(bound) else {
        return true; // an unknown name, which has its error already
    };
    let args = ctx.interner.generic_args(bound).map(<[_]>::to_vec);
    let with_itself = args.as_ref().is_none_or(|args| args[..] == [ty]);
    if with_itself
        && ctx.def_map.get("writ::Eq") == Some(contract)
        && without_equality(ctx, ty).is_none()
    {
        return true;
    }
    let contracts = contracts_of(ctx, ty, contract);
    contracts
        .into_iter()
        .any(|own| args.is_none() || infer::match_type_pattern(bound, own, &ctx.interner).is_some())
}

/// Whether `==` compares two values of the same type here. Any entity can stand for a
/// value of the general type `Entity`.
pub(super) fn same_for_equality(ctx: &mut CheckCtx, left: Ty, right: Ty) -> bool {
    let is_entity = |ty| matches!(ctx.interner.kind(ty), TyKind::Entity(_) | TyKind::AnyEntity);
    let is_any = |ty| *ctx.interner.kind(ty) == TyKind::AnyEntity;
    if is_entity(left) && is_entity(right) && (is_any(left) || is_any(right)) {
        return true;
    }
    ctx.unify.unify(left, right, &mut ctx.interner).is_ok()
}

/// The contract that leaves a type without `==`. Every type has one, except a contract
/// that does not declare it, and what is made of such values.
pub(super) fn without_equality(ctx: &mut CheckCtx, ty: Ty) -> Option<Ty> {
    let ty = ctx.unify.resolve_ty_deep(ty, &mut ctx.interner);
    let (mut seen, mut open) = (Vec::new(), vec![ty]);
    while let Some(ty) = open.pop() {
        if seen.contains(&ty) {
            continue;
        }
        seen.push(ty);
        let types: Vec<Ty> = match *ctx.interner.kind(ty) {
            TyKind::Contract(id) => {
                let operators = ctx.type_env.contract_operators.get(&id);
                if operators.is_some_and(|all| all.iter().any(|one| one.name == "Eq")) {
                    continue;
                }
                return Some(ty);
            }
            TyKind::Option(inner) => vec![inner],
            TyKind::Result(ok, err) => vec![ok, err],
            // A type with its own `==` decides itself.
            TyKind::Struct(id) | TyKind::Enum(id) if has_own_equality(ctx, id) => continue,
            TyKind::Struct(id) => {
                let fields = ctx.type_env.struct_fields.get(&id).into_iter().flatten();
                fields.map(|field| field.ty).collect()
            }
            TyKind::Enum(id) => {
                let variants = ctx.type_env.enum_variants.get(&id).into_iter().flatten();
                let fields = variants.flat_map(|variant| &variant.fields);
                fields.map(|(_, ty)| *ty).collect()
            }
            _ => continue,
        };
        let args = ctx.interner.generic_args(ty).map(<[_]>::to_vec);
        for ty in types {
            open.push(match &args {
                Some(args) => infer::substitute(ty, args, &mut ctx.interner),
                None => ty,
            });
        }
    }
    None
}

fn has_own_equality(ctx: &CheckCtx, id: DefId) -> bool {
    let eq = ctx.def_map.get("writ::Eq");
    let implementations = ctx.type_env.impl_index.get(&id).into_iter().flatten();
    let mut contracts = implementations.map(|one| one.contract_def_id);
    contracts.any(|contract| contract.is_some() && contract == eq)
}

/// Find the operator of `receiver` for these operands. `contract` is its name in
/// writ-runtime. Nothing is reported if the type has no such operator at all.
pub(super) fn find(
    ctx: &mut CheckCtx,
    receiver: Ty,
    contract: &str,
    args: &[&TypedExpr],
    span: SimpleSpan,
) -> Option<Operator> {
    let contract_id = ctx.def_map.get(&format!("writ::{contract}"))?;
    let receiver = ctx.unify.resolve_ty_deep(receiver, &mut ctx.interner);
    let method = ctx.type_env.contract_methods.get(&contract_id)?.first()?;
    let (params, result) = (method.params.clone(), method.ret);
    let types: Vec<_> = args.iter().map(|arg| arg.ty()).collect();
    let types: Vec<_> = types
        .into_iter()
        .map(|ty| ctx.unify.resolve_ty_deep(ty, &mut ctx.interner))
        .collect();

    let mut all = Vec::new();
    for contract in contracts_of(ctx, receiver, contract_id) {
        let of = ctx.interner.generic_args(contract).map(<[_]>::to_vec);
        let of = of.unwrap_or_default();
        let params: Vec<_> = params
            .iter()
            .map(|(_, ty)| infer::substitute(*ty, &of, &mut ctx.interner))
            .collect();
        let result = infer::substitute(result, &of, &mut ctx.interner);
        all.push((params, Operator { contract, result }));
    }
    let fits = |params: &[Ty]| {
        let mut both = params.iter().zip(&types);
        both.all(|(param, arg)| infer::types_equal_strict(*param, *arg, &ctx.interner))
    };
    let matching: Vec<_> = all.iter().filter(|(params, _)| fits(params)).collect();
    match (&matching[..], &all[..]) {
        ([(_, operator)], _) => Some(*operator),
        ([], [(params, operator)]) => {
            for (param, arg) in params.iter().zip(args) {
                ctx.check_assignable(*param, arg.ty(), span, arg.span(), None);
            }
            Some(*operator)
        }
        ([], _) => None,
        _ => {
            ctx.emit_error(TypeError::AmbiguousImpl {
                target_name: ctx.display_ty(receiver),
                member_name: contract.to_string(),
                candidate_count: matching.len(),
                span,
                file: ctx.current_file,
            });
            Some(matching[0].1)
        }
    }
}

/// The call of an operator that is not between two operands: `-a`, `a[i]`, `a[i] = b`.
pub(super) fn call(
    ctx: &mut CheckCtx,
    operator: Operator,
    mut receiver: TypedExpr,
    args: Vec<TypedExpr>,
    span: SimpleSpan,
) -> TypedExpr {
    let methods = match ctx.interner.kind(operator.contract) {
        TyKind::Contract(id) => ctx.type_env.contract_methods.get(id),
        _ => None,
    };
    let method = methods.and_then(|methods| methods.first());
    let field = method.map(|method| method.name.clone()).unwrap_or_default();
    if field == "op_index_set" {
        mutability::check_mutable_receiver(ctx, &receiver, "[]=", span);
    }
    receiver.set_ty(operator.contract);
    let params = args.iter().map(TypedExpr::ty).collect();
    TypedExpr::Call {
        ty: operator.result,
        span,
        callee: Box::new(TypedExpr::Field {
            ty: ctx.interner.func(params, operator.result),
            span,
            receiver: Box::new(receiver),
            field,
        }),
        args,
        callee_def_id: None,
        callee_has_receiver: Some(true),
    }
}
