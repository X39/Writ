//! Method body emission for IL codegen.
//!
//! This module orchestrates the emission of instruction sequences for all
//! method bodies in a TypedAst. It consumes the populated ModuleBuilder from
//! Phase 24 and the TypedAst/TyInterner from Phase 23.

use std::collections::HashSet;

pub mod call;
pub mod closure;
pub mod const_fold;
pub mod debug;
pub mod expr;
pub mod labels;
pub mod patterns;
pub mod reg_alloc;
pub mod stmt;

use chumsky::span::SimpleSpan;
use rustc_hash::{FxHashMap, FxHashSet};
use writ_diagnostics::FileId;

use writ_module::instruction::Instruction;

use crate::check::copies;
use crate::check::ir::{Equality, TypedAst, TypedDecl, TypedExpr, TypedLiteral, TypedStmt};
use crate::check::ty::{Ty, TyInterner, TyKind};
use crate::emit::collect::ReflectableInfo;
use crate::emit::module_builder::ModuleBuilder;
use crate::resolve::def_map::DefId;

use self::labels::{Label, LabelAllocator};
use self::reg_alloc::RegisterAllocator;

/// The result of emitting a single method body.
///
/// `method_def_id` is `Some(id)` for named methods (Fn, Impl, Const, Global),
/// or `None` for anonymous lambda bodies (which have no source DefId).
///
/// `pending_strings` holds `(instruction_index, string_value)` pairs for
/// LoadString instructions that need their `string_idx` filled in by the
/// string heap after emit_all_bodies returns (since body emission holds
/// `&ModuleBuilder` which does not allow mutable heap access).
pub struct EmittedBody {
    pub method_def_id: Option<DefId>,
    /// The source file of the code, which the spans are for.
    pub file: Option<FileId>,
    pub instructions: Vec<Instruction>,
    pub reg_count: u16,
    pub reg_types: Vec<Ty>,
    pub source_spans: Vec<(u32, SimpleSpan)>,
    pub debug_locals: Vec<(u16, String, u32, u32)>,
    /// Pending string interning: (instruction_index, string_value).
    /// After emit_all_bodies, the caller must intern these strings and patch
    /// the corresponding LoadString instructions with correct string_idx values.
    pub pending_strings: Vec<(usize, String)>,
    /// Label allocator carrying the instruction-index-keyed resolved labels
    /// and pending fixups for this body. Used by serialize.rs to compute and
    /// apply correct relative byte offsets for all branch instructions.
    pub label_allocator: LabelAllocator,
}

/// The execution context for emitting a single method body.
///
/// Holds all mutable state needed during instruction emission:
/// - Register allocator (sequential u16 indices)
/// - Label allocator (symbolic labels with fixup pass)
/// - Instruction buffer
/// - Local variable map (name -> register)
/// - Loop context stack (break/continue labels)
pub struct BodyEmitter<'a> {
    pub builder: &'a ModuleBuilder,
    pub interner: &'a TyInterner,
    pub regs: RegisterAllocator,
    pub labels: LabelAllocator,
    pub instructions: Vec<Instruction>,
    pub locals: FxHashMap<String, u16>,
    /// The registers of variables that can get a new value.
    pub changing: FxHashSet<u16>,
    pub source_spans: Vec<(u32, SimpleSpan)>,
    pub debug_locals: Vec<(u16, String, u32, u32)>,
    pub current_method_def_id: Option<DefId>,
    /// Whether the current method declares an `Option<T>` return type.
    pub returns_option: bool,
    /// Stack of (break_label, continue_label) for nested loops.
    pub loop_stack: Vec<(Label, Label)>,
    /// Fallback counter for standalone expression-emission tests that do not
    /// provide the module-wide lambda ordinal map.
    pub lambda_counter: usize,
    /// Stable TypedExpr identity -> module-wide pre-scan ordinal.
    ///
    /// Production body emission populates this map so lambdas in later methods
    /// and nested lambda bodies resolve their own synthetic metadata rows.
    pub lambda_ordinals: Option<&'a FxHashMap<usize, usize>>,
    /// Pending string literals awaiting interning.
    ///
    /// Collects (instruction_index, string_value) pairs for each LoadString emitted.
    /// The caller (emit_all_bodies) must intern these into the ModuleBuilder's string
    /// heap and patch the corresponding instructions after body emission completes.
    pub pending_strings: Vec<(usize, String)>,
    /// Struct field types from the type checker.
    /// Maps struct DefId -> ordered list of (field_name, field_ty).
    /// Used for the `==` that the compiler writes.
    pub struct_field_types: &'a FxHashMap<DefId, Vec<(String, crate::check::ty::Ty)>>,
}

impl<'a> BodyEmitter<'a> {
    /// Create a new BodyEmitter for a single method.
    pub fn new(
        builder: &'a ModuleBuilder,
        interner: &'a TyInterner,
        struct_field_types: &'a FxHashMap<DefId, Vec<(String, crate::check::ty::Ty)>>,
    ) -> Self {
        Self {
            builder,
            interner,
            regs: RegisterAllocator::new(),
            labels: LabelAllocator::new(),
            instructions: Vec::new(),
            locals: FxHashMap::default(),
            changing: FxHashSet::default(),
            source_spans: Vec::new(),
            debug_locals: Vec::new(),
            current_method_def_id: None,
            returns_option: false,
            loop_stack: Vec::new(),
            lambda_counter: 0,
            lambda_ordinals: None,
            pending_strings: Vec::new(),
            struct_field_types,
        }
    }

    /// Push an instruction onto the buffer.
    pub fn emit(&mut self, instr: Instruction) {
        self.instructions.push(instr);
    }

    /// Allocate a new register with the given type.
    pub fn alloc_reg(&mut self, ty: Ty) -> u16 {
        self.regs.alloc(ty)
    }

    /// Whether a value of this type can be a struct that has a field to change.
    pub fn may_change(&self, ty: Ty) -> bool {
        copies::may_change(self.interner, &self.builder.changeable_structs, ty)
    }

    /// Copy a value into a register of its own.
    pub fn copy(&mut self, ty: Ty, r_src: u16) -> u16 {
        let r_dst = self.alloc_reg(ty);
        self.emit(Instruction::Mov { r_dst, r_src });
        r_dst
    }

    /// Put a value into a register that others read, too. A struct that the last
    /// instruction made goes there at once, which saves a copy.
    pub fn move_into(&mut self, r_dst: u16, r_src: u16) {
        let here = self.instructions.len();
        let made = match self.instructions.last_mut() {
            Some(
                Instruction::New { r_dst, .. }
                | Instruction::Call { r_dst, .. }
                | Instruction::CallVirt { r_dst, .. }
                | Instruction::CallIndirect { r_dst, .. },
            ) if *r_dst == r_src => Some(r_dst),
            _ => None,
        };
        if let Some(made) = made
            && copies::may_change(
                self.interner,
                &self.builder.changeable_structs,
                self.regs.type_of(r_src),
            )
            && !self.labels.is_marked(here)
        {
            *made = r_dst;
        } else {
            self.emit(Instruction::Mov { r_dst, r_src });
        }
    }

    /// Allocate a "void" register (uses Void type).
    ///
    /// Void is always Ty(4) since primitives are pre-interned in a fixed order
    /// (Int=0, Float=1, Bool=2, String=3, Void=4) by TyInterner::new().
    pub fn alloc_void_reg(&mut self) -> u16 {
        let void_ty = Ty(4);
        self.regs.alloc(void_ty)
    }

    /// Resolve a lambda's module-wide pre-scan ordinal.
    ///
    /// Direct BodyEmitter unit tests have no AST-wide map, so they retain the
    /// old sequential fallback beginning at zero.
    pub fn lambda_ordinal(&mut self, expr: &TypedExpr) -> usize {
        if let Some(ordinals) = self.lambda_ordinals {
            let identity = expr as *const TypedExpr as usize;
            return *ordinals
                .get(&identity)
                .expect("lambda expression missing from pre-scan ordinal map");
        }

        let ordinal = self.lambda_counter;
        self.lambda_counter += 1;
        ordinal
    }

    /// Create a new label.
    pub fn new_label(&mut self) -> Label {
        self.labels.new_label()
    }

    /// Mark a label at the current instruction byte position (instruction count-based).
    ///
    /// Note: for the fixup pass we track instruction *count* positions, not byte positions,
    /// since serialization happens after codegen. The label system uses instruction-index
    /// positions, and the fixup pass uses those same indices.
    ///
    /// For tests using code-byte fixups directly, the labels module's apply_fixups
    /// works with raw byte buffers. The instruction-level system marks by instruction index.
    pub fn mark_label_here(&mut self, label: Label) {
        let pos = self.instructions.len();
        self.labels.mark(label, pos);
    }

    /// Add a fixup for a branch instruction at the given instruction index.
    pub fn add_fixup(&mut self, instr_idx: usize, label: Label) {
        self.labels.add_fixup(instr_idx, label);
    }

    /// Push the current break/continue label pair onto the loop stack.
    pub fn push_loop(&mut self, break_lbl: Label, continue_lbl: Label) {
        self.loop_stack.push((break_lbl, continue_lbl));
    }

    /// Pop the innermost loop's label pair.
    pub fn pop_loop(&mut self) {
        self.loop_stack.pop();
    }

    /// Get the innermost loop's break label, panicking if not in a loop.
    pub fn break_label(&self) -> Label {
        self.loop_stack.last().expect("break outside loop").0
    }

    /// Get the innermost loop's continue label, panicking if not in a loop.
    pub fn continue_label(&self) -> Label {
        self.loop_stack.last().expect("continue outside loop").1
    }
}

// ─── Error pre-pass ───────────────────────────────────────────────────────────

/// Scan a TypedAst for any TypedExpr::Error or TypedStmt::Error nodes.
///
/// This was previously used as a file-level abort gate in `emit_all_bodies`.
/// It is now superseded by per-function checks using `expr_has_error` directly,
/// but is retained as a utility function (used by tests and potentially by
/// other callers that want a quick whole-AST check).
#[allow(dead_code)]
pub fn has_error_nodes(typed_ast: &TypedAst) -> bool {
    for decl in &typed_ast.decls {
        match decl {
            TypedDecl::Fn { body, .. } => {
                if expr_has_error(body) {
                    return true;
                }
            }
            TypedDecl::Impl { methods, .. } => {
                for (_, body) in methods {
                    if expr_has_error(body) {
                        return true;
                    }
                }
            }
            TypedDecl::Const { value, .. }
            | TypedDecl::Global { value, .. }
            | TypedDecl::FieldDefault { value, .. } => {
                if expr_has_error(value) {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// Recursively check a TypedExpr for any Error nodes.
fn expr_has_error(expr: &TypedExpr) -> bool {
    match expr {
        TypedExpr::Error { .. } => return true,
        TypedExpr::Block { stmts, tail, .. } => {
            for stmt in stmts {
                if stmt_has_error(stmt) {
                    return true;
                }
            }
            if let Some(t) = tail
                && expr_has_error(t)
            {
                return true;
            }
        }
        TypedExpr::If {
            condition,
            then_branch,
            else_branch,
            ..
        } => {
            if expr_has_error(condition) || expr_has_error(then_branch) {
                return true;
            }
            if let Some(e) = else_branch
                && expr_has_error(e)
            {
                return true;
            }
        }
        TypedExpr::Binary { left, right, .. } => {
            if expr_has_error(left) || expr_has_error(right) {
                return true;
            }
        }
        TypedExpr::UnaryPrefix { expr: inner, .. } | TypedExpr::Copy { expr: inner, .. } => {
            if expr_has_error(inner) {
                return true;
            }
        }
        TypedExpr::Call { callee, args, .. } => {
            if expr_has_error(callee) {
                return true;
            }
            for arg in args {
                if expr_has_error(arg) {
                    return true;
                }
            }
        }
        TypedExpr::Field { receiver, .. } | TypedExpr::ComponentAccess { receiver, .. } => {
            if expr_has_error(receiver) {
                return true;
            }
        }
        TypedExpr::Index {
            receiver, index, ..
        } => {
            if expr_has_error(receiver) || expr_has_error(index) {
                return true;
            }
        }
        TypedExpr::Assign { target, value, .. } => {
            if expr_has_error(target) || expr_has_error(value) {
                return true;
            }
        }
        TypedExpr::New { fields, .. } => {
            for (_, v) in fields {
                if expr_has_error(v) {
                    return true;
                }
            }
        }
        TypedExpr::ArrayLit { elements, .. } | TypedExpr::NewEnum { elements, .. } => {
            for e in elements {
                if expr_has_error(e) {
                    return true;
                }
            }
        }
        TypedExpr::Range { start, end, .. } => {
            if let Some(s) = start
                && expr_has_error(s)
            {
                return true;
            }
            if let Some(e) = end
                && expr_has_error(e)
            {
                return true;
            }
        }
        TypedExpr::Spawn { expr: inner, .. }
        | TypedExpr::Join { expr: inner, .. }
        | TypedExpr::Cancel { expr: inner, .. }
        | TypedExpr::Defer { expr: inner, .. } => {
            if expr_has_error(inner) {
                return true;
            }
        }
        TypedExpr::Lambda { body, .. } => {
            if expr_has_error(body) {
                return true;
            }
        }
        TypedExpr::Match {
            scrutinee, arms, ..
        } => {
            if expr_has_error(scrutinee) {
                return true;
            }
            for arm in arms {
                if expr_has_error(&arm.body) {
                    return true;
                }
            }
        }
        TypedExpr::Return { value, .. } => {
            if let Some(v) = value
                && expr_has_error(v)
            {
                return true;
            }
        }
        // Leaf nodes with no children to recurse into
        TypedExpr::Literal { .. }
        | TypedExpr::Var { .. }
        | TypedExpr::GlobalRef { .. }
        | TypedExpr::SelfRef { .. }
        | TypedExpr::FieldDefault { .. }
        | TypedExpr::Path { .. }
        | TypedExpr::Crash { .. }
        | TypedExpr::TypeOf { .. } => {} // Crash is intentional runtime panic, not a compile error
    }
    false
}

/// Recursively check a TypedStmt for any Error nodes.
fn stmt_has_error(stmt: &TypedStmt) -> bool {
    match stmt {
        TypedStmt::Error { .. } => true,
        TypedStmt::Let { value, .. } => expr_has_error(value),
        TypedStmt::Expr { expr, .. } => expr_has_error(expr),
        TypedStmt::Return { value, .. } => value.as_ref().is_some_and(expr_has_error),
        TypedStmt::Transition { call, .. } => expr_has_error(call),
        TypedStmt::For { iterable, body, .. } => {
            if expr_has_error(iterable) {
                return true;
            }
            body.iter().any(stmt_has_error)
        }
        TypedStmt::While {
            condition, body, ..
        } => {
            if expr_has_error(condition) {
                return true;
            }
            body.iter().any(stmt_has_error)
        }
        TypedStmt::Atomic { body, .. } => body.iter().any(stmt_has_error),
        TypedStmt::Break { value, .. } => value.as_ref().is_some_and(expr_has_error),
        TypedStmt::Continue { .. } => false,
    }
}

// ─── emit_all_bodies ──────────────────────────────────────────────────────────

/// Emit all method bodies from the TypedAst.
///
/// Per-function: if a function body contains Error nodes it is skipped and a
/// diagnostic (E9001) is emitted for that function.  Other functions in the
/// same file continue to be compiled normally.  Lambda bodies are also emitted
/// using the provided `lambda_infos`.
///
/// This replaces the old file-level `has_error_nodes` abort with per-function
/// skip logic so that the LSP can still return valid bodies for unbroken
/// functions even when sibling functions contain syntax errors.
pub fn emit_all_bodies(
    typed_ast: &TypedAst,
    interner: &TyInterner,
    builder: &ModuleBuilder,
    lambda_infos: &[closure::LambdaInfo],
    struct_field_types: &FxHashMap<DefId, Vec<(String, crate::check::ty::Ty)>>,
    reflectable_infos: &[ReflectableInfo],
) -> (Vec<EmittedBody>, Vec<writ_diagnostics::Diagnostic>) {
    emit_all_bodies_excluding(
        typed_ast,
        interner,
        builder,
        lambda_infos,
        struct_field_types,
        reflectable_infos,
        &HashSet::new(),
    )
}

/// Emit executable bodies while omitting conditionally suppressed functions.
pub(in crate::emit) fn emit_all_bodies_excluding(
    typed_ast: &TypedAst,
    interner: &TyInterner,
    builder: &ModuleBuilder,
    lambda_infos: &[closure::LambdaInfo],
    struct_field_types: &FxHashMap<DefId, Vec<(String, crate::check::ty::Ty)>>,
    reflectable_infos: &[ReflectableInfo],
    skipped_def_ids: &HashSet<DefId>,
) -> (Vec<EmittedBody>, Vec<writ_diagnostics::Diagnostic>) {
    let mut diags = Vec::new();
    let mut bodies = Vec::new();
    let mut default_bodies = Vec::new();
    let file_of = |def_id: DefId| Some(typed_ast.def_map.arena.get(def_id)?.file_id);
    let mut lambda_exprs: Vec<(DefId, &TypedExpr)> = Vec::new();
    collect_lambda_exprs_from_ast(typed_ast, skipped_def_ids, &mut lambda_exprs);
    assert_eq!(
        lambda_exprs.len(),
        lambda_infos.len(),
        "lambda pre-scan and body traversal must discover the same expressions"
    );
    let lambda_ordinals: FxHashMap<usize, usize> = lambda_exprs
        .iter()
        .enumerate()
        .map(|(ordinal, (_, expr))| (*expr as *const TypedExpr as usize, ordinal))
        .collect();

    for decl in &typed_ast.decls {
        match decl {
            TypedDecl::Fn { def_id, body, .. } if !skipped_def_ids.contains(def_id) => {
                // Per-function error check: skip broken bodies instead of aborting all.
                if expr_has_error(body) {
                    // Look up a human-readable name for the diagnostic.
                    let fn_name = typed_ast
                        .def_map
                        .arena
                        .get(*def_id)
                        .map(|e| e.name.as_str())
                        .unwrap_or("<unknown>");
                    diags.push(
                        writ_diagnostics::Diagnostic::error(
                            "E9001",
                            format!(
                                "Skipping function '{}' due to syntax errors in body",
                                fn_name
                            ),
                        )
                        .build(),
                    );
                    continue;
                }
                let mut emitter = BodyEmitter::new(builder, interner, struct_field_types);
                emitter.lambda_ordinals = Some(&lambda_ordinals);
                emitter.current_method_def_id = Some(*def_id);
                emitter.returns_option = builder
                    .find_method_handle(*def_id)
                    .is_some_and(|handle| builder.method_returns_option(handle));
                // Pre-allocate parameter registers r0..r(n-1) per IL spec section 2.16.2.
                // Parameters are allocated in declaration order before any body emission,
                // ensuring all branches of the body find parameters in stable registers.
                if let Some(params) = builder.get_fn_params(*def_id) {
                    for (name, ty) in params.clone() {
                        let r = emitter.alloc_reg(ty);
                        emitter.locals.insert(name.clone(), r);
                        // Parameters are live from the start of the method body.
                        emitter.debug_locals.push((r, name, 0, u32::MAX));
                    }
                }
                let result_reg = expr::emit_expr(&mut emitter, body);
                // Append implicit trailing return so the VM never falls off the end.
                if body.ty() == Ty(4) {
                    emitter.emit(Instruction::RetVoid);
                } else {
                    let result_reg =
                        stmt::coerce_option_return(&mut emitter, body.ty(), result_reg);
                    emitter.emit(Instruction::Ret { r_src: result_reg });
                }
                let reg_count = emitter.regs.reg_count();
                let reg_types = emitter.regs.types().to_vec();
                bodies.push(EmittedBody {
                    method_def_id: Some(*def_id),
                    file: file_of(*def_id),
                    instructions: emitter.instructions,
                    reg_count,
                    reg_types,
                    source_spans: emitter.source_spans,
                    debug_locals: emitter.debug_locals,
                    pending_strings: emitter.pending_strings,
                    label_allocator: emitter.labels,
                });
            }
            TypedDecl::Impl {
                def_id: impl_def_id,
                methods,
            } => {
                let methods = builder.methods_in_order(*impl_def_id, methods);
                for (method_idx, (_, (def_id, body))) in methods.into_iter().enumerate() {
                    if expr_has_error(body) {
                        let method_name = typed_ast
                            .def_map
                            .arena
                            .get(*def_id)
                            .map(|e| e.name.as_str())
                            .unwrap_or("<unknown>");
                        diags.push(
                            writ_diagnostics::Diagnostic::error(
                                "E9001",
                                format!(
                                    "Skipping method '{}' due to syntax errors in body",
                                    method_name
                                ),
                            )
                            .build(),
                        );
                        continue;
                    }
                    let mut emitter = BodyEmitter::new(builder, interner, struct_field_types);
                    emitter.lambda_ordinals = Some(&lambda_ordinals);
                    emitter.current_method_def_id = Some(*def_id);
                    // Pre-allocate parameter registers r0..r(n-1) per IL spec section 2.16.2.
                    //
                    // BUG FIX: All impl methods share the same DefId (the impl block's DefId),
                    // so fn_param_map only retains the LAST method's params. Use the handle-based
                    // impl_method_param_map which is indexed by MethodDefHandle for unambiguous
                    // per-method param lookup. Fall back to fn_param_map for non-impl methods.
                    let method_handle_idx =
                        builder.find_impl_method_handle(*impl_def_id, method_idx);
                    emitter.returns_option = method_handle_idx
                        .is_some_and(|handle| builder.method_returns_option(handle));
                    let params_opt = method_handle_idx
                        .and_then(|h| builder.get_fn_params_by_handle(h))
                        .or_else(|| builder.get_fn_params(*def_id));
                    if let Some(params) = params_opt {
                        for (name, ty) in params.clone() {
                            let r = emitter.alloc_reg(ty);
                            emitter.locals.insert(name.clone(), r);
                            emitter.debug_locals.push((r, name, 0, u32::MAX));
                        }
                    }
                    let result_reg = expr::emit_expr(&mut emitter, body);
                    // Append implicit trailing return so the VM never falls off the end.
                    if body.ty() == Ty(4) {
                        emitter.emit(Instruction::RetVoid);
                    } else {
                        let result_reg =
                            stmt::coerce_option_return(&mut emitter, body.ty(), result_reg);
                        emitter.emit(Instruction::Ret { r_src: result_reg });
                    }
                    let reg_count = emitter.regs.reg_count();
                    let reg_types = emitter.regs.types().to_vec();
                    bodies.push(EmittedBody {
                        method_def_id: Some(*def_id),
                        file: file_of(*def_id),
                        instructions: emitter.instructions,
                        reg_count,
                        reg_types,
                        source_spans: emitter.source_spans,
                        debug_locals: emitter.debug_locals,
                        pending_strings: emitter.pending_strings,
                        label_allocator: emitter.labels,
                    });
                }
            }
            TypedDecl::Const { def_id, value } => {
                if expr_has_error(value) {
                    let name = typed_ast
                        .def_map
                        .arena
                        .get(*def_id)
                        .map(|e| e.name.as_str())
                        .unwrap_or("<unknown>");
                    diags.push(
                        writ_diagnostics::Diagnostic::error(
                            "E9001",
                            format!("Skipping const '{}' due to syntax errors in value", name),
                        )
                        .build(),
                    );
                    continue;
                }
                let mut emitter = BodyEmitter::new(builder, interner, struct_field_types);
                emitter.lambda_ordinals = Some(&lambda_ordinals);
                emitter.current_method_def_id = Some(*def_id);

                // Try constant folding first — emit a single load instruction.
                let r = if let Some(folded) = const_fold::const_fold(value, interner) {
                    match &folded {
                        TypedLiteral::Int(v) => {
                            let r = emitter.alloc_reg(Ty(0)); // Int
                            emitter.emit(Instruction::LoadInt {
                                r_dst: r,
                                value: *v,
                            });
                            r
                        }
                        TypedLiteral::Float(v) => {
                            let r = emitter.alloc_reg(Ty(1)); // Float
                            emitter.emit(Instruction::LoadFloat {
                                r_dst: r,
                                value: *v,
                            });
                            r
                        }
                        TypedLiteral::Bool(true) => {
                            let r = emitter.alloc_reg(Ty(2)); // Bool
                            emitter.emit(Instruction::LoadTrue { r_dst: r });
                            r
                        }
                        TypedLiteral::Bool(false) => {
                            let r = emitter.alloc_reg(Ty(2)); // Bool
                            emitter.emit(Instruction::LoadFalse { r_dst: r });
                            r
                        }
                        TypedLiteral::String(_) => {
                            // String constants: emit via normal expr path (handles interning)
                            expr::emit_expr(&mut emitter, value)
                        }
                    }
                } else {
                    // Non-foldable: emit the full expression
                    expr::emit_expr(&mut emitter, value)
                };

                emitter.emit(Instruction::Ret { r_src: r });

                let reg_count = emitter.regs.reg_count();
                let reg_types = emitter.regs.types().to_vec();
                bodies.push(EmittedBody {
                    method_def_id: Some(*def_id),
                    file: file_of(*def_id),
                    instructions: emitter.instructions,
                    reg_count,
                    reg_types,
                    source_spans: emitter.source_spans,
                    debug_locals: emitter.debug_locals,
                    pending_strings: emitter.pending_strings,
                    label_allocator: emitter.labels,
                });
            }
            TypedDecl::Global { def_id, value } => {
                if expr_has_error(value) {
                    let name = typed_ast
                        .def_map
                        .arena
                        .get(*def_id)
                        .map(|e| e.name.as_str())
                        .unwrap_or("<unknown>");
                    diags.push(
                        writ_diagnostics::Diagnostic::error(
                            "E9001",
                            format!("Skipping global '{}' due to syntax errors in value", name),
                        )
                        .build(),
                    );
                    continue;
                }
                // Global initializers: emit without const folding (may be non-constant).
                let mut emitter = BodyEmitter::new(builder, interner, struct_field_types);
                emitter.lambda_ordinals = Some(&lambda_ordinals);
                emitter.current_method_def_id = Some(*def_id);
                let r = expr::emit_expr(&mut emitter, value);
                emitter.emit(Instruction::Ret { r_src: r });
                let reg_count = emitter.regs.reg_count();
                let reg_types = emitter.regs.types().to_vec();
                bodies.push(EmittedBody {
                    method_def_id: Some(*def_id),
                    file: file_of(*def_id),
                    instructions: emitter.instructions,
                    reg_count,
                    reg_types,
                    source_spans: emitter.source_spans,
                    debug_locals: emitter.debug_locals,
                    pending_strings: emitter.pending_strings,
                    label_allocator: emitter.labels,
                });
            }
            TypedDecl::FieldDefault {
                owner,
                field,
                ty,
                value,
                ..
            } => {
                let mut emitter = BodyEmitter::new(builder, interner, struct_field_types);
                emitter.lambda_ordinals = Some(&lambda_ordinals);
                emitter.returns_option = matches!(
                    interner.kind(interner.resolve_infer(*ty)),
                    TyKind::Option(_)
                );
                if expr_has_error(value) {
                    let message = format!("Skipping the default of '{field}' due to errors in it");
                    diags.push(writ_diagnostics::Diagnostic::error("E9001", message).build());
                    emitter.emit(Instruction::RetVoid);
                } else {
                    let r = expr::emit_expr(&mut emitter, value);
                    let r_src = stmt::coerce_option_return(&mut emitter, value.ty(), r);
                    emitter.emit(Instruction::Ret { r_src });
                }
                default_bodies.push(EmittedBody {
                    method_def_id: None,
                    file: file_of(*owner),
                    reg_count: emitter.regs.reg_count(),
                    reg_types: emitter.regs.types().to_vec(),
                    instructions: emitter.instructions,
                    source_spans: emitter.source_spans,
                    debug_locals: emitter.debug_locals,
                    pending_strings: emitter.pending_strings,
                    label_allocator: emitter.labels,
                });
            }
            _ => {}
        }
    }

    // Emit synthetic Reflectable get_type() bodies BEFORE lambda bodies.
    //
    // Ordering requirement: Reflectable MethodDefs are added during collect_defs (before
    // pre_scan_lambdas), so they appear first in the MethodDef table after finalize's
    // stable sort by parent TypeDefHandle. Lambda MethodDefs are added by pre_scan_lambdas
    // which runs after collect_defs. Bodies are matched to orphaned MethodDefs (def_id=None)
    // in positional order by the serializer. Therefore, reflectable bodies must come BEFORE
    // lambda bodies in the bodies Vec.
    //
    // Each synthetic body: r0 = self (pre-allocated), r1 = TYPEOF result, TYPEOF r1 type_idx, RET r1.
    for info in reflectable_infos {
        // Resolve the type_idx: use the TypeDef's finalized MetadataToken for TYPEOF.
        // This is the same token returned by token_for_def(def_id) post-finalize.
        let type_idx = builder.token_for_def(info.def_id).map(|t| t.0).unwrap_or(0);

        // r0 = self (Ty placeholder — self type is not used for IL execution correctness)
        // r1 = TYPEOF result (also Ty placeholder — only reg index matters for TYPEOF dst)
        let self_ty = Ty(0); // Int placeholder — type doesn't affect IL execution
        let type_ty = Ty(0); // Int placeholder — Type return type

        let instructions = vec![
            Instruction::TypeOf { r_dst: 1, type_idx },
            Instruction::Ret { r_src: 1 },
        ];

        bodies.push(EmittedBody {
            method_def_id: None, // synthetic method — no source DefId
            file: None,
            instructions,
            reg_count: 2, // r0 = self, r1 = TYPEOF result
            reg_types: vec![self_ty, type_ty],
            source_spans: Vec::new(),
            debug_locals: Vec::new(),
            pending_strings: Vec::new(),
            label_allocator: labels::LabelAllocator::new(),
        });

        if let Some(Equality::Written { ty, variants, .. }) = builder.equality.get(&info.def_id) {
            let mut emitter = BodyEmitter::new(builder, interner, struct_field_types);
            expr::emit_written_equality(&mut emitter, info.def_id, *ty, variants);
            bodies.push(EmittedBody {
                method_def_id: None,
                file: None,
                reg_count: emitter.regs.reg_count(),
                reg_types: emitter.regs.types().to_vec(),
                instructions: emitter.instructions,
                source_spans: Vec::new(),
                debug_locals: Vec::new(),
                pending_strings: Vec::new(),
                label_allocator: emitter.labels,
            });
        }
    }

    // The rows of the defaults follow those of the types.
    bodies.append(&mut default_bodies);

    // Emit lambda bodies as separate EmittedBody entries.
    // lambda_infos[i] corresponds to the i-th Lambda node discovered by pre_scan_lambdas.
    // `lambda_exprs` was collected before named-body emission so every emitter
    // could use the same stable module-wide ordinal map.

    for (i, (owner, lambda_expr)) in lambda_exprs.iter().enumerate() {
        let info = &lambda_infos[i];

        // Extract params and body from the Lambda node itself.
        let (params, ret_ty, lambda_body) = match lambda_expr {
            TypedExpr::Lambda {
                params,
                ret_ty,
                body,
                ..
            } => (params.as_slice(), *ret_ty, body.as_ref()),
            _ => continue,
        };

        let mut emitter = BodyEmitter::new(builder, interner, struct_field_types);
        emitter.lambda_ordinals = Some(&lambda_ordinals);
        emitter.returns_option = matches!(
            interner.kind(interner.resolve_infer(ret_ty)),
            TyKind::Option(_)
        );

        // A capturing lambda receives its environment as the delegate target in r0.
        // Explicit source parameters must immediately follow all entry parameters;
        // captured values are ordinary temporaries and are loaded only afterward.
        if !info.captures_info.is_empty() {
            // r0 = capture struct reference (passed as the delegate target)
            let env_ty = crate::check::ty::Ty(4); // Void placeholder — synthetic type has no Ty
            emitter.alloc_reg(env_ty);
        }

        // Zero-capture lambdas are static, so their first explicit parameter is
        // r0. Capturing lambdas are instance methods, so parameters start at r1.
        for (pname, pty) in params {
            let r_param = emitter.alloc_reg(*pty);
            emitter.locals.insert(pname.clone(), r_param);
        }

        if !info.captures_info.is_empty() {
            let closure_name = format!("__closure_{}", info.closure_idx);
            let r_self = 0;
            for (cap_name, cap_ty) in &info.captures_info {
                let r_cap = emitter.alloc_reg(*cap_ty);
                let field_token = builder
                    .field_token_by_name_on_closure(&closure_name, cap_name)
                    .unwrap_or_else(|| {
                        panic!("checked closure capture `{cap_name}` has no FieldDef token")
                    });
                emitter.emit(Instruction::GetField {
                    r_dst: r_cap,
                    r_obj: r_self,
                    field_token,
                });
                emitter.locals.insert(cap_name.clone(), r_cap);
            }
        }

        let r = expr::emit_expr(&mut emitter, lambda_body);
        if lambda_body.ty() == Ty(4) {
            emitter.emit(Instruction::RetVoid);
        } else {
            let r = stmt::coerce_option_return(&mut emitter, lambda_body.ty(), r);
            emitter.emit(Instruction::Ret { r_src: r });
        }

        // Lambda bodies have no source DefId — use None.
        // The serializer matches lambda MethodDefs by name pattern, not DefId.
        let reg_count = emitter.regs.reg_count();
        let reg_types = emitter.regs.types().to_vec();
        bodies.push(EmittedBody {
            method_def_id: None,
            file: file_of(*owner),
            instructions: emitter.instructions,
            reg_count,
            reg_types,
            source_spans: emitter.source_spans,
            debug_locals: emitter.debug_locals,
            pending_strings: emitter.pending_strings,
            label_allocator: emitter.labels,
        });
    }

    (bodies, diags)
}

/// Walk the TypedAst in the same pre-order as `pre_scan_lambdas` and collect
/// references to each Lambda expression node (not just the body), with the definition
/// that contains it.
fn collect_lambda_exprs_from_ast<'a>(
    typed_ast: &'a TypedAst,
    skipped_def_ids: &HashSet<DefId>,
    out: &mut Vec<(DefId, &'a TypedExpr)>,
) {
    let mut collect = |owner: DefId, expr: &'a TypedExpr| {
        let mut found = Vec::new();
        collect_lambda_exprs_from_expr(expr, &mut found);
        out.extend(found.into_iter().map(|lambda| (owner, lambda)));
    };
    for decl in &typed_ast.decls {
        match decl {
            TypedDecl::Fn { def_id, body, .. } if !skipped_def_ids.contains(def_id) => {
                collect(*def_id, body);
            }
            TypedDecl::Impl { methods, .. } => {
                for (def_id, body) in methods {
                    collect(*def_id, body);
                }
            }
            TypedDecl::Const { def_id, value } | TypedDecl::Global { def_id, value } => {
                collect(*def_id, value);
            }
            TypedDecl::FieldDefault { owner, value, .. } => collect(*owner, value),
            _ => {}
        }
    }
}

/// Walk an expression in the same pre-order as `scan_expr_for_lambdas`,
/// collecting the Lambda node itself (not just its body).
fn collect_lambda_exprs_from_expr<'a>(expr: &'a TypedExpr, out: &mut Vec<&'a TypedExpr>) {
    match expr {
        TypedExpr::Lambda { body, .. } => {
            // Collect this Lambda node itself (so we have access to params + captures + body),
            // then recurse into the body for nested lambdas.
            out.push(expr);
            collect_lambda_exprs_from_expr(body, out);
        }
        TypedExpr::Block { stmts, tail, .. } => {
            for stmt in stmts {
                collect_lambda_exprs_from_stmt(stmt, out);
            }
            if let Some(t) = tail {
                collect_lambda_exprs_from_expr(t, out);
            }
        }
        TypedExpr::If {
            condition,
            then_branch,
            else_branch,
            ..
        } => {
            collect_lambda_exprs_from_expr(condition, out);
            collect_lambda_exprs_from_expr(then_branch, out);
            if let Some(e) = else_branch {
                collect_lambda_exprs_from_expr(e, out);
            }
        }
        TypedExpr::Binary { left, right, .. } => {
            collect_lambda_exprs_from_expr(left, out);
            collect_lambda_exprs_from_expr(right, out);
        }
        TypedExpr::UnaryPrefix { expr: inner, .. } | TypedExpr::Copy { expr: inner, .. } => {
            collect_lambda_exprs_from_expr(inner, out);
        }
        TypedExpr::Call { callee, args, .. } => {
            collect_lambda_exprs_from_expr(callee, out);
            for arg in args {
                collect_lambda_exprs_from_expr(arg, out);
            }
        }
        TypedExpr::Field { receiver, .. } | TypedExpr::ComponentAccess { receiver, .. } => {
            collect_lambda_exprs_from_expr(receiver, out);
        }
        TypedExpr::Index {
            receiver, index, ..
        } => {
            collect_lambda_exprs_from_expr(receiver, out);
            collect_lambda_exprs_from_expr(index, out);
        }
        TypedExpr::Assign { target, value, .. } => {
            collect_lambda_exprs_from_expr(target, out);
            collect_lambda_exprs_from_expr(value, out);
        }
        TypedExpr::New { fields, .. } => {
            for (_, v) in fields {
                collect_lambda_exprs_from_expr(v, out);
            }
        }
        TypedExpr::ArrayLit { elements, .. } | TypedExpr::NewEnum { elements, .. } => {
            for e in elements {
                collect_lambda_exprs_from_expr(e, out);
            }
        }
        TypedExpr::Range { start, end, .. } => {
            if let Some(s) = start {
                collect_lambda_exprs_from_expr(s, out);
            }
            if let Some(e) = end {
                collect_lambda_exprs_from_expr(e, out);
            }
        }
        TypedExpr::Spawn { expr: inner, .. }
        | TypedExpr::Join { expr: inner, .. }
        | TypedExpr::Cancel { expr: inner, .. }
        | TypedExpr::Defer { expr: inner, .. } => {
            collect_lambda_exprs_from_expr(inner, out);
        }
        TypedExpr::Match {
            scrutinee, arms, ..
        } => {
            collect_lambda_exprs_from_expr(scrutinee, out);
            for arm in arms {
                collect_lambda_exprs_from_expr(&arm.body, out);
            }
        }
        TypedExpr::Return { value, .. } => {
            if let Some(v) = value {
                collect_lambda_exprs_from_expr(v, out);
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

/// Walk a statement for lambda expressions.
fn collect_lambda_exprs_from_stmt<'a>(stmt: &'a TypedStmt, out: &mut Vec<&'a TypedExpr>) {
    match stmt {
        TypedStmt::Let { value, .. } => collect_lambda_exprs_from_expr(value, out),
        TypedStmt::Expr { expr, .. } => collect_lambda_exprs_from_expr(expr, out),
        TypedStmt::Return { value, .. } => {
            if let Some(v) = value {
                collect_lambda_exprs_from_expr(v, out);
            }
        }
        TypedStmt::Transition { call, .. } => collect_lambda_exprs_from_expr(call, out),
        TypedStmt::For { iterable, body, .. } => {
            collect_lambda_exprs_from_expr(iterable, out);
            for s in body {
                collect_lambda_exprs_from_stmt(s, out);
            }
        }
        TypedStmt::While {
            condition, body, ..
        } => {
            collect_lambda_exprs_from_expr(condition, out);
            for s in body {
                collect_lambda_exprs_from_stmt(s, out);
            }
        }
        TypedStmt::Atomic { body, .. } => {
            for s in body {
                collect_lambda_exprs_from_stmt(s, out);
            }
        }
        TypedStmt::Break { value, .. } => {
            if let Some(v) = value {
                collect_lambda_exprs_from_expr(v, out);
            }
        }
        TypedStmt::Continue { .. } | TypedStmt::Error { .. } => {}
    }
}
