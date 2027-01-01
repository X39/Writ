//! The names of types with their type arguments, as in the source: `Spawner<npc::Wolf[]>`.

use writ_module::MetadataToken;
use writ_module::heap::read_string;

use crate::domain::Domain;
use crate::full_type::FullType;
use crate::loader::LoadedModule;

/// The name of a type with its namespace and its type arguments.
pub(crate) fn type_name(full: &FullType, modules: &[LoadedModule]) -> Option<String> {
    let all = |types: &[FullType]| {
        let names = types.iter().map(|one| type_name(one, modules));
        Some(names.collect::<Option<Vec<_>>>()?.join(", "))
    };
    let with_args = |name: String, args: &[FullType]| match args {
        [] => Some(name),
        args => Some(format!("{name}<{}>", all(args)?)),
    };
    Some(match full {
        FullType::Void => "void".into(),
        FullType::Int => "int".into(),
        FullType::Float => "float".into(),
        FullType::Bool => "bool".into(),
        FullType::String => "string".into(),
        FullType::Entity => "Entity".into(),
        FullType::Named {
            module_idx,
            type_def_idx,
            args,
        } => with_args(
            crate::shown::type_name(modules, *module_idx, *type_def_idx)?,
            args,
        )?,
        FullType::Contract {
            module_idx,
            contract_def_idx,
            args,
        } => {
            let module = &modules.get(*module_idx)?.module;
            let contract = module.contract_defs.get(*contract_def_idx)?;
            let read = |offset| read_string(&module.string_heap, offset).ok();
            let name = match read(contract.namespace)? {
                "" => read(contract.name)?.to_string(),
                namespace => format!("{namespace}::{}", read(contract.name)?),
            };
            with_args(name, args)?
        }
        FullType::Array(element) => match **element {
            FullType::Function { .. } => format!("({})[]", type_name(element, modules)?),
            _ => format!("{}[]", type_name(element, modules)?),
        },
        FullType::Function { params, ret } => match **ret {
            FullType::Void => format!("fn({})", all(params)?),
            _ => format!("fn({}) -> {}", all(params)?, type_name(ret, modules)?),
        },
        FullType::Parameter(ordinal) => format!("#{ordinal}"),
    })
}

impl Domain {
    /// The name of a type with its namespace and its type arguments.
    pub fn type_name(&self, full: &FullType) -> Option<String> {
        type_name(full, &self.modules)
    }

    /// The type with this name, as `type_name` gives it. A later module goes first, so a
    /// type of the program before one of a library.
    pub fn find_type(&self, name: &str) -> Option<FullType> {
        let mut rest = name;
        let found = self.read_type(&mut rest)?;
        rest.trim().is_empty().then_some(found)
    }

    fn read_type(&self, rest: &mut &str) -> Option<FullType> {
        let mut found = if eat(rest, "(") {
            let inner = self.read_type(rest)?;
            eat(rest, ")").then_some(inner)?
        } else {
            let name = read_name(rest)?;
            match name {
                "fn" => self.read_function(rest)?,
                "void" => FullType::Void,
                "int" => FullType::Int,
                "float" => FullType::Float,
                "bool" => FullType::Bool,
                "string" => FullType::String,
                "Entity" => FullType::Entity,
                name => {
                    let mut args = vec![];
                    if eat(rest, "<") {
                        args = self.read_list(rest, ">")?;
                    }
                    self.find_named(name, args)?
                }
            }
        };
        while eat(rest, "[") {
            eat(rest, "]").then_some(())?;
            found = FullType::Array(Box::new(found));
        }
        Some(found)
    }

    fn read_function(&self, rest: &mut &str) -> Option<FullType> {
        eat(rest, "(").then_some(())?;
        let params = match eat(rest, ")") {
            true => vec![],
            false => self.read_list(rest, ")")?,
        };
        let ret = match eat(rest, "->") {
            true => self.read_type(rest)?,
            false => FullType::Void,
        };
        let ret = Box::new(ret);
        Some(FullType::Function { params, ret })
    }

    fn read_list(&self, rest: &mut &str, end: &str) -> Option<Vec<FullType>> {
        let mut found = vec![self.read_type(rest)?];
        while !eat(rest, end) {
            eat(rest, ",").then_some(())?;
            found.push(self.read_type(rest)?);
        }
        Some(found)
    }

    fn find_named(&self, name: &str, args: Vec<FullType>) -> Option<FullType> {
        for (module_idx, loaded) in self.modules.iter().enumerate().rev() {
            let module = &loaded.module;
            let has_args = |table: u8, row: usize| {
                let owner = MetadataToken::new(table, (row + 1) as u32);
                let params = module.generic_params.iter();
                params.filter(|param| param.owner == owner).count() == args.len()
            };
            let is_type = |row: &usize| {
                self.type_name_at(module_idx, *row).as_deref() == Some(name) && has_args(2, *row)
            };
            if let Some(type_def_idx) = (0..module.type_defs.len()).find(is_type) {
                return Some(FullType::Named {
                    module_idx,
                    type_def_idx,
                    args,
                });
            }
            let is_contract = |row: &usize| {
                let bare = FullType::Contract {
                    module_idx,
                    contract_def_idx: *row,
                    args: vec![],
                };
                self.type_name(&bare).as_deref() == Some(name) && has_args(10, *row)
            };
            if let Some(contract_def_idx) = (0..module.contract_defs.len()).find(is_contract) {
                return Some(FullType::Contract {
                    module_idx,
                    contract_def_idx,
                    args,
                });
            }
        }
        None
    }
}

fn eat(rest: &mut &str, expected: &str) -> bool {
    match rest.trim_start().strip_prefix(expected) {
        Some(after) => {
            *rest = after;
            true
        }
        None => false,
    }
}

/// A name with its namespace, such as `npc::Wolf`.
fn read_name<'a>(rest: &mut &'a str) -> Option<&'a str> {
    let from = rest.trim_start();
    let is_name = |letter: char| letter.is_alphanumeric() || matches!(letter, '_' | ':');
    let end = from.find(|letter| !is_name(letter)).unwrap_or(from.len());
    let (name, after) = from.split_at(end);
    *rest = after;
    (!name.is_empty()).then_some(name)
}
