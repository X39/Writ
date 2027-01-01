//! The start values of `const` and `global mut` (spec 1.7.3 and 1.23.1).

use rustc_hash::FxHashSet;

use super::copies::{for_each_child, is_wrapper_call};
use super::error::TypeError;
use super::ir::{TypedDecl, TypedExpr};
use super::ty::TyInterner;
use crate::ast::expr::BinaryOp;
use crate::emit::body::const_fold::const_fold;
use crate::resolve::def_map::{DefId, DefKind, DefMap};

/// Check what the start values read, and bring the declarations into the order in which the
/// values are worked out: constants first, each behind those that it needs, and then the
/// variables as they are written.
pub(super) fn check_and_order(
    decls: &mut [TypedDecl],
    def_map: &DefMap,
    interner: &TyInterner,
) -> Vec<TypeError> {
    let mut errors = Vec::new();
    let mut constants = Constants {
        decls,
        def_map,
        interner,
        open: Vec::new(),
        done: FxHashSet::default(),
        order: Vec::new(),
        errors: &mut errors,
    };
    for at in 0..constants.decls.len() {
        constants.visit(at);
    }
    let mut order = constants.order;

    let mut later: FxHashSet<DefId> = FxHashSet::default();
    for (at, decl) in decls.iter().enumerate().rev() {
        let TypedDecl::Global { def_id, value, .. } = decl else {
            continue;
        };
        later.insert(*def_id);
        reads(value, &mut |expr| {
            if let TypedExpr::GlobalRef {
                def_id, name, span, ..
            } = expr
                && later.contains(def_id)
            {
                errors.push(TypeError::ReadBeforeStart {
                    name: name.clone(),
                    span: *span,
                    file: def_map.get_entry(at_id(&decls[at])).file_id,
                });
            }
        });
    }
    let globals = |decl: &TypedDecl| matches!(decl, TypedDecl::Global { .. });
    order.extend((0..decls.len()).filter(|at| globals(&decls[*at])));

    let places: Vec<usize> = {
        let mut places = order.clone();
        places.sort_unstable();
        places
    };
    let ordered: Vec<TypedDecl> = order.iter().map(|at| decls[*at].clone()).collect();
    for (place, decl) in places.into_iter().zip(ordered) {
        decls[place] = decl;
    }
    errors
}

/// The definition of a constant or variable.
fn at_id(decl: &TypedDecl) -> DefId {
    match decl {
        TypedDecl::Const { def_id, .. } | TypedDecl::Global { def_id, .. } => *def_id,
        _ => unreachable!("only constants and variables have a start value"),
    }
}

/// Look at every expression of a value. What is in a lambda only runs when it is called.
fn reads(expr: &TypedExpr, look: &mut dyn FnMut(&TypedExpr)) {
    look(expr);
    for_each_child(expr, &mut |child| reads(child, look));
}

struct Constants<'a> {
    decls: &'a [TypedDecl],
    def_map: &'a DefMap,
    interner: &'a TyInterner,
    /// The constants whose values are being looked at.
    open: Vec<DefId>,
    done: FxHashSet<DefId>,
    order: Vec<usize>,
    errors: &'a mut Vec<TypeError>,
}

impl Constants<'_> {
    fn visit(&mut self, at: usize) {
        let decls = self.decls;
        let TypedDecl::Const { def_id, value, .. } = &decls[at] else {
            return;
        };
        if !self.done.insert(*def_id) {
            return;
        }
        self.open.push(*def_id);
        self.value(value);
        self.open.pop();
        self.order.push(at);
    }

    /// Whether the value is known while compiling. Otherwise the innermost part that is not
    /// is an error.
    fn value(&mut self, expr: &TypedExpr) {
        let reason = match expr {
            TypedExpr::Error { .. } => return,
            TypedExpr::GlobalRef { def_id, .. } => match self.def_map.get_entry(*def_id).kind {
                DefKind::Const if self.open.contains(def_id) => Some("it depends on itself"),
                DefKind::Const => {
                    let is_it = |decl: &TypedDecl| matches!(decl, TypedDecl::Const { def_id: own, .. } if own == def_id);
                    if let Some(at) = self.decls.iter().position(is_it) {
                        self.visit(at);
                    }
                    None
                }
                DefKind::Global => Some("a variable can change"),
                _ => None,
            },
            TypedExpr::Binary {
                op: BinaryOp::Div | BinaryOp::Mod,
                right,
                contract: None,
                ..
            } if matches!(
                const_fold(right, self.interner),
                Some(super::ir::TypedLiteral::Int(0))
            ) =>
            {
                Some("it divides by zero")
            }
            TypedExpr::New { target_def_id, .. } => {
                let kind = self.def_map.get_entry(*target_def_id).kind;
                (kind != DefKind::Struct).then_some("making an object runs code")
            }
            TypedExpr::Call { callee, .. } if is_wrapper_call(callee) => None,
            TypedExpr::Literal { .. }
            | TypedExpr::Var { .. }
            | TypedExpr::Path { .. }
            | TypedExpr::UnaryPrefix { .. }
            | TypedExpr::Binary { contract: None, .. }
            | TypedExpr::ArrayLit { .. }
            | TypedExpr::NewEnum { .. }
            | TypedExpr::Range { .. }
            | TypedExpr::Copy { .. } => None,
            _ => Some("it needs code that runs"),
        };
        match reason {
            Some(reason) => self.errors.push(TypeError::ValueNotConstant {
                reason,
                span: expr.span(),
                file: self
                    .def_map
                    .get_entry(*self.open.last().expect("a constant is open"))
                    .file_id,
            }),
            None => for_each_child(expr, &mut |child| self.value(child)),
        }
    }
}
