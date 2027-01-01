//! Whether a type is written with as many type arguments as it has parameters.

use chumsky::span::SimpleSpan;
use writ_diagnostics::{Diagnostic, FileId, code};

use super::def_map::{DefKind, DefMap, Place};
use crate::ast::types::AstType;

/// Check a type and its arguments, but not whether the names in it are known.
///
/// Entities are left out: who makes or finds one checks its type.
pub fn check_all(
    ty: &AstType,
    def_map: &DefMap,
    place: Place<'_>,
    is_parameter: &dyn Fn(&str) -> bool,
    diags: &mut Vec<Diagnostic>,
) {
    let mut all = |types: &[AstType]| {
        for ty in types {
            check_all(ty, def_map, place, is_parameter, diags);
        }
    };
    let (name, given, span) = match ty {
        AstType::Named { name, span } => (name, 0, *span),
        AstType::Generic { name, args, span } => {
            all(args);
            (name, args.len(), *span)
        }
        AstType::Array { elem, .. } => return all(std::slice::from_ref(elem)),
        AstType::Func { params, ret, .. } => {
            all(params);
            return all(ret.as_deref().map_or(&[], std::slice::from_ref));
        }
        AstType::Void { .. } => return,
    };
    let definition = def_map.find(name, place);
    let is_entity = definition.is_some_and(|id| def_map.get_entry(id).kind == DefKind::Entity);
    if !is_parameter(name) && !is_entity {
        diags.extend(check(name, given, span, def_map, place));
    }
}

/// Check one type, without its arguments.
pub fn check(
    name: &str,
    given: usize,
    span: SimpleSpan,
    def_map: &DefMap,
    place: Place<'_>,
) -> Option<Diagnostic> {
    let needed = match name {
        "int" | "float" | "bool" | "string" | "void" | "Entity" => 0,
        "Option" | "Array" => 1,
        "Result" => 2,
        _ => {
            let entry = def_map.get_entry(def_map.find(name, place)?);
            let is_type = matches!(
                entry.kind,
                DefKind::Class
                    | DefKind::Struct
                    | DefKind::Enum
                    | DefKind::Entity
                    | DefKind::Contract
            );
            is_type.then_some(entry.generics.len())?
        }
    };
    (needed != given).then(|| wrong_count(name, given, needed, span, place.file))
}

fn wrong_count(
    name: &str,
    given: usize,
    needed: usize,
    span: SimpleSpan,
    file: FileId,
) -> Diagnostic {
    let plural = if given == 1 { "" } else { "s" };
    let message = format!("`{name}` has {given} type argument{plural}, but needs {needed}");
    Diagnostic::error(code::E0142, message)
        .with_primary(file, span, "the full type is needed here")
        .build()
}
