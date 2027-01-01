//! Where a struct has to be copied.
//!
//! A struct is a value: an assignment, an argument, a return and a new field, element or
//! capture each have a copy of their own (spec 1.8.2, 1.8.4 and 2.9). The runtime keeps a
//! struct as an object, so a copy costs something. This pass puts a [`TypedExpr::Copy`]
//! only where somebody could notice that two places share one object: a struct without a
//! `mut` field never changes, and a value that was just made belongs to nobody else.
//!
//! `if`, `match` and an assignment to a variable need no such node. They move their value
//! into a register of its type, and that copies a struct.

use rustc_hash::{FxHashMap, FxHashSet};

use super::env::TypeEnv;
use super::ir::{TypedArm, TypedDecl, TypedExpr, TypedPattern, TypedStmt};
use super::ty::{Ty, TyInterner, TyKind};
use crate::ast::expr::BinaryOp;
use crate::resolve::def_map::{DefId, DefKind, DefMap};

/// The structs that have a field to change.
pub(super) fn changeable_structs(def_map: &DefMap, type_env: &TypeEnv) -> FxHashSet<DefId> {
    let fields = type_env.struct_fields.iter();
    fields
        .filter(|(def_id, fields)| {
            def_map.get_entry(**def_id).kind == DefKind::Struct
                && fields.iter().any(|field| field.is_mutable)
        })
        .map(|(def_id, _)| *def_id)
        .collect()
}

/// Whether a value of this type can be a struct that has a field to change.
pub(crate) fn may_change(interner: &TyInterner, structs: &FxHashSet<DefId>, ty: Ty) -> bool {
    match interner.kind(interner.resolve_infer(ty)) {
        TyKind::Struct(def_id) => structs.contains(def_id),
        TyKind::GenericParam(_) | TyKind::Contract(_) => true,
        _ => false,
    }
}

/// Put a copy where one is needed.
pub(super) fn add_copies(
    decls: &mut [TypedDecl],
    structs: &FxHashSet<DefId>,
    def_map: &DefMap,
    type_env: &TypeEnv,
    interner: &TyInterner,
) {
    let mut copies = Copies {
        structs,
        def_map,
        type_env,
        interner,
        places: FxHashMap::default(),
        captured: FxHashSet::default(),
        defers: false,
        changes_self: true,
    };
    for decl in decls {
        match decl {
            TypedDecl::Fn { def_id, body, .. } => {
                let signature = type_env.fn_sigs.get(def_id);
                let changes_self = signature.is_none_or(|sig| sig.self_param != Some(false));
                copies.body(body, changes_self);
            }
            TypedDecl::Impl { def_id, methods } => {
                let mut impls = type_env.impl_index.values().flatten();
                let own = impls.find(|entry| entry.impl_def_id == *def_id);
                for (at, (_, body)) in methods.iter_mut().enumerate() {
                    let method = own.and_then(|own| own.methods.get(at));
                    let changes_self = method.is_none_or(|(_, sig)| sig.self_param != Some(false));
                    copies.body(body, changes_self);
                }
            }
            TypedDecl::Const { value, .. }
            | TypedDecl::Global { value, .. }
            | TypedDecl::FieldDefault { value, .. } => copies.body(value, true),
            _ => {}
        }
    }
}

/// Who else can have the object of an expression.
#[derive(Clone, Copy, PartialEq)]
enum Place {
    /// Nobody: it was just made.
    Fresh,
    /// Others, but nobody can change it.
    Fixed,
    /// The caller, who waits until this function ends.
    Lent,
    /// A variable of this function that can change.
    Own,
    /// Somebody who can change it at any time.
    Shared,
}

/// What an expression is for.
#[derive(Clone, Copy)]
enum Use {
    /// A place that never changes.
    Fixed,
    /// A place that can change.
    Changing,
    Return,
    /// An argument. `alone`: nothing happens between its evaluation and the call.
    Argument {
        alone: bool,
    },
}

struct Copies<'a> {
    structs: &'a FxHashSet<DefId>,
    def_map: &'a DefMap,
    type_env: &'a TypeEnv,
    interner: &'a TyInterner,
    /// The variables in scope, without the parameters.
    places: FxHashMap<String, Place>,
    /// The variables that a lambda of this function captures.
    captured: FxHashSet<String>,
    /// Whether something can happen after the value of a `return` is there.
    defers: bool,
    changes_self: bool,
}

impl Copies<'_> {
    /// The body of a function.
    fn body(&mut self, body: &mut TypedExpr, changes_self: bool) {
        self.places.clear();
        self.captured.clear();
        self.defers = false;
        self.changes_self = changes_self;
        self.look_for_lambdas(body);
        self.keep(body, Use::Return);
    }

    fn look_for_lambdas(&mut self, expr: &TypedExpr) {
        match expr {
            TypedExpr::Lambda { captures, .. } => {
                let names = captures.iter().map(|capture| capture.name.clone());
                self.captured.extend(names);
            }
            TypedExpr::Defer { .. } => self.defers = true,
            _ => {}
        }
        for_each_child(expr, &mut |child| self.look_for_lambdas(child));
    }

    fn kind(&self, ty: Ty) -> &TyKind {
        self.interner.kind(self.interner.resolve_infer(ty))
    }

    fn may_change(&self, ty: Ty) -> bool {
        may_change(self.interner, self.structs, ty)
    }

    fn place(&self, expr: &TypedExpr) -> Place {
        match expr {
            TypedExpr::Var { name, .. } => match self.places.get(name) {
                Some(Place::Own) if self.captured.contains(name) => Place::Shared,
                Some(place) => *place,
                None => Place::Lent,
            },
            TypedExpr::SelfRef { .. } if !self.changes_self => Place::Lent,
            TypedExpr::Field {
                receiver, field, ..
            } => {
                if !self.is_mutable_field(receiver.ty(), field) {
                    return Place::Fixed;
                }
                match self.kind(receiver.ty()) {
                    TyKind::Struct(_) => match self.place(receiver) {
                        Place::Fresh => Place::Fixed,
                        place => place,
                    },
                    _ => Place::Shared,
                }
            }
            // `unwrap` and its like give the value that the option has.
            TypedExpr::Call { callee, .. } => match callee.as_ref() {
                TypedExpr::Field { receiver, .. }
                    if matches!(
                        self.kind(receiver.ty()),
                        TyKind::Option(_) | TyKind::Result(..)
                    ) =>
                {
                    Place::Fixed
                }
                _ => Place::Fresh,
            },
            TypedExpr::Match { arms, .. } if is_force_unwrap(arms) => Place::Fixed,
            TypedExpr::SelfRef { .. }
            | TypedExpr::GlobalRef { .. }
            | TypedExpr::Path { .. }
            | TypedExpr::ComponentAccess { .. }
            | TypedExpr::Index { .. }
            | TypedExpr::Assign { .. }
            | TypedExpr::Join { .. }
            | TypedExpr::Block { .. } => Place::Shared,
            _ => Place::Fresh,
        }
    }

    fn is_mutable_field(&self, owner: Ty, field: &str) -> bool {
        let env = self.type_env;
        let fields = match self.kind(owner) {
            TyKind::Struct(def_id) | TyKind::Class(def_id) | TyKind::Entity(def_id) => env
                .struct_fields
                .get(def_id)
                .or_else(|| env.entity_fields.get(def_id))
                .or_else(|| env.component_fields.get(def_id)),
            _ => None,
        };
        let field = fields.and_then(|fields| fields.iter().find(|one| one.name == field));
        field.is_none_or(|field| field.is_mutable)
    }

    /// Whether a method changes its `self`. Then it works on the place of the receiver.
    fn changes_receiver(&self, receiver: Ty, method: &str) -> bool {
        let mut signatures = Vec::new();
        match self.kind(receiver) {
            TyKind::Struct(def_id) => {
                let impls = self.type_env.impl_index.get(def_id).into_iter().flatten();
                let methods = impls.flat_map(|entry| &entry.methods);
                signatures.extend(methods.filter(|(name, _)| name == method).map(|m| &m.1));
            }
            _ if method == "op_index_set" => return true,
            _ => {
                let methods = self.type_env.contract_methods.values().flatten();
                signatures.extend(methods.filter(|signature| signature.name == method));
            }
        }
        signatures.is_empty() || signatures.iter().any(|one| one.self_param == Some(true))
    }

    /// Go through an expression and copy its value if this use of it needs that.
    fn keep(&mut self, expr: &mut TypedExpr, to: Use) {
        if let TypedExpr::Block { stmts, tail, .. } = expr {
            let places = self.places.clone();
            let last = match (&tail, stmts.last_mut()) {
                (None, Some(TypedStmt::Expr { .. })) => stmts.len() - 1,
                _ => stmts.len(),
            };
            for stmt in &mut stmts[..last] {
                self.stmt(stmt);
            }
            let value = match stmts.get_mut(last) {
                Some(TypedStmt::Expr { expr, .. }) => Some(expr),
                _ => tail.as_deref_mut(),
            };
            if let Some(value) = value {
                self.keep(value, to);
            }
            self.places = places;
            return;
        }
        self.visit(expr);
        if !self.may_change(expr.ty()) {
            return;
        }
        let place = self.place(expr);
        let copy = match to {
            Use::Fixed => !matches!(place, Place::Fresh | Place::Fixed),
            Use::Changing => place != Place::Fresh,
            Use::Return => place != Place::Fresh && (place != Place::Own || self.defers),
            Use::Argument { alone } => place == Place::Shared || (place == Place::Own && !alone),
        };
        if copy {
            let (ty, span) = (expr.ty(), expr.span());
            let value = std::mem::replace(expr, TypedExpr::Error { ty, span });
            let expr_of_copy = Box::new(value);
            *expr = TypedExpr::Copy {
                ty,
                span,
                expr: expr_of_copy,
            };
        }
    }

    /// The arguments of a call. A receiver that the method changes stays as it is.
    fn arguments(&mut self, receiver: Option<(&mut TypedExpr, bool)>, args: &mut [TypedExpr]) {
        let mut alone: Vec<bool> = Vec::new();
        // The method can get the struct that it changes as an argument, too.
        let of_struct = |receiver: &TypedExpr| self.may_change(receiver.ty());
        let mut rest = !matches!(&receiver, Some((receiver, true)) if of_struct(receiver));
        for arg in args.iter().rev() {
            alone.push(rest);
            rest &= self.only_reads(arg);
        }
        if let Some((receiver, changes)) = receiver {
            if changes {
                self.visit(receiver);
            } else {
                self.keep(receiver, Use::Argument { alone: rest });
            }
        }
        for (arg, alone) in args.iter_mut().zip(alone.into_iter().rev()) {
            self.keep(arg, Use::Argument { alone });
        }
    }

    fn call(&mut self, callee: &mut TypedExpr, args: &mut [TypedExpr], has_receiver: bool) {
        match callee {
            // `Some`, `Ok` and `Err` hold their value.
            _ if is_wrapper_call(callee) => {
                args.iter_mut().for_each(|arg| self.keep(arg, Use::Fixed));
            }
            TypedExpr::Field {
                receiver, field, ..
            } if has_receiver => {
                let changes =
                    !self.may_change(receiver.ty()) || self.changes_receiver(receiver.ty(), field);
                self.arguments(Some((receiver, changes)), args);
            }
            _ => {
                self.visit(callee);
                self.arguments(None, args);
            }
        }
    }

    /// Go through what an expression consists of.
    fn visit(&mut self, expr: &mut TypedExpr) {
        match expr {
            TypedExpr::Block { stmts, tail, .. } => {
                let places = self.places.clone();
                stmts.iter_mut().for_each(|stmt| self.stmt(stmt));
                if let Some(tail) = tail {
                    self.visit(tail);
                }
                self.places = places;
            }
            TypedExpr::If {
                condition,
                then_branch,
                else_branch,
                ..
            } => {
                self.visit(condition);
                self.visit(then_branch);
                if let Some(other) = else_branch {
                    self.visit(other);
                }
            }
            TypedExpr::Match {
                scrutinee, arms, ..
            } => {
                self.keep(scrutinee, Use::Fixed);
                for arm in arms {
                    let places = self.places.clone();
                    for (name, _) in arm.pattern.names() {
                        self.places.insert(name.to_string(), Place::Fixed);
                    }
                    self.visit(&mut arm.body);
                    self.places = places;
                }
            }
            TypedExpr::Call {
                callee,
                args,
                callee_def_id,
                callee_has_receiver,
                ..
            } => {
                let kind = callee_def_id.map(|def_id| self.def_map.get_entry(def_id).kind);
                if kind == Some(DefKind::ExternFn) {
                    // The host gets the values at once and keeps nothing of them.
                    args.iter_mut().for_each(|arg| self.visit(arg));
                } else {
                    self.call(callee, args, *callee_has_receiver != Some(false));
                }
            }
            TypedExpr::Spawn { expr: call, .. } => {
                // The task goes on while the caller does, too.
                if let TypedExpr::Call { callee, args, .. } = call.as_mut() {
                    if let TypedExpr::Field {
                        receiver, field, ..
                    } = callee.as_mut()
                    {
                        if self.changes_receiver(receiver.ty(), field) {
                            self.visit(receiver);
                        } else {
                            self.keep(receiver, Use::Fixed);
                        }
                    }
                    args.iter_mut().for_each(|arg| self.keep(arg, Use::Fixed));
                }
            }
            TypedExpr::Binary {
                left,
                op,
                right,
                contract,
                ..
            } => {
                // A comparison only looks at the values.
                let compares = matches!(
                    op,
                    BinaryOp::Eq
                        | BinaryOp::NotEq
                        | BinaryOp::Lt
                        | BinaryOp::LtEq
                        | BinaryOp::Gt
                        | BinaryOp::GtEq
                );
                if contract.is_none() || compares {
                    self.visit(left);
                    self.visit(right);
                } else {
                    let alone = self.only_reads(right);
                    self.keep(left, Use::Argument { alone });
                    self.keep(right, Use::Argument { alone: true });
                }
            }
            TypedExpr::Assign { target, value, .. } => {
                let of_its_own = matches!(target.as_ref(), TypedExpr::Var { .. })
                    && self.place(target) != Place::Shared;
                if of_its_own {
                    // Moving the value into the variable copies it.
                    self.visit(value);
                } else {
                    self.keep(value, Use::Changing);
                }
                self.visit(target);
            }
            TypedExpr::New { ty, fields, .. } => {
                for (name, value) in fields {
                    let changing = self.is_mutable_field(*ty, name);
                    self.keep(value, if changing { Use::Changing } else { Use::Fixed });
                }
            }
            TypedExpr::ArrayLit { elements, .. } => {
                let elements = elements.iter_mut();
                elements.for_each(|element| self.keep(element, Use::Changing));
            }
            TypedExpr::NewEnum { elements, .. } => {
                let elements = elements.iter_mut();
                elements.for_each(|element| self.keep(element, Use::Fixed));
            }
            TypedExpr::Return { value, .. } => {
                if let Some(value) = value {
                    self.keep(value, Use::Return);
                }
            }
            TypedExpr::Lambda { captures, body, .. } => {
                // A function of its own. What it captures can change outside.
                let places = std::mem::take(&mut self.places);
                let (defers, changes_self) = (self.defers, self.changes_self);
                for capture in captures {
                    self.places.insert(capture.name.clone(), Place::Shared);
                }
                self.changes_self = true;
                self.keep(body, Use::Return);
                (self.defers, self.changes_self) = (defers, changes_self);
                self.places = places;
            }
            TypedExpr::Field { receiver, .. } | TypedExpr::ComponentAccess { receiver, .. } => {
                self.visit(receiver);
            }
            TypedExpr::Index {
                receiver, index, ..
            } => {
                self.visit(receiver);
                self.visit(index);
            }
            TypedExpr::UnaryPrefix { expr, .. }
            | TypedExpr::Join { expr, .. }
            | TypedExpr::Cancel { expr, .. }
            | TypedExpr::Defer { expr, .. }
            | TypedExpr::Copy { expr, .. } => self.visit(expr),
            TypedExpr::Range { start, end, .. } => {
                for bound in [start, end].into_iter().flatten() {
                    self.visit(bound);
                }
            }
            TypedExpr::Literal { .. }
            | TypedExpr::Var { .. }
            | TypedExpr::GlobalRef { .. }
            | TypedExpr::SelfRef { .. }
            | TypedExpr::Path { .. }
            | TypedExpr::FieldDefault { .. }
            | TypedExpr::Crash { .. }
            | TypedExpr::Error { .. }
            | TypedExpr::TypeOf { .. } => {}
        }
    }

    fn stmt(&mut self, stmt: &mut TypedStmt) {
        match stmt {
            TypedStmt::Let {
                name,
                mutable,
                value,
                ..
            } => {
                let place = if *mutable {
                    self.keep(value, Use::Changing);
                    Place::Own
                } else if self.place(value) == Place::Lent {
                    self.visit(value);
                    Place::Lent
                } else {
                    self.keep(value, Use::Fixed);
                    Place::Fixed
                };
                self.places.insert(name.clone(), place);
            }
            TypedStmt::Expr { expr, .. } => self.visit(expr),
            TypedStmt::For {
                binding,
                mutable,
                iterable,
                body,
                ..
            } => {
                self.visit(iterable);
                let places = self.places.clone();
                let place = if *mutable { Place::Own } else { Place::Lent };
                self.places.insert(binding.clone(), place);
                body.iter_mut().for_each(|stmt| self.stmt(stmt));
                self.places = places;
            }
            TypedStmt::While {
                condition, body, ..
            } => {
                self.visit(condition);
                let places = self.places.clone();
                body.iter_mut().for_each(|stmt| self.stmt(stmt));
                self.places = places;
            }
            TypedStmt::Atomic { body, .. } => {
                let places = self.places.clone();
                body.iter_mut().for_each(|stmt| self.stmt(stmt));
                self.places = places;
            }
            TypedStmt::Return {
                value: Some(value), ..
            } => self.keep(value, Use::Return),
            TypedStmt::Break {
                value: Some(value), ..
            } => self.visit(value),
            TypedStmt::Transition { call, .. } => self.visit(call),
            TypedStmt::Return { .. }
            | TypedStmt::Break { .. }
            | TypedStmt::Continue { .. }
            | TypedStmt::Error { .. } => {}
        }
    }

    fn only_reads(&self, expr: &TypedExpr) -> bool {
        only_reads(self.interner, expr, false)
    }
}

/// Whether the expression is `Some`, `Ok` or `Err`, which hold the value they are given.
pub(super) fn is_wrapper_call(callee: &TypedExpr) -> bool {
    match callee {
        TypedExpr::Var { name, .. } => is_wrapper(name),
        TypedExpr::Path { segments, .. } => segments.last().is_some_and(|name| is_wrapper(name)),
        _ => false,
    }
}

fn is_wrapper(name: &str) -> bool {
    matches!(name, "Some" | "Ok" | "Err")
}

/// Whether a `match` is what `value!` became.
pub(crate) fn is_force_unwrap(arms: &[TypedArm]) -> bool {
    let [some, none] = arms else {
        return false;
    };
    matches!(
        (&some.pattern, &some.body),
        (TypedPattern::Variable { name, .. }, TypedExpr::Var { name: value, .. }) if name == value
    ) && matches!(&none.pattern, TypedPattern::Wildcard { .. })
        && matches!(&none.body, TypedExpr::Crash { .. })
}

/// Whether the elements of an array can be used as they are in this loop: nothing in it
/// changes them.
pub(crate) fn loop_only_reads(interner: &TyInterner, body: &[TypedStmt]) -> bool {
    let mut reads = true;
    for stmt in body {
        for_each_in_stmt(stmt, &mut |expr| reads &= only_reads(interner, expr, true));
    }
    reads
}

/// Whether nothing that this expression does can change a struct, or let other code run.
/// `sets_variables`: it may give variables new values.
fn only_reads(interner: &TyInterner, expr: &TypedExpr, sets_variables: bool) -> bool {
    let kind = |ty: Ty| interner.kind(interner.resolve_infer(ty));
    let of_itself = match expr {
        TypedExpr::Field { receiver, .. } => {
            matches!(kind(receiver.ty()), TyKind::Struct(_) | TyKind::Class(_))
        }
        TypedExpr::Binary { contract, .. } => contract.is_none(),
        TypedExpr::New { ty, .. } => !matches!(kind(*ty), TyKind::Entity(_)),
        TypedExpr::Call { callee, .. } => match callee.as_ref() {
            TypedExpr::Var { name, .. } => is_wrapper(name),
            TypedExpr::Field {
                receiver, field, ..
            } => {
                let of_value = match kind(receiver.ty()) {
                    TyKind::Array(_) => field == "len",
                    TyKind::Int | TyKind::Float | TyKind::Bool | TyKind::String => true,
                    TyKind::Option(_) | TyKind::Result(..) => true,
                    _ => false,
                };
                // The callee itself is no field.
                return of_value && {
                    let mut reads = only_reads(interner, receiver, sets_variables);
                    for_each_child(expr, &mut |child| {
                        let is_callee = std::ptr::eq(child, callee.as_ref());
                        reads &= is_callee || only_reads(interner, child, sets_variables);
                    });
                    reads
                };
            }
            _ => false,
        },
        TypedExpr::Assign { target, .. } => {
            sets_variables && matches!(target.as_ref(), TypedExpr::Var { .. })
        }
        TypedExpr::ComponentAccess { .. }
        | TypedExpr::FieldDefault { .. }
        | TypedExpr::Spawn { .. }
        | TypedExpr::Join { .. }
        | TypedExpr::Cancel { .. }
        | TypedExpr::Defer { .. }
        | TypedExpr::Return { .. }
        | TypedExpr::Error { .. } => false,
        _ => true,
    };
    let mut reads = of_itself;
    if reads {
        for_each_child(expr, &mut |child| {
            reads &= only_reads(interner, child, sets_variables)
        });
    }
    reads
}

fn for_each_in_stmt(stmt: &TypedStmt, f: &mut dyn FnMut(&TypedExpr)) {
    match stmt {
        TypedStmt::Let { value, .. } => f(value),
        TypedStmt::Expr { expr, .. } => f(expr),
        TypedStmt::Return { value, .. } | TypedStmt::Break { value, .. } => {
            value.iter().for_each(f);
        }
        TypedStmt::Transition { call, .. } => f(call),
        TypedStmt::For { iterable, body, .. } => {
            f(iterable);
            body.iter().for_each(|stmt| for_each_in_stmt(stmt, f));
        }
        TypedStmt::While {
            condition, body, ..
        } => {
            f(condition);
            body.iter().for_each(|stmt| for_each_in_stmt(stmt, f));
        }
        TypedStmt::Atomic { body, .. } => {
            body.iter().for_each(|stmt| for_each_in_stmt(stmt, f));
        }
        TypedStmt::Continue { .. } | TypedStmt::Error { .. } => {}
    }
}

/// The expressions that an expression consists of, without the body of a lambda.
pub(super) fn for_each_child(expr: &TypedExpr, f: &mut dyn FnMut(&TypedExpr)) {
    match expr {
        TypedExpr::Block { stmts, tail, .. } => {
            stmts.iter().for_each(|stmt| for_each_in_stmt(stmt, f));
            tail.iter().for_each(|tail| f(tail));
        }
        TypedExpr::If {
            condition,
            then_branch,
            else_branch,
            ..
        } => {
            f(condition);
            f(then_branch);
            else_branch.iter().for_each(|other| f(other));
        }
        TypedExpr::Match {
            scrutinee, arms, ..
        } => {
            f(scrutinee);
            arms.iter().for_each(|arm| f(&arm.body));
        }
        TypedExpr::Binary { left, right, .. } => {
            f(left);
            f(right);
        }
        TypedExpr::Call { callee, args, .. } => {
            f(callee);
            args.iter().for_each(f);
        }
        TypedExpr::Assign { target, value, .. } => {
            f(target);
            f(value);
        }
        TypedExpr::Index {
            receiver, index, ..
        } => {
            f(receiver);
            f(index);
        }
        TypedExpr::New { fields, .. } => fields.iter().for_each(|(_, value)| f(value)),
        TypedExpr::ArrayLit { elements, .. } | TypedExpr::NewEnum { elements, .. } => {
            elements.iter().for_each(f);
        }
        TypedExpr::Range { start, end, .. } => {
            start.iter().for_each(|start| f(start));
            end.iter().for_each(|end| f(end));
        }
        TypedExpr::Return { value, .. } => value.iter().for_each(|value| f(value)),
        TypedExpr::Field { receiver, .. } | TypedExpr::ComponentAccess { receiver, .. } => {
            f(receiver);
        }
        TypedExpr::UnaryPrefix { expr, .. }
        | TypedExpr::Spawn { expr, .. }
        | TypedExpr::Join { expr, .. }
        | TypedExpr::Cancel { expr, .. }
        | TypedExpr::Defer { expr, .. }
        | TypedExpr::Copy { expr, .. } => f(expr),
        TypedExpr::Lambda { .. }
        | TypedExpr::Literal { .. }
        | TypedExpr::Var { .. }
        | TypedExpr::GlobalRef { .. }
        | TypedExpr::SelfRef { .. }
        | TypedExpr::Path { .. }
        | TypedExpr::FieldDefault { .. }
        | TypedExpr::Crash { .. }
        | TypedExpr::Error { .. }
        | TypedExpr::TypeOf { .. } => {}
    }
}
