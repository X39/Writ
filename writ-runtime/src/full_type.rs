//! Types with their type arguments, the same for every module of a loaded program.
//!
//! A module names a type by its own tokens, so two modules can write the same type
//! differently. Whatever compares types compares these.

use rustc_hash::FxHashMap;
use writ_module::MetadataToken;
use writ_module::signature::TypeSignature;

use crate::loader::LoadedModule;
use crate::type_specs::{
    MAX_RESOLUTION_DEPTH, NominalSpace, find_contract_location, find_type_location,
    resolve_contract_location, resolve_type_location, type_spec_signature,
};

/// A type of a loaded program with its type arguments.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum FullType {
    Void,
    Int,
    Float,
    Bool,
    String,
    /// The general type `Entity`.
    Entity,
    /// A type that a module declares.
    Named {
        module_idx: usize,
        type_def_idx: usize,
        args: Vec<FullType>,
    },
    Contract {
        module_idx: usize,
        contract_def_idx: usize,
        args: Vec<FullType>,
    },
    Array(Box<FullType>),
    Function {
        params: Vec<FullType>,
        ret: Box<FullType>,
    },
    /// The type parameter of the code around, by its number. The type of an entity never
    /// contains one.
    Parameter(u16),
}

impl FullType {
    /// The type that a signature of a module names. `None` if something in it is not there.
    pub(crate) fn of_signature(
        signature: &TypeSignature,
        module_idx: usize,
        space: NominalSpace,
        modules: &[LoadedModule],
    ) -> Option<Self> {
        Self::resolve(signature, module_idx, space, modules, 0)
    }

    /// The type that a token of a module names.
    pub(crate) fn of_token(
        token: MetadataToken,
        module_idx: usize,
        space: NominalSpace,
        modules: &[LoadedModule],
    ) -> Option<Self> {
        Self::resolve_token(token, module_idx, space, modules, 0)
    }

    fn resolve(
        signature: &TypeSignature,
        module_idx: usize,
        space: NominalSpace,
        modules: &[LoadedModule],
        depth: usize,
    ) -> Option<Self> {
        if depth >= MAX_RESOLUTION_DEPTH {
            return None;
        }
        let inner = |signature: &TypeSignature| {
            Self::resolve(signature, module_idx, NominalSpace::Any, modules, depth + 1)
        };
        Some(match signature {
            TypeSignature::Void => Self::Void,
            TypeSignature::Int => Self::Int,
            TypeSignature::Float => Self::Float,
            TypeSignature::Bool => Self::Bool,
            TypeSignature::String => Self::String,
            TypeSignature::Entity => Self::Entity,
            TypeSignature::Named(token) => {
                Self::resolve_token(*token, module_idx, space, modules, depth + 1)?
            }
            TypeSignature::Generic {
                namespace,
                name,
                args,
            } => {
                let args = args.iter().map(inner).collect::<Option<Vec<_>>>()?;
                let of_type = || find_type_location(module_idx, namespace, name, modules);
                let of_contract = || find_contract_location(module_idx, namespace, name, modules);
                Self::nominal(space, of_type, of_contract, args)?
            }
            TypeSignature::GenericParam(ordinal) => Self::Parameter(*ordinal),
            TypeSignature::Array(element) => Self::Array(Box::new(inner(element)?)),
            TypeSignature::Function { params, ret } => Self::Function {
                params: params.iter().map(inner).collect::<Option<_>>()?,
                ret: Box::new(inner(ret)?),
            },
        })
    }

    fn resolve_token(
        token: MetadataToken,
        module_idx: usize,
        space: NominalSpace,
        modules: &[LoadedModule],
        depth: usize,
    ) -> Option<Self> {
        if token.table_id() == 4 {
            let signature = type_spec_signature(module_idx, token, modules)?;
            return Self::resolve(&signature, module_idx, space, modules, depth + 1);
        }
        let of_type = || resolve_type_location(module_idx, token, modules);
        let of_contract = || resolve_contract_location(module_idx, token, modules);
        Self::nominal(space, of_type, of_contract, vec![])
    }

    fn nominal(
        space: NominalSpace,
        of_type: impl FnOnce() -> Option<(usize, usize)>,
        of_contract: impl FnOnce() -> Option<(usize, usize)>,
        args: Vec<Self>,
    ) -> Option<Self> {
        if !matches!(space, NominalSpace::Contract)
            && let Some((module_idx, type_def_idx)) = of_type()
        {
            return Some(Self::Named {
                module_idx,
                type_def_idx,
                args,
            });
        }
        if matches!(space, NominalSpace::Type) {
            return None;
        }
        let (module_idx, contract_def_idx) = of_contract()?;
        Some(Self::Contract {
            module_idx,
            contract_def_idx,
            args,
        })
    }

    /// Whether a type parameter is in it, so that it is not one known type.
    pub(crate) fn is_open(&self) -> bool {
        match self {
            Self::Parameter(_) => true,
            Self::Named { args, .. } | Self::Contract { args, .. } => {
                args.iter().any(Self::is_open)
            }
            Self::Array(element) => element.is_open(),
            Self::Function { params, ret } => params.iter().any(Self::is_open) || ret.is_open(),
            _ => false,
        }
    }

    /// Whether this type is the other one, if its type parameters stand for the right types.
    pub(crate) fn matches(&self, actual: &Self, bindings: &mut FxHashMap<u16, Self>) -> bool {
        let mut all = |patterns: &[Self], actual: &[Self]| {
            patterns.len() == actual.len()
                && patterns
                    .iter()
                    .zip(actual)
                    .all(|(pattern, actual)| pattern.matches(actual, bindings))
        };
        match (self, actual) {
            (Self::Parameter(ordinal), actual) => {
                bindings.entry(*ordinal).or_insert_with(|| actual.clone()) == actual
            }
            (
                Self::Named {
                    module_idx,
                    type_def_idx,
                    args,
                },
                Self::Named {
                    module_idx: actual_module,
                    type_def_idx: actual_type,
                    args: actual_args,
                },
            ) => {
                (module_idx, type_def_idx) == (actual_module, actual_type) && all(args, actual_args)
            }
            (
                Self::Contract {
                    module_idx,
                    contract_def_idx,
                    args,
                },
                Self::Contract {
                    module_idx: actual_module,
                    contract_def_idx: actual_contract,
                    args: actual_args,
                },
            ) => {
                (module_idx, contract_def_idx) == (actual_module, actual_contract)
                    && all(args, actual_args)
            }
            (Self::Array(element), Self::Array(actual)) => element.matches(actual, bindings),
            (
                Self::Function { params, ret },
                Self::Function {
                    params: actual_params,
                    ret: actual_ret,
                },
            ) => all(params, actual_params) && ret.matches(actual_ret, bindings),
            _ => self == actual,
        }
    }
}

/// Whether an implementation is for this type and this contract. A side that does not
/// name type arguments is `None`.
pub(crate) fn matches_implementation(
    pattern_target: Option<&FullType>,
    target: Option<&FullType>,
    pattern_contract: Option<&FullType>,
    contract: Option<&FullType>,
) -> bool {
    // Inside a generic function the arguments of the contract are not known.
    let contract = contract.filter(|contract| !contract.is_open());
    let mut bindings = FxHashMap::default();
    let fits_target = match (pattern_target, target) {
        (None, None) => true,
        (Some(pattern), Some(target)) => pattern.matches(target, &mut bindings),
        _ => false,
    };
    fits_target
        && match (pattern_contract, contract) {
            (_, None) => true,
            (Some(pattern), Some(contract)) => pattern.matches(contract, &mut bindings),
            (None, Some(_)) => false,
        }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_type_parameter_stands_for_one_type() {
        let pair = |a: FullType, b: FullType| FullType::Named {
            module_idx: 1,
            type_def_idx: 2,
            args: vec![a, b],
        };
        let pattern = pair(FullType::Parameter(0), FullType::Parameter(0));
        let matches = |actual| pattern.matches(&actual, &mut FxHashMap::default());
        assert!(matches(pair(FullType::Int, FullType::Int)));
        assert!(!matches(pair(FullType::Int, FullType::Bool)));
        assert!(!matches(FullType::Int));
        assert!(pattern.is_open() && !pair(FullType::Int, FullType::Int).is_open());
    }

    /// What code with type parameters names is the same in every module.
    #[test]
    fn open_types_are_the_same_across_modules() {
        let signature = TypeSignature::GenericParam(3);
        let of = |module| FullType::of_signature(&signature, module, NominalSpace::Type, &[]);
        assert_eq!(of(1), of(9));
        assert_eq!(of(1), Some(FullType::Parameter(3)));
    }
}
