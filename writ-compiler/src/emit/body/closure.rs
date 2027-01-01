//! Closure/delegate emission for IL method bodies.
//!
//! Handles:
//! - `pre_scan_lambdas()`: walks all method bodies for Lambda nodes and registers
//!   synthetic TypeDefs (capture structs) + MethodDefs (closure bodies) BEFORE finalize().
//! - `emit_lambda()`: atomically initializes a capture environment and emits NEW_DELEGATE.
//!
//! **Critical ordering (Pitfall 2 from RESEARCH.md):**
//! `pre_scan_lambdas()` MUST be called BEFORE `builder.finalize()`.

use std::collections::HashSet;

use crate::check::ir::{Capture, CaptureMode, TypedAst, TypedDecl, TypedExpr};
use crate::check::ty::{Ty, TyInterner};
use crate::emit::metadata::{
    HookKind, MetadataToken, TableId, TypeDefKind, field_flags, method_flags,
};
use crate::emit::module_builder::{ModuleBuilder, TypeDefHandle};
use crate::resolve::def_map::DefId;

use super::BodyEmitter;
use writ_diagnostics::FileId;
use writ_module::instruction::Instruction;
use writ_module::signature::{TypeSignature, encode_type_signature};

/// Information about a lambda discovered during pre-scan.
pub struct LambdaInfo {
    /// Unique index for this lambda within the module.
    pub closure_idx: usize,
    /// Captures: (field_name, capture_ty) pairs registered in the capture struct.
    pub captures_info: Vec<(String, Ty)>,
    /// For each capture the class that holds the variable, if it is shared.
    pub shared: Vec<Option<SharedClass>>,
}

/// A `let mut` that a lambda takes is a field of an object, so that all code that uses the
/// variable sees the same one (spec 2.9.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SharedClass(usize);

/// Which variable a declaration is: its file and its place there.
pub type Declaration = (FileId, usize, usize);

const SHARED_FIELD: &str = "value";

impl SharedClass {
    /// The class for the variable of a capture. It makes one for a new variable.
    fn of(
        capture: &Capture,
        file: Option<FileId>,
        interner: &TyInterner,
        builder: &mut ModuleBuilder,
        token_for_def: &dyn Fn(DefId) -> MetadataToken,
    ) -> Option<Self> {
        // A `mut self` already is the place of the caller, and nothing else can take its
        // place in the method.
        if capture.mode == CaptureMode::ByValue || capture.name == "self" {
            return None;
        }
        let span = capture.binding_span;
        let declaration = (file.unwrap_or(FileId(u32::MAX)), span.start, span.end);
        if let Some(class) = builder.shared_variables.get(&declaration) {
            return Some(*class);
        }
        let number = builder.shared_variables.len();
        let name = format!("__shared_{number}");
        let handle = builder.add_typedef(&name, "", TypeDefKind::Class, 0, None);
        let field = crate::emit::type_sig::encode_type_bytes(capture.ty, interner, token_for_def);
        let field = builder.blob_heap.intern(&field);
        builder.add_fielddef(
            handle,
            SHARED_FIELD,
            field,
            field_flags(false, false, false, true),
        );
        builder.shared_variables.insert(declaration, Self(handle.0));
        Some(Self(handle.0))
    }

    fn token(self) -> MetadataToken {
        MetadataToken::new(TableId::TypeDef, (self.0 + 1) as u32)
    }

    fn field(self, builder: &ModuleBuilder) -> u32 {
        builder
            .field_token_of(TypeDefHandle(self.0), SHARED_FIELD)
            .expect("the class of a shared variable has one field")
    }

    /// Make the variable with its first value, which is in a register of its own.
    pub fn make(self, emitter: &mut BodyEmitter<'_>, ty: Ty, r_value: u16) -> u16 {
        let r_shared = emitter.alloc_reg(ty);
        emitter.emit(Instruction::New {
            r_dst: r_shared,
            type_idx: self.token().0,
            field_count: 1,
            r_base: r_value,
        });
        emitter.shared.insert(r_shared, self);
        r_shared
    }

    pub fn read(self, emitter: &mut BodyEmitter<'_>, ty: Ty, r_shared: u16) -> u16 {
        let r_dst = emitter.alloc_reg(ty);
        let field_token = self.field(emitter.builder);
        emitter.emit(Instruction::GetField {
            r_dst,
            r_obj: r_shared,
            field_token,
        });
        r_dst
    }

    pub fn write(self, emitter: &mut BodyEmitter<'_>, r_shared: u16, r_val: u16) {
        let field_token = self.field(emitter.builder);
        emitter.emit(Instruction::SetField {
            r_obj: r_shared,
            field_token,
            r_val,
        });
    }
}

/// Pre-scan all method bodies in the TypedAst for Lambda nodes.
///
/// For each Lambda found:
/// - Register a synthetic TypeDef (the capture struct) with one FieldDef per capture.
/// - Register a synthetic MethodDef (the closure body method).
///
/// **MUST be called BEFORE builder.finalize().**
///
/// Returns a Vec<LambdaInfo> recording the metadata for each lambda in discovery order.
/// The order determines which builder token corresponds to which lambda.
pub fn pre_scan_lambdas(
    typed_ast: &TypedAst,
    interner: &TyInterner,
    builder: &mut ModuleBuilder,
) -> Vec<LambdaInfo> {
    pre_scan_lambdas_excluding(typed_ast, interner, builder, &HashSet::new())
}

/// Pre-scan executable bodies while omitting conditionally suppressed functions.
pub(in crate::emit) fn pre_scan_lambdas_excluding(
    typed_ast: &TypedAst,
    interner: &TyInterner,
    builder: &mut ModuleBuilder,
    skipped_def_ids: &HashSet<DefId>,
) -> Vec<LambdaInfo> {
    let mut infos = Vec::new();
    let mut counter = 0usize;
    let file_of = |def_id: &DefId| Some(typed_ast.def_map.arena.get(*def_id)?.file_id);

    for decl in &typed_ast.decls {
        let file = match decl {
            TypedDecl::Fn { def_id, .. }
            | TypedDecl::Impl { def_id, .. }
            | TypedDecl::Const { def_id, .. }
            | TypedDecl::Global { def_id, .. } => file_of(def_id),
            TypedDecl::FieldDefault { owner, .. } => file_of(owner),
            _ => None,
        };
        match decl {
            TypedDecl::Fn { def_id, body, .. } if !skipped_def_ids.contains(def_id) => {
                scan_expr_for_lambdas(body, interner, builder, file, &mut counter, &mut infos);
            }
            TypedDecl::Impl { methods, .. } => {
                for (_, body) in methods {
                    scan_expr_for_lambdas(body, interner, builder, file, &mut counter, &mut infos);
                }
            }
            TypedDecl::Const { value, .. }
            | TypedDecl::Global { value, .. }
            | TypedDecl::FieldDefault { value, .. } => {
                scan_expr_for_lambdas(value, interner, builder, file, &mut counter, &mut infos);
            }
            _ => {}
        }
    }

    infos
}

/// Recursively scan a TypedExpr for Lambda nodes and register synthetic metadata.
fn scan_expr_for_lambdas(
    expr: &TypedExpr,
    interner: &TyInterner,
    builder: &mut ModuleBuilder,
    file: Option<FileId>,
    counter: &mut usize,
    infos: &mut Vec<LambdaInfo>,
) {
    match expr {
        TypedExpr::Lambda {
            params,
            ret_ty,
            captures,
            body,
            ..
        } => {
            let idx = *counter;
            *counter += 1;

            // Register capture struct TypeDef as Class (kind=4).
            // Closure capture environments are heap-allocated reference objects,
            // so TypeDefKind::Class is semantically correct (not Struct/kind=0).
            let type_handle = builder.add_typedef(
                &format!("__closure_{}", idx),
                "", // no namespace
                TypeDefKind::Class,
                0,
                None, // synthetic — no source DefId
            );

            let def_tokens = builder.def_token_map.clone();
            let token_for_def = |def_id: DefId| {
                def_tokens
                    .get(&def_id)
                    .copied()
                    .unwrap_or(MetadataToken::NULL)
            };

            // Register each capture as a FieldDef. Nothing changes the fields themselves:
            // a shared variable is an object of its own.
            let mut shared = Vec::new();
            for capture in captures {
                let class = SharedClass::of(capture, file, interner, builder, &token_for_def);
                let ty = match class {
                    Some(class) => encode_type_signature(&TypeSignature::Named(
                        writ_module::MetadataToken(class.token().0),
                    ))
                    .expect("a type token is a signature"),
                    None => {
                        let ty = capture.ty;
                        crate::emit::type_sig::encode_type_bytes(ty, interner, &token_for_def)
                    }
                };
                let ty = builder.blob_heap.intern(&ty);
                let flags = field_flags(false, false, false, false);
                builder.add_fielddef(type_handle, &capture.name, ty, flags);
                shared.push(class);
            }
            let captures_info = captures
                .iter()
                .map(|capture| (capture.name.clone(), capture.ty))
                .collect();

            // A capturing closure body is an instance method: the delegate target
            // becomes r0. A zero-capture body is static, so its first explicit
            // parameter is r0. Signatures and ParamDefs exclude the receiver.
            let param_types: Vec<Ty> = params.iter().map(|(_, ty)| *ty).collect();
            let signature = crate::emit::type_sig::encode_method_sig(
                &param_types,
                *ret_ty,
                interner,
                &token_for_def,
                &mut builder.blob_heap,
            );
            let is_static = captures.is_empty();
            let regular_param_count = u16::try_from(params.len())
                .expect("lambda parameter count exceeds module format limits");
            let param_count = regular_param_count
                .checked_add(if is_static { 0 } else { 1 })
                .expect("lambda entry parameter count exceeds module format limits");
            let method_handle = builder.add_methoddef(
                Some(type_handle),
                &format!("__invoke_{}", idx),
                signature,
                method_flags(false, is_static, false, HookKind::None),
                None,
                param_count,
            );
            for (sequence, (name, ty)) in params.iter().enumerate() {
                let type_bytes =
                    crate::emit::type_sig::encode_type_bytes(*ty, interner, &token_for_def);
                let type_sig = builder.blob_heap.intern(&type_bytes);
                builder.add_paramdef(
                    method_handle,
                    name,
                    type_sig,
                    u16::try_from(sequence)
                        .expect("lambda parameter sequence exceeds module format limits"),
                );
            }

            infos.push(LambdaInfo {
                closure_idx: idx,
                captures_info,
                shared,
            });

            // Recurse into lambda body
            scan_expr_for_lambdas(body, interner, builder, file, counter, infos);
        }

        // Recurse into all child expressions
        TypedExpr::Block { stmts, tail, .. } => {
            for stmt in stmts {
                scan_stmt_for_lambdas(stmt, interner, builder, file, counter, infos);
            }
            if let Some(t) = tail {
                scan_expr_for_lambdas(t, interner, builder, file, counter, infos);
            }
        }
        TypedExpr::If {
            condition,
            then_branch,
            else_branch,
            ..
        } => {
            scan_expr_for_lambdas(condition, interner, builder, file, counter, infos);
            scan_expr_for_lambdas(then_branch, interner, builder, file, counter, infos);
            if let Some(e) = else_branch {
                scan_expr_for_lambdas(e, interner, builder, file, counter, infos);
            }
        }
        TypedExpr::Binary { left, right, .. } => {
            scan_expr_for_lambdas(left, interner, builder, file, counter, infos);
            scan_expr_for_lambdas(right, interner, builder, file, counter, infos);
        }
        TypedExpr::UnaryPrefix { expr: inner, .. } | TypedExpr::Copy { expr: inner, .. } => {
            scan_expr_for_lambdas(inner, interner, builder, file, counter, infos);
        }
        TypedExpr::Call { callee, args, .. } => {
            scan_expr_for_lambdas(callee, interner, builder, file, counter, infos);
            for arg in args {
                scan_expr_for_lambdas(arg, interner, builder, file, counter, infos);
            }
        }
        TypedExpr::Field { receiver, .. } | TypedExpr::ComponentAccess { receiver, .. } => {
            scan_expr_for_lambdas(receiver, interner, builder, file, counter, infos);
        }
        TypedExpr::Index {
            receiver, index, ..
        } => {
            scan_expr_for_lambdas(receiver, interner, builder, file, counter, infos);
            scan_expr_for_lambdas(index, interner, builder, file, counter, infos);
        }
        TypedExpr::Assign { target, value, .. } => {
            scan_expr_for_lambdas(target, interner, builder, file, counter, infos);
            scan_expr_for_lambdas(value, interner, builder, file, counter, infos);
        }
        TypedExpr::New { fields, .. } => {
            for (_, v) in fields {
                scan_expr_for_lambdas(v, interner, builder, file, counter, infos);
            }
        }
        TypedExpr::ArrayLit { elements, .. } | TypedExpr::NewEnum { elements, .. } => {
            for e in elements {
                scan_expr_for_lambdas(e, interner, builder, file, counter, infos);
            }
        }
        TypedExpr::Range { start, end, .. } => {
            if let Some(s) = start {
                scan_expr_for_lambdas(s, interner, builder, file, counter, infos);
            }
            if let Some(e) = end {
                scan_expr_for_lambdas(e, interner, builder, file, counter, infos);
            }
        }
        TypedExpr::Spawn { expr: inner, .. }
        | TypedExpr::Join { expr: inner, .. }
        | TypedExpr::Cancel { expr: inner, .. }
        | TypedExpr::Defer { expr: inner, .. } => {
            scan_expr_for_lambdas(inner, interner, builder, file, counter, infos);
        }
        TypedExpr::Match {
            scrutinee, arms, ..
        } => {
            scan_expr_for_lambdas(scrutinee, interner, builder, file, counter, infos);
            for arm in arms {
                scan_expr_for_lambdas(&arm.body, interner, builder, file, counter, infos);
            }
        }
        TypedExpr::Return { value, .. } => {
            if let Some(v) = value {
                scan_expr_for_lambdas(v, interner, builder, file, counter, infos);
            }
        }
        // Leaf nodes
        TypedExpr::Literal { .. }
        | TypedExpr::Var { .. }
        | TypedExpr::GlobalRef { .. }
        | TypedExpr::SelfRef { .. }
        | TypedExpr::FieldDefault { .. }
        | TypedExpr::Path { .. }
        | TypedExpr::Error { .. }
        | TypedExpr::Crash { .. }
        | TypedExpr::TypeOf { .. } => {}
    }
}

/// Recursively scan a TypedStmt for Lambda nodes.
fn scan_stmt_for_lambdas(
    stmt: &crate::check::ir::TypedStmt,
    interner: &TyInterner,
    builder: &mut ModuleBuilder,
    file: Option<FileId>,
    counter: &mut usize,
    infos: &mut Vec<LambdaInfo>,
) {
    use crate::check::ir::TypedStmt;
    match stmt {
        TypedStmt::Let { value, .. } => {
            scan_expr_for_lambdas(value, interner, builder, file, counter, infos)
        }
        TypedStmt::Expr { expr, .. } => {
            scan_expr_for_lambdas(expr, interner, builder, file, counter, infos)
        }
        TypedStmt::Return { value, .. } => {
            if let Some(v) = value {
                scan_expr_for_lambdas(v, interner, builder, file, counter, infos);
            }
        }
        TypedStmt::Transition { call, .. } => {
            scan_expr_for_lambdas(call, interner, builder, file, counter, infos);
        }
        TypedStmt::For { iterable, body, .. } => {
            scan_expr_for_lambdas(iterable, interner, builder, file, counter, infos);
            for s in body {
                scan_stmt_for_lambdas(s, interner, builder, file, counter, infos);
            }
        }
        TypedStmt::While {
            condition, body, ..
        } => {
            scan_expr_for_lambdas(condition, interner, builder, file, counter, infos);
            for s in body {
                scan_stmt_for_lambdas(s, interner, builder, file, counter, infos);
            }
        }
        TypedStmt::Atomic { body, .. } => {
            for s in body {
                scan_stmt_for_lambdas(s, interner, builder, file, counter, infos);
            }
        }
        TypedStmt::Break { value, .. } => {
            if let Some(v) = value {
                scan_expr_for_lambdas(v, interner, builder, file, counter, infos);
            }
        }
        TypedStmt::Continue { .. } | TypedStmt::Error { .. } => {}
    }
}

/// Emit a lambda expression at the call site.
///
/// For zero-capture lambda:
///   LOAD_NULL r_null
///   NEW_DELEGATE r_delegate, closure_method_token, r_null
///
/// For a capturing lambda, captured registers are packed in capture-field order,
/// then one atomic NEW initializes the environment before NEW_DELEGATE exposes it.
///
/// The lambda body is registered as a separate EmittedBody (via closure.rs pre_scan).
///
/// `closure_idx` is the module-wide discovery ordinal from `pre_scan_lambdas`.
pub fn emit_lambda(
    emitter: &mut BodyEmitter<'_>,
    captures: &[Capture],
    closure_idx: usize,
    ty: Ty,
) -> u16 {
    let closure_name = format!("__closure_{}", closure_idx);
    let invoke_name = format!("__invoke_{}", closure_idx);

    // Look up the capture struct type token
    let capture_type_token = emitter
        .builder
        .typedef_token_by_name(&closure_name)
        .unwrap_or(0);
    let invoke_method_token = emitter
        .builder
        .methoddef_token_by_name(&invoke_name)
        .unwrap_or(0);

    if captures.is_empty() {
        super::expr::emit_function_value(emitter, ty, invoke_method_token)
    } else {
        let r_dst = emitter.alloc_reg(ty);
        let capture_regs: Vec<u16> = captures
            .iter()
            .map(|cap| {
                // `self` is in the first register.
                let r_src = emitter.locals.get(&cap.name).copied().unwrap_or(0);
                if cap.mode == CaptureMode::ByValue && emitter.may_change(cap.ty) {
                    emitter.copy(cap.ty, r_src)
                } else {
                    r_src
                }
            })
            .collect();
        let capture_count = u16::try_from(capture_regs.len())
            .expect("closure environment has more than u16::MAX captures");
        let r_base = super::call::pack_args_consecutive(emitter, &capture_regs);
        let r_env = emitter.alloc_reg(ty); // capture struct register (typed as closure ty)
        emitter.emit(Instruction::New {
            r_dst: r_env,
            type_idx: capture_type_token,
            field_count: capture_count,
            r_base,
        });

        emitter.emit(Instruction::NewDelegate {
            r_dst,
            method_idx: invoke_method_token,
            r_target: r_env,
        });
        r_dst
    }
}
