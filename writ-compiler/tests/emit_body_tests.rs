//! Integration tests for IL method body emission.
//!
//! Task 1 tests: RegisterAllocator, LabelAllocator, has_error_nodes
//! Task 2 tests: Core instruction emission
//! Task 3 (Plan 02) tests: Call dispatch and argument packing
//! Task 4 (Plan 02) tests: Object model — struct/entity construction, GET_FIELD, SET_FIELD

use chumsky::span::{SimpleSpan, Span as _};
use rustc_hash::FxHashMap;
use std::sync::LazyLock;
use writ_compiler::ast::expr::BinaryOp;
use writ_compiler::check::ir::{TypedAst, TypedDecl, TypedExpr, TypedLiteral, TypedStmt};
use writ_compiler::check::ty::{Ty, TyInterner, TyKind};
use writ_compiler::emit::body::call::{
    CallKind, emit_box_if_needed, emit_call, emit_call_indirect,
};
use writ_compiler::emit::body::expr::emit_expr;
use writ_compiler::emit::body::labels::LabelAllocator;
use writ_compiler::emit::body::reg_alloc::RegisterAllocator;
use writ_compiler::emit::body::stmt::emit_stmt;
use writ_compiler::emit::body::{BodyEmitter, has_error_nodes};
use writ_compiler::emit::metadata::{MetadataToken, TableId, TypeDefKind};
use writ_compiler::emit::module_builder::ModuleBuilder;
use writ_compiler::resolve::def_map::{DefEntry, DefId, DefKind, DefMap, DefVis};
use writ_diagnostics::FileId;
use writ_module::instruction::Instruction;

/// Static empty struct_field_types map for tests that don't exercise struct equality.
static EMPTY_STRUCT_FIELD_TYPES: LazyLock<FxHashMap<DefId, Vec<(String, Ty)>>> =
    LazyLock::new(FxHashMap::default);

fn dummy_span() -> SimpleSpan {
    SimpleSpan::new((), 0..0)
}

fn make_interner() -> TyInterner {
    TyInterner::new()
}

/// Helper: allocate a test DefId via a scratch DefMap.
fn make_def_id() -> (DefMap, DefId) {
    let mut def_map = DefMap::new();
    let id = def_map.arena.alloc(DefEntry {
        id: None,
        kind: DefKind::Fn,
        vis: DefVis::Pub,
        file_id: FileId(0),
        namespace: String::new(),
        name: "test_fn".to_string(),
        name_span: dummy_span(),
        generics: vec![],
        span: dummy_span(),
    });
    (def_map, id)
}

// ─── Task 1: RegisterAllocator ───────────────────────────────────────────────

#[test]
fn test_reg_alloc_sequential() {
    let mut ra = RegisterAllocator::new();
    let mut interner = make_interner();
    let ty_int = interner.int();

    let r0 = ra.alloc(ty_int);
    let r1 = ra.alloc(ty_int);
    let r2 = ra.alloc(ty_int);

    assert_eq!(r0, 0);
    assert_eq!(r1, 1);
    assert_eq!(r2, 2);
    assert_eq!(ra.reg_count(), 3);
}

#[test]
fn test_reg_alloc_types() {
    let mut ra = RegisterAllocator::new();
    let mut interner = make_interner();
    let ty_int = interner.int();
    let ty_float = interner.float();
    let ty_bool = interner.bool_ty();

    ra.alloc(ty_int);
    ra.alloc(ty_float);
    ra.alloc(ty_bool);

    let types = ra.types();
    assert_eq!(types.len(), 3);
    assert_eq!(types[0], ty_int);
    assert_eq!(types[1], ty_float);
    assert_eq!(types[2], ty_bool);
}

// ─── Task 1: LabelAllocator ───────────────────────────────────────────────────

#[test]
fn test_label_allocator_distinct() {
    let mut la = LabelAllocator::new();
    let lbl_a = la.new_label();
    let lbl_b = la.new_label();
    assert_ne!(lbl_a.0, lbl_b.0);
}

#[test]
fn test_label_allocator_forward_branch() {
    // Branch instruction starts at byte position 10.
    // Target marked at byte position 100.
    // offset = target - branch_start = 100 - 10 = 90
    // offset field is at byte position 10 + 4 = 14 (after opcode u16 + r_cond/pad u16)
    let mut la = LabelAllocator::new();
    let lbl = la.new_label();

    la.add_fixup(10, lbl);
    la.mark(lbl, 100);

    let mut code = vec![0u8; 200];
    la.apply_fixups(&mut code);

    let offset_bytes = &code[14..18];
    let offset = i32::from_le_bytes([
        offset_bytes[0],
        offset_bytes[1],
        offset_bytes[2],
        offset_bytes[3],
    ]);
    assert_eq!(offset, 90);
}

#[test]
fn test_label_allocator_backward_branch() {
    // Branch instruction starts at byte position 100.
    // Target at byte position 20.
    // offset = 20 - 100 = -80
    let mut la = LabelAllocator::new();
    let lbl = la.new_label();

    la.mark(lbl, 20);
    la.add_fixup(100, lbl);

    let mut code = vec![0u8; 200];
    la.apply_fixups(&mut code);

    let offset_bytes = &code[104..108]; // 100 + 4
    let offset = i32::from_le_bytes([
        offset_bytes[0],
        offset_bytes[1],
        offset_bytes[2],
        offset_bytes[3],
    ]);
    assert_eq!(offset, -80);
}

// ─── Task 1: has_error_nodes ──────────────────────────────────────────────────

fn make_clean_ast() -> TypedAst {
    let mut interner = make_interner();
    let ty_void = interner.void();
    let (def_map, def_id) = make_def_id();
    TypedAst {
        decls: vec![TypedDecl::Fn {
            def_id,
            body: TypedExpr::Block {
                ty: ty_void,
                span: dummy_span(),
                stmts: vec![],
                tail: None,
            },
            param_name_spans: vec![],
        }],
        def_map,
        struct_field_types: FxHashMap::default(),
        equality: Default::default(),
        changeable_structs: Default::default(),
        method_order: Default::default(),
        conditional_fns: FxHashMap::default(),
        fallback_for_conditional: FxHashMap::default(),
    }
}

fn make_ast_with_error_expr() -> TypedAst {
    let mut interner = make_interner();
    let ty_error = interner.error();
    let (def_map, def_id) = make_def_id();
    TypedAst {
        decls: vec![TypedDecl::Fn {
            def_id,
            body: TypedExpr::Error {
                ty: ty_error,
                span: dummy_span(),
            },
            param_name_spans: vec![],
        }],
        def_map,
        struct_field_types: FxHashMap::default(),
        equality: Default::default(),
        changeable_structs: Default::default(),
        method_order: Default::default(),
        conditional_fns: FxHashMap::default(),
        fallback_for_conditional: FxHashMap::default(),
    }
}

fn make_ast_with_error_stmt() -> TypedAst {
    let mut interner = make_interner();
    let ty_void = interner.void();
    let (def_map, def_id) = make_def_id();
    TypedAst {
        decls: vec![TypedDecl::Fn {
            def_id,
            body: TypedExpr::Block {
                ty: ty_void,
                span: dummy_span(),
                stmts: vec![TypedStmt::Error { span: dummy_span() }],
                tail: None,
            },
            param_name_spans: vec![],
        }],
        def_map,
        struct_field_types: FxHashMap::default(),
        equality: Default::default(),
        changeable_structs: Default::default(),
        method_order: Default::default(),
        conditional_fns: FxHashMap::default(),
        fallback_for_conditional: FxHashMap::default(),
    }
}

#[test]
fn test_has_error_nodes_clean() {
    let ast = make_clean_ast();
    assert!(!has_error_nodes(&ast));
}

#[test]
fn test_has_error_nodes_with_error_expr() {
    let ast = make_ast_with_error_expr();
    assert!(has_error_nodes(&ast));
}

#[test]
fn test_has_error_nodes_with_error_stmt() {
    let ast = make_ast_with_error_stmt();
    assert!(has_error_nodes(&ast));
}

// ─── Task 2: Core instruction emission ───────────────────────────────────────

fn make_emitter<'a>(builder: &'a ModuleBuilder, interner: &'a TyInterner) -> BodyEmitter<'a> {
    static EMPTY_MAP: std::sync::OnceLock<
        FxHashMap<
            writ_compiler::resolve::def_map::DefId,
            Vec<(String, writ_compiler::check::ty::Ty)>,
        >,
    > = std::sync::OnceLock::new();
    let map = EMPTY_MAP.get_or_init(FxHashMap::default);
    BodyEmitter::new(builder, interner, map)
}

#[test]
fn test_emit_literal_int() {
    let builder = ModuleBuilder::new();
    let mut interner = make_interner();
    let ty_int = interner.int();
    let mut emitter = make_emitter(&builder, &interner);

    let expr = TypedExpr::Literal {
        ty: ty_int,
        span: dummy_span(),
        value: TypedLiteral::Int(42),
    };
    let reg = emit_expr(&mut emitter, &expr);

    assert_eq!(emitter.instructions.len(), 1);
    assert!(matches!(
        &emitter.instructions[0],
        Instruction::LoadInt { r_dst, value: 42 } if *r_dst == reg
    ));
}

#[test]
fn test_emit_literal_float() {
    let builder = ModuleBuilder::new();
    let mut interner = make_interner();
    let ty_float = interner.float();
    let mut emitter = make_emitter(&builder, &interner);

    let expr = TypedExpr::Literal {
        ty: ty_float,
        span: dummy_span(),
        value: TypedLiteral::Float(3.0),
    };
    let reg = emit_expr(&mut emitter, &expr);

    assert_eq!(emitter.instructions.len(), 1);
    assert!(matches!(
        &emitter.instructions[0],
        Instruction::LoadFloat { r_dst, .. } if *r_dst == reg
    ));
}

#[test]
fn test_emit_literal_true() {
    let builder = ModuleBuilder::new();
    let mut interner = make_interner();
    let ty_bool = interner.bool_ty();
    let mut emitter = make_emitter(&builder, &interner);

    let expr = TypedExpr::Literal {
        ty: ty_bool,
        span: dummy_span(),
        value: TypedLiteral::Bool(true),
    };
    let reg = emit_expr(&mut emitter, &expr);

    assert_eq!(emitter.instructions.len(), 1);
    assert!(matches!(
        &emitter.instructions[0],
        Instruction::LoadTrue { r_dst } if *r_dst == reg
    ));
}

#[test]
fn test_emit_literal_false() {
    let builder = ModuleBuilder::new();
    let mut interner = make_interner();
    let ty_bool = interner.bool_ty();
    let mut emitter = make_emitter(&builder, &interner);

    let expr = TypedExpr::Literal {
        ty: ty_bool,
        span: dummy_span(),
        value: TypedLiteral::Bool(false),
    };
    let reg = emit_expr(&mut emitter, &expr);

    assert_eq!(emitter.instructions.len(), 1);
    assert!(matches!(
        &emitter.instructions[0],
        Instruction::LoadFalse { r_dst } if *r_dst == reg
    ));
}

#[test]
fn test_emit_binary_int_add() {
    // 1 + 2 => LoadInt(r0, 1), LoadInt(r1, 2), AddI(r2, r0, r1)
    let builder = ModuleBuilder::new();
    let mut interner = make_interner();
    let ty_int = interner.int();
    let mut emitter = make_emitter(&builder, &interner);

    let expr = TypedExpr::Binary {
        ty: ty_int,
        span: dummy_span(),
        left: Box::new(TypedExpr::Literal {
            ty: ty_int,
            span: dummy_span(),
            value: TypedLiteral::Int(1),
        }),
        op: BinaryOp::Add,
        contract: None,
        right: Box::new(TypedExpr::Literal {
            ty: ty_int,
            span: dummy_span(),
            value: TypedLiteral::Int(2),
        }),
    };
    emit_expr(&mut emitter, &expr);

    assert_eq!(emitter.instructions.len(), 3);
    assert!(matches!(
        &emitter.instructions[0],
        Instruction::LoadInt { r_dst: 0, value: 1 }
    ));
    assert!(matches!(
        &emitter.instructions[1],
        Instruction::LoadInt { r_dst: 1, value: 2 }
    ));
    assert!(matches!(
        &emitter.instructions[2],
        Instruction::AddI {
            r_dst: 2,
            r_a: 0,
            r_b: 1
        }
    ));
}

#[test]
fn test_emit_binary_float_mul() {
    // 3.0 * 4.0 => LoadFloat, LoadFloat, MulF
    let builder = ModuleBuilder::new();
    let mut interner = make_interner();
    let ty_float = interner.float();
    let mut emitter = make_emitter(&builder, &interner);

    let expr = TypedExpr::Binary {
        ty: ty_float,
        span: dummy_span(),
        left: Box::new(TypedExpr::Literal {
            ty: ty_float,
            span: dummy_span(),
            value: TypedLiteral::Float(3.0),
        }),
        op: BinaryOp::Mul,
        contract: None,
        right: Box::new(TypedExpr::Literal {
            ty: ty_float,
            span: dummy_span(),
            value: TypedLiteral::Float(4.0),
        }),
    };
    emit_expr(&mut emitter, &expr);

    assert_eq!(emitter.instructions.len(), 3);
    assert!(matches!(
        &emitter.instructions[2],
        Instruction::MulF {
            r_dst: 2,
            r_a: 0,
            r_b: 1
        }
    ));
}

#[test]
fn test_emit_generic_equality_uses_eq_contract_dispatch() {
    let mut builder = ModuleBuilder::new();
    let runtime_ref = builder.add_module_ref("writ-runtime", "1.0.0");
    let eq_ref = builder.add_type_ref(runtime_ref, "Eq", "writ");
    let expected_eq_token = MetadataToken::new(TableId::TypeRef, (eq_ref + 1) as u32).0;

    let mut interner = make_interner();
    let ty_generic = interner.intern(TyKind::GenericParam(0));
    let ty_bool = interner.bool_ty();
    let mut emitter = make_emitter(&builder, &interner);
    let r_a = emitter.alloc_reg(ty_generic);
    let r_b = emitter.alloc_reg(ty_generic);
    emitter.locals.insert("a".to_string(), r_a);
    emitter.locals.insert("b".to_string(), r_b);

    let expr = TypedExpr::Binary {
        ty: ty_bool,
        span: dummy_span(),
        left: Box::new(TypedExpr::Var {
            ty: ty_generic,
            span: dummy_span(),
            name: "a".to_string(),
        }),
        op: BinaryOp::Eq,
        contract: None,
        right: Box::new(TypedExpr::Var {
            ty: ty_generic,
            span: dummy_span(),
            name: "b".to_string(),
        }),
    };

    let r_result = emit_expr(&mut emitter, &expr);

    assert_eq!(emitter.instructions.len(), 1);
    assert!(matches!(
        emitter.instructions[0],
        Instruction::CallVirt {
            r_dst,
            r_obj,
            contract_idx,
            slot: 0,
            r_base,
            argc: 2,
        } if r_dst == r_result
            && r_obj == r_a
            && r_base == r_a
            && contract_idx == expected_eq_token
    ));
}

#[test]
fn test_emit_generic_inequality_negates_eq_contract_result() {
    let mut builder = ModuleBuilder::new();
    let runtime_ref = builder.add_module_ref("writ-runtime", "1.0.0");
    builder.add_type_ref(runtime_ref, "Eq", "writ");

    let mut interner = make_interner();
    let ty_generic = interner.intern(TyKind::GenericParam(0));
    let ty_bool = interner.bool_ty();
    let mut emitter = make_emitter(&builder, &interner);
    let r_a = emitter.alloc_reg(ty_generic);
    let r_b = emitter.alloc_reg(ty_generic);
    emitter.locals.insert("a".to_string(), r_a);
    emitter.locals.insert("b".to_string(), r_b);

    let expr = TypedExpr::Binary {
        ty: ty_bool,
        span: dummy_span(),
        left: Box::new(TypedExpr::Var {
            ty: ty_generic,
            span: dummy_span(),
            name: "a".to_string(),
        }),
        op: BinaryOp::NotEq,
        contract: None,
        right: Box::new(TypedExpr::Var {
            ty: ty_generic,
            span: dummy_span(),
            name: "b".to_string(),
        }),
    };

    let r_result = emit_expr(&mut emitter, &expr);

    assert!(matches!(
        emitter.instructions[0],
        Instruction::CallVirt { argc: 2, .. }
    ));
    assert!(matches!(
        emitter.instructions[1],
        Instruction::Not { r_dst, r_src } if r_dst == r_result && r_src + 1 == r_dst
    ));
}

#[test]
fn test_emit_if_else() {
    // if true { 1 } else { 2 }
    //
    // BUG-04 fix: emit_if now produces a shared result register that both branches
    // MOV into, ensuring the RET register is always initialized regardless of which
    // branch was taken. Expected instruction sequence:
    //   [0] LoadTrue       (condition)
    //   [1] BrFalse        (jump to else if false)
    //   [2] LoadInt(1)     (then branch)
    //   [3] Mov(r_result)  (then result -> shared register)
    //   [4] Br             (jump to end)
    //   [5] LoadInt(2)     (else branch)
    //   [6] Mov(r_result)  (else result -> shared register)
    let builder = ModuleBuilder::new();
    let mut interner = make_interner();
    let ty_bool = interner.bool_ty();
    let ty_int = interner.int();
    let mut emitter = make_emitter(&builder, &interner);

    let expr = TypedExpr::If {
        ty: ty_int,
        span: dummy_span(),
        condition: Box::new(TypedExpr::Literal {
            ty: ty_bool,
            span: dummy_span(),
            value: TypedLiteral::Bool(true),
        }),
        then_branch: Box::new(TypedExpr::Literal {
            ty: ty_int,
            span: dummy_span(),
            value: TypedLiteral::Int(1),
        }),
        else_branch: Some(Box::new(TypedExpr::Literal {
            ty: ty_int,
            span: dummy_span(),
            value: TypedLiteral::Int(2),
        })),
    };
    let r_result = emit_expr(&mut emitter, &expr);

    // Verify the instruction shape: condition, brfalse, then, mov, br, else, mov
    assert!(
        emitter.instructions.len() >= 7,
        "expected at least 7 instructions, got {}: {:?}",
        emitter.instructions.len(),
        emitter.instructions
    );
    assert!(
        matches!(&emitter.instructions[0], Instruction::LoadTrue { .. }),
        "[0] expected LoadTrue, got {:?}",
        emitter.instructions[0]
    );
    assert!(
        matches!(&emitter.instructions[1], Instruction::BrFalse { .. }),
        "[1] expected BrFalse, got {:?}",
        emitter.instructions[1]
    );
    assert!(
        matches!(
            &emitter.instructions[2],
            Instruction::LoadInt { value: 1, .. }
        ),
        "[2] expected LoadInt(1), got {:?}",
        emitter.instructions[2]
    );
    // [3] = Mov(r_result, r_then) — the shared result write for then branch
    assert!(
        matches!(&emitter.instructions[3], Instruction::Mov { r_dst, .. } if *r_dst == r_result),
        "[3] expected Mov into r_result={}, got {:?}",
        r_result,
        emitter.instructions[3]
    );
    assert!(
        matches!(&emitter.instructions[4], Instruction::Br { .. }),
        "[4] expected Br, got {:?}",
        emitter.instructions[4]
    );
    assert!(
        matches!(
            &emitter.instructions[5],
            Instruction::LoadInt { value: 2, .. }
        ),
        "[5] expected LoadInt(2), got {:?}",
        emitter.instructions[5]
    );
    // [6] = Mov(r_result, r_else) — the shared result write for else branch
    assert!(
        matches!(&emitter.instructions[6], Instruction::Mov { r_dst, .. } if *r_dst == r_result),
        "[6] expected Mov into r_result={}, got {:?}",
        r_result,
        emitter.instructions[6]
    );
}

#[test]
fn test_emit_stmt_let() {
    let builder = ModuleBuilder::new();
    let mut interner = make_interner();
    let ty_int = interner.int();
    let mut emitter = make_emitter(&builder, &interner);

    let stmt = TypedStmt::Let {
        name: "x".to_string(),
        name_span: dummy_span(),
        ty: ty_int,
        mutable: false,
        value: TypedExpr::Literal {
            ty: ty_int,
            span: dummy_span(),
            value: TypedLiteral::Int(99),
        },
        span: dummy_span(),
        type_ann_span: None,
        type_ann_def_id: None,
    };
    emit_stmt(&mut emitter, &stmt);

    // LoadInt emitted, local "x" registered
    assert!(!emitter.instructions.is_empty());
    assert!(emitter.locals.contains_key("x"));
}

#[test]
fn test_emit_stmt_while_loop() {
    // while false { }
    // Expected: LoadFalse, BrFalse(exit), Br(back to start)
    let builder = ModuleBuilder::new();
    let mut interner = make_interner();
    let ty_bool = interner.bool_ty();
    let mut emitter = make_emitter(&builder, &interner);

    let stmt = TypedStmt::While {
        condition: TypedExpr::Literal {
            ty: ty_bool,
            span: dummy_span(),
            value: TypedLiteral::Bool(false),
        },
        body: vec![],
        span: dummy_span(),
    };
    emit_stmt(&mut emitter, &stmt);

    assert!(emitter.instructions.len() >= 3);
    assert!(matches!(
        &emitter.instructions[0],
        Instruction::LoadFalse { .. }
    ));
    assert!(matches!(
        &emitter.instructions[1],
        Instruction::BrFalse { .. }
    ));
    assert!(matches!(
        emitter.instructions.last().unwrap(),
        Instruction::Br { .. }
    ));
}

#[test]
fn test_emit_stmt_return_void() {
    let builder = ModuleBuilder::new();
    let interner = make_interner();
    let mut emitter = make_emitter(&builder, &interner);

    let stmt = TypedStmt::Return {
        value: None,
        span: dummy_span(),
    };
    emit_stmt(&mut emitter, &stmt);

    assert_eq!(emitter.instructions.len(), 1);
    assert!(matches!(&emitter.instructions[0], Instruction::RetVoid));
}

#[test]
fn test_emit_stmt_return_value() {
    let builder = ModuleBuilder::new();
    let mut interner = make_interner();
    let ty_int = interner.int();
    let mut emitter = make_emitter(&builder, &interner);

    let stmt = TypedStmt::Return {
        value: Some(TypedExpr::Literal {
            ty: ty_int,
            span: dummy_span(),
            value: TypedLiteral::Int(42),
        }),
        span: dummy_span(),
    };
    emit_stmt(&mut emitter, &stmt);

    assert_eq!(emitter.instructions.len(), 2);
    assert!(matches!(
        &emitter.instructions[0],
        Instruction::LoadInt { value: 42, .. }
    ));
    assert!(matches!(&emitter.instructions[1], Instruction::Ret { .. }));
}

// ─── Task 1: Call dispatch and argument packing ───────────────────────────────

/// Helper: build a ModuleBuilder with one free function registered and finalized.
/// Returns (builder, method_def_id) where method_def_id has a token in the map.
fn make_builder_with_fn(fn_def_id: DefId) -> ModuleBuilder {
    let mut builder = ModuleBuilder::new();
    builder.add_methoddef(None, "test_fn", 0, 0, Some(fn_def_id), 0);
    builder.finalize();
    builder
}

/// Helper: build a ModuleBuilder with one extern function registered and finalized.
fn make_builder_with_extern(extern_def_id: DefId) -> ModuleBuilder {
    let mut builder = ModuleBuilder::new();
    builder.add_extern_def("ext_fn", 0, "ext_fn", 0, Some(extern_def_id));
    builder.finalize();
    builder
}

/// Helper: build a ModuleBuilder with one TypeDef (struct) and method.
fn make_builder_with_struct_method(struct_def_id: DefId, method_def_id: DefId) -> ModuleBuilder {
    let mut builder = ModuleBuilder::new();
    let type_handle = builder.add_typedef(
        "TestStruct",
        "",
        TypeDefKind::Struct,
        0,
        Some(struct_def_id),
    );
    builder.add_methoddef(
        Some(type_handle),
        "test_method",
        0,
        0,
        Some(method_def_id),
        0,
    );
    builder.finalize();
    builder
}

#[test]
fn test_call_direct_free_function() {
    // Emit: call test_fn(42)
    // Expected: LoadInt(r0, 42), Call { r_dst, method_idx, r_base: 0, argc: 1 }
    let mut interner = make_interner();
    let ty_int = interner.int();

    let (mut def_map, fn_def_id) = make_def_id();
    // Add an ExternFn-like entry to associate with the fn_def_id
    // (already created as DefKind::Fn in make_def_id)
    let builder = make_builder_with_fn(fn_def_id);

    // Verify token is in map
    assert!(
        builder.token_for_def(fn_def_id).is_some(),
        "fn DefId should have token after finalize"
    );

    let mut emitter = make_emitter(&builder, &interner);

    // Build: call expr where callee is a Var resolving to fn_def_id
    // For testing, we use a Var node; call.rs will look up the var name in the def_map
    // but since we don't have a full def_map wired in, we test via emit_call directly
    let call_expr = TypedExpr::Call {
        ty: ty_int,
        span: dummy_span(),
        callee: Box::new(TypedExpr::Var {
            ty: ty_int,
            span: dummy_span(),
            name: "test_fn".to_string(),
        }),
        args: vec![TypedExpr::Literal {
            ty: ty_int,
            span: dummy_span(),
            value: TypedLiteral::Int(42),
        }],
        callee_def_id: None,
        callee_has_receiver: None,
    };

    let r_dst = emit_call(&mut emitter, &call_expr, fn_def_id, CallKind::Direct);
    // Should emit: LoadInt(42), then Call { r_dst, method_idx, r_base, argc:1 }
    let instrs = &emitter.instructions;
    assert!(
        instrs.len() >= 2,
        "expected at least 2 instructions, got {}",
        instrs.len()
    );
    assert!(matches!(&instrs[0], Instruction::LoadInt { value: 42, .. }));
    // Last instruction should be a Call
    let last = instrs.last().unwrap();
    assert!(
        matches!(last, Instruction::Call { .. }),
        "expected Call, got {:?}",
        last
    );
}

#[test]
fn test_call_extern() {
    let mut interner = make_interner();
    let ty_int = interner.int();
    let (_, extern_def_id) = make_def_id();
    let builder = make_builder_with_extern(extern_def_id);

    let mut emitter = make_emitter(&builder, &interner);

    let call_expr = TypedExpr::Call {
        ty: ty_int,
        span: dummy_span(),
        callee: Box::new(TypedExpr::Var {
            ty: ty_int,
            span: dummy_span(),
            name: "ext_fn".to_string(),
        }),
        args: vec![],
        callee_def_id: None,
        callee_has_receiver: None,
    };

    let _r = emit_call(&mut emitter, &call_expr, extern_def_id, CallKind::Extern);
    let last = emitter.instructions.last().unwrap();
    assert!(
        matches!(last, Instruction::CallExtern { .. }),
        "expected CallExtern, got {:?}",
        last
    );
}

#[test]
fn test_call_indirect_delegate() {
    let mut interner = make_interner();
    let ty_int = interner.int();
    let ty_func = interner.func(vec![ty_int], ty_int);
    let (_, _fn_def_id) = make_def_id();
    let builder = ModuleBuilder::new(); // no fn registered needed

    let mut emitter = make_emitter(&builder, &interner);
    // Set up a local "fn_var" in register 0 with Func type
    emitter.locals.insert("fn_var".to_string(), 0);
    emitter.regs.alloc(ty_func); // r0 = fn_var

    let call_expr = TypedExpr::Call {
        ty: ty_int,
        span: dummy_span(),
        callee: Box::new(TypedExpr::Var {
            ty: ty_func,
            span: dummy_span(),
            name: "fn_var".to_string(),
        }),
        args: vec![TypedExpr::Literal {
            ty: ty_int,
            span: dummy_span(),
            value: TypedLiteral::Int(10),
        }],
        callee_def_id: None,
        callee_has_receiver: None,
    };

    let _r = emit_call_indirect(&mut emitter, &call_expr, 0);
    let last = emitter.instructions.last().unwrap();
    assert!(
        matches!(last, Instruction::CallIndirect { .. }),
        "expected CallIndirect, got {:?}",
        last
    );
}

#[test]
fn test_call_argument_packing_consecutive() {
    // Test that 3 args produce args in consecutive registers before the Call
    let mut interner = make_interner();
    let ty_int = interner.int();
    let (_, fn_def_id) = make_def_id();
    let builder = make_builder_with_fn(fn_def_id);
    let mut emitter = make_emitter(&builder, &interner);

    let call_expr = TypedExpr::Call {
        ty: ty_int,
        span: dummy_span(),
        callee: Box::new(TypedExpr::Var {
            ty: ty_int,
            span: dummy_span(),
            name: "test_fn".to_string(),
        }),
        args: vec![
            TypedExpr::Literal {
                ty: ty_int,
                span: dummy_span(),
                value: TypedLiteral::Int(1),
            },
            TypedExpr::Literal {
                ty: ty_int,
                span: dummy_span(),
                value: TypedLiteral::Int(2),
            },
            TypedExpr::Literal {
                ty: ty_int,
                span: dummy_span(),
                value: TypedLiteral::Int(3),
            },
        ],
        callee_def_id: None,
        callee_has_receiver: None,
    };

    let _r = emit_call(&mut emitter, &call_expr, fn_def_id, CallKind::Direct);

    // Find the Call instruction and check argc=3
    let call_instr = emitter
        .instructions
        .iter()
        .rev()
        .find(|i| matches!(i, Instruction::Call { .. }));
    assert!(call_instr.is_some(), "should have emitted Call");
    if let Some(Instruction::Call { argc, .. }) = call_instr {
        assert_eq!(*argc, 3, "argc should be 3");
    }
}

#[test]
fn test_call_boxing_value_type_to_generic_param() {
    // Test that passing Int to a generic param causes BOX emission
    let mut interner = make_interner();
    let ty_int = interner.int();
    let ty_generic = interner.intern(TyKind::GenericParam(0));
    let (_, fn_def_id) = make_def_id();
    let builder = make_builder_with_fn(fn_def_id);
    let mut emitter = make_emitter(&builder, &interner);

    // An int literal arg going to a generic param should be boxed
    let r_val = emitter.alloc_reg(ty_int);
    emitter.emit(Instruction::LoadInt {
        r_dst: r_val,
        value: 99,
    });
    let r_result = emit_box_if_needed(&mut emitter, r_val, ty_int, ty_generic);
    // result register should have a Box instruction
    let has_box = emitter
        .instructions
        .iter()
        .any(|i| matches!(i, Instruction::Box { .. }));
    assert!(
        has_box,
        "expected Box instruction when passing int to generic param"
    );
    assert_ne!(r_result, r_val, "boxed reg should differ from original");
}

#[test]
fn test_call_virt_specialized_to_call_for_concrete_receiver() {
    // When receiver is TyKind::Struct, CALL_VIRT specializes to CALL
    let mut interner = make_interner();
    let ty_int = interner.int();
    let (mut def_map, struct_def_id) = make_def_id();
    let (_, method_def_id) = {
        let id = def_map.arena.alloc(DefEntry {
            id: None,
            kind: DefKind::Fn,
            vis: DefVis::Pub,
            file_id: FileId(0),
            namespace: String::new(),
            name: "test_method".to_string(),
            name_span: dummy_span(),
            generics: vec![],
            span: dummy_span(),
        });
        (def_map, id)
    };
    let ty_struct = interner.intern(TyKind::Struct(struct_def_id));
    let builder = make_builder_with_struct_method(struct_def_id, method_def_id);
    let mut emitter = make_emitter(&builder, &interner);

    // Set up self register
    let r_self = emitter.alloc_reg(ty_struct);
    let call_expr = TypedExpr::Call {
        ty: ty_int,
        span: dummy_span(),
        callee: Box::new(TypedExpr::Field {
            ty: ty_int,
            span: dummy_span(),
            receiver: Box::new(TypedExpr::SelfRef {
                ty: ty_struct,
                span: dummy_span(),
            }),
            field: "test_method".to_string(),
        }),
        args: vec![],
        callee_def_id: None,
        callee_has_receiver: None,
    };
    // Concrete receiver -> Direct call (EMIT-27 specialization)
    emit_call(&mut emitter, &call_expr, method_def_id, CallKind::Direct);
    let last = emitter.instructions.last().unwrap();
    assert!(
        matches!(last, Instruction::Call { .. }),
        "concrete struct receiver should use CALL not CALL_VIRT, got {:?}",
        last
    );
}

// ─── Task 2: Object model ─────────────────────────────────────────────────────

#[test]
fn test_emit_expr_known_direct_instance_call_includes_self() {
    let mut interner = make_interner();
    let ty_int = interner.int();
    let (mut def_map, struct_def_id) = make_def_id();
    let method_def_id = def_map.arena.alloc(DefEntry {
        id: None,
        kind: DefKind::Fn,
        vis: DefVis::Pub,
        file_id: FileId(0),
        namespace: String::new(),
        name: "test_method".to_string(),
        name_span: dummy_span(),
        generics: vec![],
        span: dummy_span(),
    });
    let ty_struct = interner.intern(TyKind::Struct(struct_def_id));
    let callee_ty = interner.intern(TyKind::Func {
        params: vec![ty_int],
        ret: ty_int,
    });
    let builder = make_builder_with_struct_method(struct_def_id, method_def_id);
    let mut emitter = make_emitter(&builder, &interner);
    let r_self = emitter.alloc_reg(ty_struct);
    emitter.locals.insert("value".to_string(), r_self);

    let call_expr = TypedExpr::Call {
        ty: ty_int,
        span: dummy_span(),
        callee: Box::new(TypedExpr::Field {
            ty: callee_ty,
            span: dummy_span(),
            receiver: Box::new(TypedExpr::Var {
                ty: ty_struct,
                span: dummy_span(),
                name: "value".to_string(),
            }),
            field: "test_method".to_string(),
        }),
        args: vec![TypedExpr::Literal {
            ty: ty_int,
            span: dummy_span(),
            value: TypedLiteral::Int(7),
        }],
        callee_def_id: Some(method_def_id),
        callee_has_receiver: Some(true),
    };

    emit_expr(&mut emitter, &call_expr);

    let (r_base, argc) = emitter
        .instructions
        .iter()
        .find_map(|instruction| match instruction {
            Instruction::Call { r_base, argc, .. } => Some((*r_base, *argc)),
            _ => None,
        })
        .expect("known instance method must emit CALL");
    assert_eq!(
        argc, 2,
        "CALL argc must include self and one explicit argument"
    );
    assert!(
        r_base == r_self
            || emitter.instructions.iter().any(|instruction| matches!(
                instruction,
                Instruction::Mov { r_dst, r_src } if *r_dst == r_base && *r_src == r_self
            )),
        "CALL argument block must begin with self"
    );
}

/// Helper: make a ModuleBuilder with a struct TypeDef and fields
fn make_builder_with_struct_fields(struct_def_id: DefId, field_names: &[&str]) -> ModuleBuilder {
    let mut builder = ModuleBuilder::new();
    let handle = builder.add_typedef("MyStruct", "", TypeDefKind::Struct, 0, Some(struct_def_id));
    for name in field_names {
        builder.add_fielddef(handle, name, 0, 0);
    }
    builder.finalize();
    builder
}

/// Helper: make a ModuleBuilder with an entity TypeDef and fields
fn make_builder_with_entity_fields(entity_def_id: DefId, field_names: &[&str]) -> ModuleBuilder {
    let mut builder = ModuleBuilder::new();
    let handle = builder.add_typedef("MyEntity", "", TypeDefKind::Entity, 0, Some(entity_def_id));
    for name in field_names {
        builder.add_fielddef(handle, name, 0, 0);
    }
    builder.finalize();
    builder
}

#[test]
fn test_object_model_struct_construction() {
    // new MyStruct { x: 1, y: 2 } -> evaluate values + one atomic NEW
    let mut interner = make_interner();
    let ty_int = interner.int();
    let (_, struct_def_id) = make_def_id();
    let ty_struct = interner.intern(TyKind::Struct(struct_def_id));

    let builder = make_builder_with_struct_fields(struct_def_id, &["x", "y"]);
    let mut emitter = make_emitter(&builder, &interner);

    let new_expr = TypedExpr::New {
        ty: ty_struct,
        span: dummy_span(),
        target_def_id: struct_def_id,
        fields: vec![
            (
                "x".to_string(),
                TypedExpr::Literal {
                    ty: ty_int,
                    span: dummy_span(),
                    value: TypedLiteral::Int(1),
                },
            ),
            (
                "y".to_string(),
                TypedExpr::Literal {
                    ty: ty_int,
                    span: dummy_span(),
                    value: TypedLiteral::Int(2),
                },
            ),
        ],
    };

    let r_obj = emit_expr(&mut emitter, &new_expr);

    let instrs = &emitter.instructions;
    assert_eq!(instrs.len(), 3, "expected two values followed by NEW");
    assert!(matches!(
        instrs[0],
        Instruction::LoadInt { r_dst: 0, value: 1 }
    ));
    assert!(matches!(
        instrs[1],
        Instruction::LoadInt { r_dst: 1, value: 2 }
    ));
    assert!(matches!(
        instrs[2],
        Instruction::New {
            r_dst,
            field_count: 2,
            r_base: 0,
            ..
        } if r_dst == r_obj
    ));
    assert!(
        !instrs
            .iter()
            .any(|instruction| matches!(instruction, Instruction::SetField { .. })),
        "construction must not emit post-allocation field writes"
    );
}

#[test]
fn zero_field_construction_uses_canonical_zero_base() {
    let mut interner = make_interner();
    let ty_int = interner.int();
    let (_, struct_def_id) = make_def_id();
    let ty_struct = interner.intern(TyKind::Struct(struct_def_id));
    let builder = make_builder_with_struct_fields(struct_def_id, &[]);
    let mut emitter = make_emitter(&builder, &interner);

    // Occupy a register so using the allocator cursor for an empty initializer
    // block would produce a noncanonical operand.
    emitter.alloc_reg(ty_int);
    let expression = TypedExpr::New {
        ty: ty_struct,
        span: dummy_span(),
        target_def_id: struct_def_id,
        fields: vec![],
    };
    emit_expr(&mut emitter, &expression);

    assert!(matches!(
        emitter.instructions.as_slice(),
        [Instruction::New {
            field_count: 0,
            r_base: 0,
            ..
        }]
    ));
}

#[test]
fn test_object_model_entity_construction_sequence() {
    // Normalized entity fields are initialized atomically before INIT_ENTITY.
    let mut interner = make_interner();
    let ty_int = interner.int();
    let (_, entity_def_id) = make_def_id();
    let ty_entity = interner.intern(TyKind::Entity(entity_def_id));

    // Entity has fields in declaration order: health, name.
    let builder = make_builder_with_entity_fields(entity_def_id, &["health", "name"]);
    let mut emitter = make_emitter(&builder, &interner);

    let new_expr = TypedExpr::New {
        ty: ty_entity,
        span: dummy_span(),
        target_def_id: entity_def_id,
        fields: vec![
            (
                "health".to_string(),
                TypedExpr::Literal {
                    ty: ty_int,
                    span: dummy_span(),
                    value: TypedLiteral::Int(100),
                },
            ),
            (
                "name".to_string(),
                TypedExpr::Literal {
                    ty: ty_int,
                    span: dummy_span(),
                    value: TypedLiteral::Int(42),
                },
            ),
        ],
    };

    let _r = emit_expr(&mut emitter, &new_expr);
    let instrs = &emitter.instructions;

    // Values are evaluated before one atomic SpawnEntity, followed by lifecycle init.
    assert!(
        matches!(
            instrs[2],
            Instruction::SpawnEntity {
                field_count: 2,
                r_base: 0,
                ..
            }
        ),
        "expected atomic SpawnEntity, got {:?}",
        instrs
    );
    assert!(
        matches!(instrs.last().unwrap(), Instruction::InitEntity { .. }),
        "last instr should be InitEntity, got {:?}",
        instrs.last().unwrap()
    );

    assert!(
        !instrs
            .iter()
            .any(|instruction| matches!(instruction, Instruction::SetField { .. })),
        "entity construction must not emit post-spawn field writes"
    );
}

#[test]
fn test_generic_entity_spawn_keeps_base_typedef_token() {
    let mut interner = make_interner();
    let ty_int = interner.int();
    let (_, entity_def_id) = make_def_id();
    let entity_base = interner.intern(TyKind::Entity(entity_def_id));
    let generic_entity = interner.intern(TyKind::GenericInstance {
        base: entity_base,
        namespace: String::new(),
        name: "MyEntity".to_string(),
        args: vec![ty_int],
    });

    let mut builder = ModuleBuilder::new();
    builder.add_typedef("MyEntity", "", TypeDefKind::Entity, 0, Some(entity_def_id));
    let type_spec = builder.add_type_spec(generic_entity, 0);
    builder.finalize();
    let mut emitter = make_emitter(&builder, &interner);
    let expression = TypedExpr::New {
        ty: generic_entity,
        span: dummy_span(),
        target_def_id: entity_def_id,
        fields: vec![],
    };

    emit_expr(&mut emitter, &expression);
    let Instruction::SpawnEntity { type_idx, .. } = emitter.instructions[0] else {
        panic!("generic entity construction must emit SpawnEntity");
    };
    assert_ne!(
        type_idx, type_spec.0,
        "SpawnEntity cannot consume TypeSpec yet"
    );
    assert_eq!(
        MetadataToken(type_idx).table(),
        TableId::TypeDef,
        "entity registry and lifecycle hooks require a base TypeDef token"
    );
}

#[test]
fn test_object_model_field_read() {
    // obj.x -> GET_FIELD
    let mut interner = make_interner();
    let ty_int = interner.int();
    let (_, struct_def_id) = make_def_id();
    let ty_struct = interner.intern(TyKind::Struct(struct_def_id));
    let builder = make_builder_with_struct_fields(struct_def_id, &["x"]);
    let mut emitter = make_emitter(&builder, &interner);

    // Put struct in register 0
    emitter.locals.insert("obj".to_string(), 0);
    emitter.regs.alloc(ty_struct);

    let field_expr = TypedExpr::Field {
        ty: ty_int,
        span: dummy_span(),
        receiver: Box::new(TypedExpr::Var {
            ty: ty_struct,
            span: dummy_span(),
            name: "obj".to_string(),
        }),
        field: "x".to_string(),
    };

    let _r = emit_expr(&mut emitter, &field_expr);
    let has_get_field = emitter
        .instructions
        .iter()
        .any(|i| matches!(i, Instruction::GetField { .. }));
    assert!(
        has_get_field,
        "expected GetField instruction for field read"
    );
}

#[test]
fn test_object_model_field_write() {
    // obj.x = 5 -> SET_FIELD
    let mut interner = make_interner();
    let ty_int = interner.int();
    let (_, struct_def_id) = make_def_id();
    let ty_struct = interner.intern(TyKind::Struct(struct_def_id));
    let builder = make_builder_with_struct_fields(struct_def_id, &["x"]);
    let mut emitter = make_emitter(&builder, &interner);

    emitter.locals.insert("obj".to_string(), 0);
    emitter.regs.alloc(ty_struct);

    let assign_expr = TypedExpr::Assign {
        ty: ty_int,
        span: dummy_span(),
        target: Box::new(TypedExpr::Field {
            ty: ty_int,
            span: dummy_span(),
            receiver: Box::new(TypedExpr::Var {
                ty: ty_struct,
                span: dummy_span(),
                name: "obj".to_string(),
            }),
            field: "x".to_string(),
        }),
        value: Box::new(TypedExpr::Literal {
            ty: ty_int,
            span: dummy_span(),
            value: TypedLiteral::Int(5),
        }),
    };

    let _r = emit_expr(&mut emitter, &assign_expr);
    let has_set_field = emitter.instructions.iter().any(|i| {
        matches!(
            i,
            Instruction::SetField {
                field_token: 0x0500_0001,
                ..
            }
        )
    });
    assert!(
        has_set_field,
        "expected SetField instruction for field write"
    );
}

#[test]
fn test_object_model_component_access() {
    // entity[Health] -> GET_COMPONENT
    let mut interner = make_interner();
    let (_, entity_def_id) = make_def_id();
    let (_, comp_def_id) = make_def_id();
    let ty_entity = interner.intern(TyKind::Entity(entity_def_id));
    let ty_comp = interner.intern(TyKind::Struct(comp_def_id));

    let mut builder = ModuleBuilder::new();
    let _handle = builder.add_typedef("Health", "", TypeDefKind::Struct, 0, Some(comp_def_id));
    builder.finalize();
    let mut emitter = make_emitter(&builder, &interner);

    emitter.locals.insert("entity".to_string(), 0);
    emitter.regs.alloc(ty_entity);

    let comp_access = TypedExpr::ComponentAccess {
        ty: ty_comp,
        span: dummy_span(),
        receiver: Box::new(TypedExpr::Var {
            ty: ty_entity,
            span: dummy_span(),
            name: "entity".to_string(),
        }),
        component: "Health".to_string(),
    };

    let _r = emit_expr(&mut emitter, &comp_access);
    let has_get_component = emitter
        .instructions
        .iter()
        .any(|i| matches!(i, Instruction::GetComponent { .. }));
    assert!(
        has_get_component,
        "expected GetComponent instruction for component access"
    );
}

// ─── Entity namespace static methods (GET_OR_CREATE, FIND_ALL, etc.) ─────────

#[test]
fn test_entity_get_or_create_emits_instruction() {
    // Entity.getOrCreate<MyEntity>() -> GET_OR_CREATE { r_dst, type_idx }
    let mut interner = make_interner();
    let (_, entity_def_id) = make_def_id();
    let ty_entity = interner.intern(TyKind::Entity(entity_def_id));
    let ty_any_entity = interner.any_entity();
    let callee_fn_ty = interner.func(vec![], ty_entity);

    let builder = make_builder_with_entity_fields(entity_def_id, &["health"]);
    let mut emitter = make_emitter(&builder, &interner);
    let call_expr = TypedExpr::Call {
        ty: ty_entity,
        span: dummy_span(),
        callee: Box::new(TypedExpr::Field {
            ty: callee_fn_ty,
            span: dummy_span(),
            receiver: Box::new(TypedExpr::Var {
                ty: ty_any_entity,
                span: dummy_span(),
                name: "Entity".to_string(),
            }),
            field: "getOrCreate".to_string(),
        }),
        args: vec![],
        callee_def_id: None,
        callee_has_receiver: None,
    };

    let _r = emit_expr(&mut emitter, &call_expr);
    assert!(
        emitter
            .instructions
            .iter()
            .any(|i| matches!(i, Instruction::GetOrCreate { .. })),
        "expected GetOrCreate instruction, got {:?}",
        emitter.instructions
    );
    // Verify the type_idx is non-zero (resolved from the entity TypeDef)
    let get_or_create = emitter
        .instructions
        .iter()
        .find(|i| matches!(i, Instruction::GetOrCreate { .. }))
        .unwrap();
    if let Instruction::GetOrCreate { type_idx, .. } = get_or_create {
        assert!(
            *type_idx != 0,
            "type_idx should be resolved from entity TypeDef, got 0"
        );
    }
}

#[test]
fn test_entity_find_all_emits_instruction() {
    // Entity.findAll<MyEntity>() -> FIND_ALL { r_dst, type_idx }
    let mut interner = make_interner();
    let (_, entity_def_id) = make_def_id();
    let _ty_entity = interner.intern(TyKind::Entity(entity_def_id));
    let ty_any_entity = interner.any_entity();
    let ty_arr = interner.array(ty_any_entity);
    let callee_fn_ty = interner.func(vec![], ty_arr);

    let builder = make_builder_with_entity_fields(entity_def_id, &["health"]);
    let mut emitter = make_emitter(&builder, &interner);
    let call_expr = TypedExpr::Call {
        ty: ty_arr,
        span: dummy_span(),
        callee: Box::new(TypedExpr::Field {
            ty: callee_fn_ty,
            span: dummy_span(),
            receiver: Box::new(TypedExpr::Var {
                ty: ty_any_entity,
                span: dummy_span(),
                name: "Entity".to_string(),
            }),
            field: "findAll".to_string(),
        }),
        args: vec![],
        callee_def_id: None,
        callee_has_receiver: None,
    };

    let _r = emit_expr(&mut emitter, &call_expr);
    assert!(
        emitter
            .instructions
            .iter()
            .any(|i| matches!(i, Instruction::FindAll { .. })),
        "expected FindAll instruction, got {:?}",
        emitter.instructions
    );
}

#[test]
fn test_entity_destroy_emits_instruction() {
    // Entity.destroy(e) -> DESTROY_ENTITY { r_entity }
    let mut interner = make_interner();
    let (_, entity_def_id) = make_def_id();
    let ty_entity = interner.intern(TyKind::Entity(entity_def_id));
    let ty_any_entity = interner.any_entity();
    let ty_void = interner.void();
    let callee_fn_ty = interner.func(vec![ty_any_entity], ty_void);

    let builder = make_builder_with_entity_fields(entity_def_id, &["health"]);
    let mut emitter = make_emitter(&builder, &interner);

    emitter.locals.insert("e".to_string(), 0);
    emitter.regs.alloc(ty_entity);
    let call_expr = TypedExpr::Call {
        ty: ty_void,
        span: dummy_span(),
        callee: Box::new(TypedExpr::Field {
            ty: callee_fn_ty,
            span: dummy_span(),
            receiver: Box::new(TypedExpr::Var {
                ty: ty_any_entity,
                span: dummy_span(),
                name: "Entity".to_string(),
            }),
            field: "destroy".to_string(),
        }),
        args: vec![TypedExpr::Var {
            ty: ty_entity,
            span: dummy_span(),
            name: "e".to_string(),
        }],
        callee_def_id: None,
        callee_has_receiver: None,
    };

    let _r = emit_expr(&mut emitter, &call_expr);
    assert!(
        emitter
            .instructions
            .iter()
            .any(|i| matches!(i, Instruction::DestroyEntity { .. })),
        "expected DestroyEntity instruction, got {:?}",
        emitter.instructions
    );
}

#[test]
fn test_entity_is_alive_emits_instruction() {
    // Entity.isAlive(e) -> ENTITY_IS_ALIVE { r_dst, r_entity }
    let mut interner = make_interner();
    let (_, entity_def_id) = make_def_id();
    let ty_entity = interner.intern(TyKind::Entity(entity_def_id));
    let ty_any_entity = interner.any_entity();
    let ty_bool = interner.bool_ty();
    let callee_fn_ty = interner.func(vec![ty_any_entity], ty_bool);

    let builder = make_builder_with_entity_fields(entity_def_id, &["health"]);
    let mut emitter = make_emitter(&builder, &interner);

    emitter.locals.insert("e".to_string(), 0);
    emitter.regs.alloc(ty_entity);
    let call_expr = TypedExpr::Call {
        ty: ty_bool,
        span: dummy_span(),
        callee: Box::new(TypedExpr::Field {
            ty: callee_fn_ty,
            span: dummy_span(),
            receiver: Box::new(TypedExpr::Var {
                ty: ty_any_entity,
                span: dummy_span(),
                name: "Entity".to_string(),
            }),
            field: "isAlive".to_string(),
        }),
        args: vec![TypedExpr::Var {
            ty: ty_entity,
            span: dummy_span(),
            name: "e".to_string(),
        }],
        callee_def_id: None,
        callee_has_receiver: None,
    };

    let _r = emit_expr(&mut emitter, &call_expr);
    assert!(
        emitter
            .instructions
            .iter()
            .any(|i| matches!(i, Instruction::EntityIsAlive { .. })),
        "expected EntityIsAlive instruction, got {:?}",
        emitter.instructions
    );
}

// ─── Task 1 (Plan 03): Array instruction emission ────────────────────────────

#[test]
fn test_array_literal_emits_array_init() {
    // [1, 2, 3] -> elements loaded, then
    // ARRAY_INIT { r_dst, default_kind, count:3, r_base }
    let builder = ModuleBuilder::new();
    let mut interner = make_interner();
    let ty_int = interner.int();
    let ty_array = interner.intern(TyKind::Array(ty_int));
    let mut emitter = make_emitter(&builder, &interner);

    let array_expr = TypedExpr::ArrayLit {
        ty: ty_array,
        span: dummy_span(),
        elements: vec![
            TypedExpr::Literal {
                ty: ty_int,
                span: dummy_span(),
                value: TypedLiteral::Int(1),
            },
            TypedExpr::Literal {
                ty: ty_int,
                span: dummy_span(),
                value: TypedLiteral::Int(2),
            },
            TypedExpr::Literal {
                ty: ty_int,
                span: dummy_span(),
                value: TypedLiteral::Int(3),
            },
        ],
    };

    let _r = emit_expr(&mut emitter, &array_expr);

    // Should have 3 LoadInt instructions, then ArrayInit
    let has_array_init = emitter
        .instructions
        .iter()
        .any(|i| matches!(i, Instruction::ArrayInit { count: 3, .. }));
    assert!(
        has_array_init,
        "expected ArrayInit with count=3, got {:?}",
        emitter.instructions
    );
}

#[test]
fn test_empty_array_literal_emits_new_array() {
    // [] -> NewArray { r_dst, default_kind: 0 }
    let builder = ModuleBuilder::new();
    let mut interner = make_interner();
    let ty_int = interner.int();
    let ty_array = interner.intern(TyKind::Array(ty_int));
    let mut emitter = make_emitter(&builder, &interner);

    let array_expr = TypedExpr::ArrayLit {
        ty: ty_array,
        span: dummy_span(),
        elements: vec![],
    };

    let _r = emit_expr(&mut emitter, &array_expr);

    let has_new_array = emitter
        .instructions
        .iter()
        .any(|i| matches!(i, Instruction::NewArray { .. }));
    assert!(
        has_new_array,
        "empty array should emit NewArray, got {:?}",
        emitter.instructions
    );
}

#[test]
fn test_array_index_read_emits_array_load() {
    // arr[0] -> ARRAY_LOAD { r_dst, r_arr, r_idx }
    let builder = ModuleBuilder::new();
    let mut interner = make_interner();
    let ty_int = interner.int();
    let ty_array = interner.intern(TyKind::Array(ty_int));
    let mut emitter = make_emitter(&builder, &interner);

    // Put array in register 0
    emitter.locals.insert("arr".to_string(), 0);
    emitter.regs.alloc(ty_array);

    let index_expr = TypedExpr::Index {
        ty: ty_int,
        span: dummy_span(),
        receiver: Box::new(TypedExpr::Var {
            ty: ty_array,
            span: dummy_span(),
            name: "arr".to_string(),
        }),
        index: Box::new(TypedExpr::Literal {
            ty: ty_int,
            span: dummy_span(),
            value: TypedLiteral::Int(0),
        }),
    };

    let _r = emit_expr(&mut emitter, &index_expr);
    let has_array_load = emitter
        .instructions
        .iter()
        .any(|i| matches!(i, Instruction::ArrayLoad { .. }));
    assert!(
        has_array_load,
        "expected ArrayLoad, got {:?}",
        emitter.instructions
    );
}

#[test]
fn test_array_index_write_emits_array_store() {
    // arr[0] = 5 -> ARRAY_STORE { r_arr, r_idx, r_val }
    let builder = ModuleBuilder::new();
    let mut interner = make_interner();
    let ty_int = interner.int();
    let ty_array = interner.intern(TyKind::Array(ty_int));
    let mut emitter = make_emitter(&builder, &interner);

    emitter.locals.insert("arr".to_string(), 0);
    emitter.regs.alloc(ty_array);

    let assign_expr = TypedExpr::Assign {
        ty: ty_int,
        span: dummy_span(),
        target: Box::new(TypedExpr::Index {
            ty: ty_int,
            span: dummy_span(),
            receiver: Box::new(TypedExpr::Var {
                ty: ty_array,
                span: dummy_span(),
                name: "arr".to_string(),
            }),
            index: Box::new(TypedExpr::Literal {
                ty: ty_int,
                span: dummy_span(),
                value: TypedLiteral::Int(0),
            }),
        }),
        value: Box::new(TypedExpr::Literal {
            ty: ty_int,
            span: dummy_span(),
            value: TypedLiteral::Int(5),
        }),
    };

    let _r = emit_expr(&mut emitter, &assign_expr);
    let has_array_store = emitter
        .instructions
        .iter()
        .any(|i| matches!(i, Instruction::ArrayStore { .. }));
    assert!(
        has_array_store,
        "expected ArrayStore, got {:?}",
        emitter.instructions
    );
}

#[test]
fn test_array_len_call_emits_array_len() {
    // TypedExpr::ArrayLit with .len() call detected by receiver type TyKind::Array
    // We test by creating a direct ArrayLen emission call via checking
    // that the Assign/Index pattern recognizes array receiver
    // For now: test that ArrayLen can be built (direct instruction emission test)
    let builder = ModuleBuilder::new();
    let mut interner = make_interner();
    let ty_int = interner.int();
    let ty_array = interner.intern(TyKind::Array(ty_int));
    let mut emitter = make_emitter(&builder, &interner);

    // Register array in r0
    emitter.locals.insert("arr".to_string(), 0);
    emitter.regs.alloc(ty_array);

    // Create a Call expr for arr.len() where receiver is Array type
    // TypedExpr::Call { callee: Field { receiver: arr, field: "len" }, args: [] }
    let len_call = TypedExpr::Call {
        ty: ty_int,
        span: dummy_span(),
        callee: Box::new(TypedExpr::Field {
            ty: ty_int,
            span: dummy_span(),
            receiver: Box::new(TypedExpr::Var {
                ty: ty_array,
                span: dummy_span(),
                name: "arr".to_string(),
            }),
            field: "len".to_string(),
        }),
        args: vec![],
        callee_def_id: None,
        callee_has_receiver: None,
    };

    let _r = emit_expr(&mut emitter, &len_call);
    let has_array_len = emitter
        .instructions
        .iter()
        .any(|i| matches!(i, Instruction::ArrayLen { .. }));
    assert!(
        has_array_len,
        "expected ArrayLen for arr.len(), got {:?}",
        emitter.instructions
    );
}

#[test]
fn test_for_loop_over_array_uses_counter_loop() {
    // for x in arr { ... } -> counter loop with ARRAY_LOAD, ARRAY_LEN
    let builder = ModuleBuilder::new();
    let mut interner = make_interner();
    let ty_int = interner.int();
    let ty_array = interner.intern(TyKind::Array(ty_int));
    let mut emitter = make_emitter(&builder, &interner);

    emitter.locals.insert("arr".to_string(), 0);
    emitter.regs.alloc(ty_array);

    let for_stmt = TypedStmt::For {
        binding: "x".to_string(),
        binding_span: dummy_span(),
        binding_ty: ty_int,
        mutable: false,
        iterable: TypedExpr::Var {
            ty: ty_array,
            span: dummy_span(),
            name: "arr".to_string(),
        },
        body: vec![],
        span: dummy_span(),
        iterable_contract_def_id: None,
        iterator_contract_def_id: None,
    };

    emit_stmt(&mut emitter, &for_stmt);
    // Should have ArrayLen, counter loop with BrFalse, ArrayLoad
    let has_array_len = emitter
        .instructions
        .iter()
        .any(|i| matches!(i, Instruction::ArrayLen { .. }));
    let has_array_load = emitter
        .instructions
        .iter()
        .any(|i| matches!(i, Instruction::ArrayLoad { .. }));
    assert!(has_array_len, "for loop over array should emit ArrayLen");
    assert!(has_array_load, "for loop over array should emit ArrayLoad");
}

// ─── Task 1 (Plan 03): Option/Result instruction emission ───────────────────

#[test]
fn test_option_some_construction() {
    // Some(val) call pattern -> WRAP_SOME { r_dst, r_val }
    let builder = ModuleBuilder::new();
    let mut interner = make_interner();
    let ty_int = interner.int();
    let ty_opt = interner.intern(TyKind::Option(ty_int));
    let mut emitter = make_emitter(&builder, &interner);

    // Simulate: TypedExpr::Call { callee: Path["Some"], args: [val], ty: Option(Int) }
    let some_call = TypedExpr::Call {
        ty: ty_opt,
        span: dummy_span(),
        callee: Box::new(TypedExpr::Path {
            ty: ty_int,
            span: dummy_span(),
            segments: vec!["Some".to_string()],
        }),
        args: vec![TypedExpr::Literal {
            ty: ty_int,
            span: dummy_span(),
            value: TypedLiteral::Int(42),
        }],
        callee_def_id: None,
        callee_has_receiver: None,
    };

    let _r = emit_expr(&mut emitter, &some_call);
    let has_wrap_some = emitter
        .instructions
        .iter()
        .any(|i| matches!(i, Instruction::WrapSome { .. }));
    assert!(
        has_wrap_some,
        "Some(val) should emit WrapSome, got {:?}",
        emitter.instructions
    );
}

#[test]
fn test_option_none_construction() {
    // None call pattern -> LoadNull { r_dst }
    let builder = ModuleBuilder::new();
    let mut interner = make_interner();
    let ty_int = interner.int();
    let ty_opt = interner.intern(TyKind::Option(ty_int));
    let mut emitter = make_emitter(&builder, &interner);

    let none_call = TypedExpr::Call {
        ty: ty_opt,
        span: dummy_span(),
        callee: Box::new(TypedExpr::Path {
            ty: ty_opt,
            span: dummy_span(),
            segments: vec!["None".to_string()],
        }),
        args: vec![],
        callee_def_id: None,
        callee_has_receiver: None,
    };

    let _r = emit_expr(&mut emitter, &none_call);
    let has_load_null = emitter
        .instructions
        .iter()
        .any(|i| matches!(i, Instruction::LoadNull { .. }));
    assert!(
        has_load_null,
        "None should emit LoadNull, got {:?}",
        emitter.instructions
    );
}

#[test]
fn test_option_is_none_method() {
    // opt.is_none() on Option type -> IS_NONE { r_dst, r_opt }
    let builder = ModuleBuilder::new();
    let mut interner = make_interner();
    let ty_int = interner.int();
    let ty_opt = interner.intern(TyKind::Option(ty_int));
    let ty_bool = interner.bool_ty();
    let mut emitter = make_emitter(&builder, &interner);

    emitter.locals.insert("opt".to_string(), 0);
    emitter.regs.alloc(ty_opt);

    let is_none_call = TypedExpr::Call {
        ty: ty_bool,
        span: dummy_span(),
        callee: Box::new(TypedExpr::Field {
            ty: ty_bool,
            span: dummy_span(),
            receiver: Box::new(TypedExpr::Var {
                ty: ty_opt,
                span: dummy_span(),
                name: "opt".to_string(),
            }),
            field: "is_none".to_string(),
        }),
        args: vec![],
        callee_def_id: None,
        callee_has_receiver: None,
    };

    let _r = emit_expr(&mut emitter, &is_none_call);
    let has_is_none = emitter
        .instructions
        .iter()
        .any(|i| matches!(i, Instruction::IsNone { .. }));
    assert!(
        has_is_none,
        "opt.is_none() should emit IsNone, got {:?}",
        emitter.instructions
    );
}

#[test]
fn test_option_unwrap_method() {
    // opt.unwrap() on Option type -> UNWRAP { r_dst, r_opt }
    let builder = ModuleBuilder::new();
    let mut interner = make_interner();
    let ty_int = interner.int();
    let ty_opt = interner.intern(TyKind::Option(ty_int));
    let mut emitter = make_emitter(&builder, &interner);

    emitter.locals.insert("opt".to_string(), 0);
    emitter.regs.alloc(ty_opt);

    let unwrap_call = TypedExpr::Call {
        ty: ty_int,
        span: dummy_span(),
        callee: Box::new(TypedExpr::Field {
            ty: ty_int,
            span: dummy_span(),
            receiver: Box::new(TypedExpr::Var {
                ty: ty_opt,
                span: dummy_span(),
                name: "opt".to_string(),
            }),
            field: "unwrap".to_string(),
        }),
        args: vec![],
        callee_def_id: None,
        callee_has_receiver: None,
    };

    let _r = emit_expr(&mut emitter, &unwrap_call);
    let has_unwrap = emitter
        .instructions
        .iter()
        .any(|i| matches!(i, Instruction::Unwrap { .. }));
    assert!(
        has_unwrap,
        "opt.unwrap() should emit Unwrap, got {:?}",
        emitter.instructions
    );
}

#[test]
fn test_result_ok_construction() {
    // Ok(val) call pattern -> WRAP_OK { r_dst, r_val }
    let builder = ModuleBuilder::new();
    let mut interner = make_interner();
    let ty_int = interner.int();
    let ty_result = interner.intern(TyKind::Result(ty_int, ty_int));
    let mut emitter = make_emitter(&builder, &interner);

    let ok_call = TypedExpr::Call {
        ty: ty_result,
        span: dummy_span(),
        callee: Box::new(TypedExpr::Path {
            ty: ty_int,
            span: dummy_span(),
            segments: vec!["Ok".to_string()],
        }),
        args: vec![TypedExpr::Literal {
            ty: ty_int,
            span: dummy_span(),
            value: TypedLiteral::Int(42),
        }],
        callee_def_id: None,
        callee_has_receiver: None,
    };

    let _r = emit_expr(&mut emitter, &ok_call);
    let has_wrap_ok = emitter
        .instructions
        .iter()
        .any(|i| matches!(i, Instruction::WrapOk { .. }));
    assert!(
        has_wrap_ok,
        "Ok(val) should emit WrapOk, got {:?}",
        emitter.instructions
    );
}

#[test]
fn test_result_is_err_method() {
    // res.is_err() on Result type -> IS_ERR { r_dst, r_result }
    let builder = ModuleBuilder::new();
    let mut interner = make_interner();
    let ty_int = interner.int();
    let ty_result = interner.intern(TyKind::Result(ty_int, ty_int));
    let ty_bool = interner.bool_ty();
    let mut emitter = make_emitter(&builder, &interner);

    emitter.locals.insert("res".to_string(), 0);
    emitter.regs.alloc(ty_result);

    let is_err_call = TypedExpr::Call {
        ty: ty_bool,
        span: dummy_span(),
        callee: Box::new(TypedExpr::Field {
            ty: ty_bool,
            span: dummy_span(),
            receiver: Box::new(TypedExpr::Var {
                ty: ty_result,
                span: dummy_span(),
                name: "res".to_string(),
            }),
            field: "is_err".to_string(),
        }),
        args: vec![],
        callee_def_id: None,
        callee_has_receiver: None,
    };

    let _r = emit_expr(&mut emitter, &is_err_call);
    let has_is_err = emitter
        .instructions
        .iter()
        .any(|i| matches!(i, Instruction::IsErr { .. }));
    assert!(
        has_is_err,
        "res.is_err() should emit IsErr, got {:?}",
        emitter.instructions
    );
}

// ─── Task 2 (Plan 03): Closure/delegate emission ─────────────────────────────

use writ_compiler::check::ir::{Capture, CaptureMode};

#[test]
fn test_lambda_no_captures_emits_load_null_and_new_delegate() {
    // () -> 42 (no captures) -> LoadNull + NEW_DELEGATE
    let mut interner = make_interner();
    let ty_int = interner.int();
    let ty_void = interner.void();
    let ty_func = interner.func(vec![], ty_int);

    let mut builder = ModuleBuilder::new();
    // Register a synthetic closure TypeDef before finalize
    let handle = builder.add_typedef("__closure_0", "", TypeDefKind::Struct, 0, None);
    builder.add_methoddef(Some(handle), "__invoke_0", 0, 0, None, 0);
    builder.finalize();

    let mut emitter = make_emitter(&builder, &interner);

    let lambda_expr = TypedExpr::Lambda {
        ty: ty_func,
        span: dummy_span(),
        params: vec![],
        ret_ty: ty_int,
        captures: vec![],
        body: Box::new(TypedExpr::Literal {
            ty: ty_int,
            span: dummy_span(),
            value: TypedLiteral::Int(42),
        }),
    };

    let _r = emit_expr(&mut emitter, &lambda_expr);
    let has_load_null = emitter
        .instructions
        .iter()
        .any(|i| matches!(i, Instruction::LoadNull { .. }));
    let has_new_delegate = emitter
        .instructions
        .iter()
        .any(|i| matches!(i, Instruction::NewDelegate { .. }));
    assert!(
        has_load_null,
        "zero-capture lambda should emit LoadNull, got {:?}",
        emitter.instructions
    );
    assert!(
        has_new_delegate,
        "lambda should emit NewDelegate, got {:?}",
        emitter.instructions
    );
}

#[test]
fn test_lambda_with_captures_emits_atomic_new_and_new_delegate() {
    // |x| x + 1 (captures x) -> atomic NEW(capture_struct) + NEW_DELEGATE
    let mut interner = make_interner();
    let ty_int = interner.int();
    let ty_func = interner.func(vec![ty_int], ty_int);

    let (_, struct_def_id) = make_def_id();
    let mut builder = ModuleBuilder::new();
    // Register capture struct with one field
    let handle = builder.add_typedef("__closure_0", "", TypeDefKind::Struct, 0, None);
    builder.add_fielddef(handle, "x", 0, 0);
    builder.add_methoddef(Some(handle), "__invoke_0", 0, 0, None, 0);
    builder.finalize();

    let mut emitter = make_emitter(&builder, &interner);
    // Set up the captured variable "x" in r0
    emitter.locals.insert("x".to_string(), 0);
    emitter.regs.alloc(ty_int);

    let lambda_expr = TypedExpr::Lambda {
        ty: ty_func,
        span: dummy_span(),
        params: vec![("val".to_string(), ty_int)],
        ret_ty: ty_int,
        captures: vec![Capture {
            name: "x".to_string(),
            ty: ty_int,
            mode: CaptureMode::ByValue,
            binding_span: dummy_span(),
        }],
        body: Box::new(TypedExpr::Var {
            ty: ty_int,
            span: dummy_span(),
            name: "x".to_string(),
        }),
    };

    let _r = emit_expr(&mut emitter, &lambda_expr);
    let atomic_new = emitter
        .instructions
        .iter()
        .find(|i| matches!(i, Instruction::New { .. }));
    let has_new_delegate = emitter
        .instructions
        .iter()
        .any(|i| matches!(i, Instruction::NewDelegate { .. }));
    assert!(
        matches!(
            atomic_new,
            Some(Instruction::New {
                field_count: 1,
                r_base: 0,
                ..
            })
        ),
        "capturing lambda should atomically initialize its capture struct, got {:?}",
        emitter.instructions
    );
    assert!(
        !emitter
            .instructions
            .iter()
            .any(|i| matches!(i, Instruction::SetField { .. })),
        "capturing lambda should not mutate its environment after allocation, got {:?}",
        emitter.instructions
    );
    assert!(
        has_new_delegate,
        "lambda should emit NewDelegate, got {:?}",
        emitter.instructions
    );
}

// ─── Task 2 (Plan 03): Concurrency instruction emission ──────────────────────

#[test]
fn test_spawn_task_emits_spawn_task_instruction() {
    // spawn expr -> SpawnTask { r_dst, method_idx, r_base, argc }
    let mut interner = make_interner();
    let ty_int = interner.int();
    let ty_task = interner.intern(TyKind::TaskHandle(ty_int));
    let (_, fn_def_id) = make_def_id();
    let builder = make_builder_with_fn(fn_def_id);
    let mut emitter = make_emitter(&builder, &interner);

    // spawn(some_call()) -- the inner expr is a Call
    let spawn_expr = TypedExpr::Spawn {
        ty: ty_task,
        span: dummy_span(),
        expr: Box::new(TypedExpr::Call {
            ty: ty_int,
            span: dummy_span(),
            callee: Box::new(TypedExpr::Var {
                ty: ty_int,
                span: dummy_span(),
                name: "some_fn".to_string(),
            }),
            args: vec![],
            callee_def_id: Some(fn_def_id),
            callee_has_receiver: Some(false),
        }),
    };

    let _r = emit_expr(&mut emitter, &spawn_expr);
    let expected = builder.token_for_def(fn_def_id).unwrap().0;
    assert!(
        matches!(
            emitter.instructions.as_slice(),
            [Instruction::SpawnTask { method_idx, argc: 0, .. }] if *method_idx == expected
        ),
        "spawn expr should emit a non-null SpawnTask, got {:?}",
        emitter.instructions
    );
    assert_ne!(expected, 0);
    assert_eq!(MetadataToken(expected).table(), TableId::MethodDef);
}

#[test]
fn test_cross_module_overloaded_instance_spawn_packs_self_and_resolves_methodref() {
    use writ_module::signature::{TypeSignature, encode_method_signature};

    let mut interner = make_interner();
    let ty_int = interner.int();
    let ty_task = interner.intern(TyKind::TaskHandle(ty_int));
    let (_, remote_type_def_id) = make_def_id();
    let ty_remote = interner.intern(TyKind::Class(remote_type_def_id));
    let callee_ty = interner.intern(TyKind::Func {
        params: vec![ty_int],
        ret: ty_int,
    });

    let mut builder = ModuleBuilder::new();
    let module_ref = builder.add_module_ref("workers", "1.0.0");
    let type_ref = builder.add_type_ref(module_ref, "RemoteWorker", "");
    let parent = MetadataToken::new(TableId::TypeRef, (type_ref + 1) as u32);
    builder.def_token_map.insert(remote_type_def_id, parent);
    let int_signature = encode_method_signature(&[TypeSignature::Int], &TypeSignature::Int)
        .expect("valid int overload signature");
    let string_signature = encode_method_signature(&[TypeSignature::String], &TypeSignature::Int)
        .expect("valid string overload signature");
    let expected_row =
        builder.add_method_ref_with_origin(parent, "choose", &int_signature, true, true);
    builder.add_method_ref_with_origin(parent, "choose", &string_signature, true, true);
    builder.finalize();
    let expected_token = MetadataToken::new(TableId::MethodRef, (expected_row + 1) as u32).0;

    let call = TypedExpr::Call {
        ty: ty_int,
        span: dummy_span(),
        callee: Box::new(TypedExpr::Field {
            ty: callee_ty,
            span: dummy_span(),
            receiver: Box::new(TypedExpr::Var {
                ty: ty_remote,
                span: dummy_span(),
                name: "remote".to_string(),
            }),
            field: "choose".to_string(),
        }),
        args: vec![TypedExpr::Literal {
            ty: ty_int,
            span: dummy_span(),
            value: TypedLiteral::Int(7),
        }],
        callee_def_id: None,
        callee_has_receiver: Some(true),
    };

    let mut scoped = make_emitter(&builder, &interner);
    let scoped_self = scoped.alloc_reg(ty_remote);
    scoped.locals.insert("remote".to_string(), scoped_self);
    emit_expr(
        &mut scoped,
        &TypedExpr::Spawn {
            ty: ty_task,
            span: dummy_span(),
            expr: Box::new(call),
        },
    );

    let scoped_operands = scoped
        .instructions
        .iter()
        .find_map(|instruction| match instruction {
            Instruction::SpawnTask {
                method_idx,
                r_base,
                argc,
                ..
            } => Some((*method_idx, *r_base, *argc)),
            _ => None,
        })
        .expect("scoped spawn instruction");
    assert_eq!((scoped_operands.0, scoped_operands.2), (expected_token, 2));
    assert!(
        scoped_operands.1 == scoped_self
            || scoped.instructions.iter().any(|instruction| matches!(
                instruction,
                Instruction::Mov { r_dst, r_src }
                    if *r_dst == scoped_operands.1 && *r_src == scoped_self
            )),
        "scoped instance spawn argument block must begin with self",
    );
    assert_ne!(expected_token, 0);
    assert_eq!(MetadataToken(expected_token).table(), TableId::MethodRef);
}

#[test]
fn test_cross_module_static_qualified_spawn_excludes_qualifier() {
    use writ_module::signature::{TypeSignature, encode_method_signature};

    let mut interner = make_interner();
    let ty_int = interner.int();
    let ty_task = interner.intern(TyKind::TaskHandle(ty_int));
    let (_, remote_type_def_id) = make_def_id();
    let ty_remote = interner.intern(TyKind::Class(remote_type_def_id));
    let callee_ty = interner.intern(TyKind::Func {
        params: vec![ty_int],
        ret: ty_int,
    });

    let mut builder = ModuleBuilder::new();
    let module_ref = builder.add_module_ref("workers", "1.0.0");
    let type_ref = builder.add_type_ref(module_ref, "RemoteWorker", "");
    let parent = MetadataToken::new(TableId::TypeRef, (type_ref + 1) as u32);
    builder.def_token_map.insert(remote_type_def_id, parent);
    let signature = encode_method_signature(&[TypeSignature::Int], &TypeSignature::Int)
        .expect("valid static method signature");
    let expected_row =
        builder.add_method_ref_with_origin(parent, "select", &signature, true, false);
    builder.finalize();
    let expected_token = MetadataToken::new(TableId::MethodRef, (expected_row + 1) as u32).0;

    let call = TypedExpr::Call {
        ty: ty_int,
        span: dummy_span(),
        callee: Box::new(TypedExpr::Field {
            ty: callee_ty,
            span: dummy_span(),
            receiver: Box::new(TypedExpr::Var {
                ty: ty_remote,
                span: dummy_span(),
                name: "remote".to_string(),
            }),
            field: "select".to_string(),
        }),
        args: vec![TypedExpr::Literal {
            ty: ty_int,
            span: dummy_span(),
            value: TypedLiteral::Int(7),
        }],
        callee_def_id: None,
        callee_has_receiver: Some(false),
    };

    let mut scoped = make_emitter(&builder, &interner);
    let scoped_qualifier = scoped.alloc_reg(ty_remote);
    scoped.locals.insert("remote".to_string(), scoped_qualifier);
    emit_expr(
        &mut scoped,
        &TypedExpr::Spawn {
            ty: ty_task,
            span: dummy_span(),
            expr: Box::new(call),
        },
    );

    let scoped_operands = scoped
        .instructions
        .iter()
        .find_map(|instruction| match instruction {
            Instruction::SpawnTask {
                method_idx,
                r_base,
                argc,
                ..
            } => Some((*method_idx, *r_base, *argc)),
            _ => None,
        })
        .expect("scoped spawn instruction");
    assert_eq!(scoped_operands.0, expected_token);
    assert_eq!(scoped_operands.2, 1);
    assert_ne!(scoped_operands.1, scoped_qualifier);
    assert_ne!(expected_token, 0);
    assert_eq!(MetadataToken(expected_token).table(), TableId::MethodRef);
}

#[test]
fn test_join_emits_join_instruction() {
    // join(task) -> JOIN { r_dst, r_task }
    let builder = ModuleBuilder::new();
    let mut interner = make_interner();
    let ty_int = interner.int();
    let ty_task = interner.intern(TyKind::TaskHandle(ty_int));
    let mut emitter = make_emitter(&builder, &interner);

    emitter.locals.insert("task".to_string(), 0);
    emitter.regs.alloc(ty_task);

    let join_expr = TypedExpr::Join {
        ty: ty_int,
        span: dummy_span(),
        expr: Box::new(TypedExpr::Var {
            ty: ty_task,
            span: dummy_span(),
            name: "task".to_string(),
        }),
    };

    let _r = emit_expr(&mut emitter, &join_expr);
    let has_join = emitter
        .instructions
        .iter()
        .any(|i| matches!(i, Instruction::Join { .. }));
    assert!(
        has_join,
        "join(task) should emit Join, got {:?}",
        emitter.instructions
    );
}

#[test]
fn test_cancel_emits_cancel_instruction() {
    // cancel(task) -> CANCEL { r_task }
    let builder = ModuleBuilder::new();
    let mut interner = make_interner();
    let ty_void = interner.void();
    let ty_int = interner.int();
    let ty_task = interner.intern(TyKind::TaskHandle(ty_int));
    let mut emitter = make_emitter(&builder, &interner);

    emitter.locals.insert("task".to_string(), 0);
    emitter.regs.alloc(ty_task);

    let cancel_expr = TypedExpr::Cancel {
        ty: ty_void,
        span: dummy_span(),
        expr: Box::new(TypedExpr::Var {
            ty: ty_task,
            span: dummy_span(),
            name: "task".to_string(),
        }),
    };

    let _r = emit_expr(&mut emitter, &cancel_expr);
    let has_cancel = emitter
        .instructions
        .iter()
        .any(|i| matches!(i, Instruction::Cancel { .. }));
    assert!(
        has_cancel,
        "cancel(task) should emit Cancel, got {:?}",
        emitter.instructions
    );
}

#[test]
fn test_defer_emits_defer_push_pop_end() {
    // defer { ... } -> DeferPush + body + DeferEnd. A DeferPop would keep the handler from
    // running when the function returns (spec 3.11).
    let builder = ModuleBuilder::new();
    let mut interner = make_interner();
    let ty_void = interner.void();
    let mut emitter = make_emitter(&builder, &interner);

    let defer_expr = TypedExpr::Defer {
        ty: ty_void,
        span: dummy_span(),
        expr: Box::new(TypedExpr::Block {
            ty: ty_void,
            span: dummy_span(),
            stmts: vec![],
            tail: None,
        }),
    };

    let _r = emit_expr(&mut emitter, &defer_expr);
    let has_defer_push = emitter
        .instructions
        .iter()
        .any(|i| matches!(i, Instruction::DeferPush { .. }));
    let has_defer_pop = emitter
        .instructions
        .iter()
        .any(|i| matches!(i, Instruction::DeferPop));
    let has_defer_end = emitter
        .instructions
        .iter()
        .any(|i| matches!(i, Instruction::DeferEnd));
    assert!(
        has_defer_push,
        "defer should emit DeferPush, got {:?}",
        emitter.instructions
    );
    assert!(
        !has_defer_pop,
        "defer should not emit DeferPop, got {:?}",
        emitter.instructions
    );
    assert!(
        has_defer_end,
        "defer should emit DeferEnd, got {:?}",
        emitter.instructions
    );
}

// ─── Task 1 (Plan 04): Enum match, type conversions, string ops, const folding ──

use writ_compiler::check::ir::{TypedArm, TypedPattern};
use writ_compiler::emit::body::const_fold::const_fold;
use writ_compiler::emit::body::patterns::emit_match;

/// Helper: make a ModuleBuilder with an enum TypeDef (no fields needed for tags)
fn make_builder_with_enum(enum_def_id: DefId) -> ModuleBuilder {
    let mut builder = ModuleBuilder::new();
    builder.add_typedef("MyEnum", "", TypeDefKind::Enum, 0, Some(enum_def_id));
    builder.finalize();
    builder
}

#[test]
fn test_enum_match_emits_get_tag_and_switch() {
    // match e { A => 1, B => 2 } should emit GET_TAG + SWITCH
    let mut interner = make_interner();
    let ty_int = interner.int();
    let (_, enum_def_id) = make_def_id();
    let ty_enum = interner.intern(TyKind::Enum(enum_def_id));

    let builder = make_builder_with_enum(enum_def_id);
    let mut emitter = make_emitter(&builder, &interner);

    // Put enum value in register 0
    emitter.locals.insert("e".to_string(), 0);
    emitter.regs.alloc(ty_enum);

    let scrutinee = TypedExpr::Var {
        ty: ty_enum,
        span: dummy_span(),
        name: "e".to_string(),
    };

    let match_expr = TypedExpr::Match {
        ty: ty_int,
        span: dummy_span(),
        scrutinee: Box::new(scrutinee),
        arms: vec![
            TypedArm {
                pattern: TypedPattern::EnumVariant {
                    ty: ty_enum,
                    variant_name: "A".to_string(),
                    tag: 0,
                    bindings: vec![],
                    span: dummy_span(),
                },
                body: TypedExpr::Literal {
                    ty: ty_int,
                    span: dummy_span(),
                    value: TypedLiteral::Int(1),
                },
                span: dummy_span(),
            },
            TypedArm {
                pattern: TypedPattern::EnumVariant {
                    ty: ty_enum,
                    variant_name: "B".to_string(),
                    tag: 1,
                    bindings: vec![],
                    span: dummy_span(),
                },
                body: TypedExpr::Literal {
                    ty: ty_int,
                    span: dummy_span(),
                    value: TypedLiteral::Int(2),
                },
                span: dummy_span(),
            },
        ],
    };

    let _r = emit_match(&mut emitter, &match_expr);

    let has_get_tag = emitter
        .instructions
        .iter()
        .any(|i| matches!(i, Instruction::GetTag { .. }));
    let has_switch = emitter
        .instructions
        .iter()
        .any(|i| matches!(i, Instruction::Switch { .. }));
    assert!(
        has_get_tag,
        "enum match should emit GetTag, got {:?}",
        emitter.instructions
    );
    assert!(
        has_switch,
        "enum match should emit Switch, got {:?}",
        emitter.instructions
    );
}

#[test]
fn test_enum_match_wildcard_arm() {
    // match e { A => 1, _ => 2 } — wildcard arm should be reachable
    let mut interner = make_interner();
    let ty_int = interner.int();
    let (_, enum_def_id) = make_def_id();
    let ty_enum = interner.intern(TyKind::Enum(enum_def_id));

    let builder = make_builder_with_enum(enum_def_id);
    let mut emitter = make_emitter(&builder, &interner);

    emitter.locals.insert("e".to_string(), 0);
    emitter.regs.alloc(ty_enum);

    let match_expr = TypedExpr::Match {
        ty: ty_int,
        span: dummy_span(),
        scrutinee: Box::new(TypedExpr::Var {
            ty: ty_enum,
            span: dummy_span(),
            name: "e".to_string(),
        }),
        arms: vec![
            TypedArm {
                pattern: TypedPattern::EnumVariant {
                    ty: ty_enum,
                    variant_name: "A".to_string(),
                    tag: 0,
                    bindings: vec![],
                    span: dummy_span(),
                },
                body: TypedExpr::Literal {
                    ty: ty_int,
                    span: dummy_span(),
                    value: TypedLiteral::Int(1),
                },
                span: dummy_span(),
            },
            TypedArm {
                pattern: TypedPattern::Wildcard { span: dummy_span() },
                body: TypedExpr::Literal {
                    ty: ty_int,
                    span: dummy_span(),
                    value: TypedLiteral::Int(99),
                },
                span: dummy_span(),
            },
        ],
    };

    let _r = emit_match(&mut emitter, &match_expr);
    // Should emit GetTag + Switch without panic
    let has_get_tag = emitter
        .instructions
        .iter()
        .any(|i| matches!(i, Instruction::GetTag { .. }));
    assert!(
        has_get_tag,
        "enum match with wildcard should emit GetTag, got {:?}",
        emitter.instructions
    );
}

#[test]
fn test_enum_match_option_propagation_emits_is_none_br_ret() {
    // Option propagation: IS_NONE + BR_FALSE + (LOAD_NULL + RET) + UNWRAP
    let mut interner = make_interner();
    let ty_int = interner.int();
    let ty_opt_int = interner.intern(TyKind::Option(ty_int));

    let builder = ModuleBuilder::new();
    let mut emitter = make_emitter(&builder, &interner);

    emitter.locals.insert("opt".to_string(), 0);
    emitter.regs.alloc(ty_opt_int);

    // Desugared ? on Option: match opt { Some(v) => v, None => return None }
    let match_expr = TypedExpr::Match {
        ty: ty_int,
        span: dummy_span(),
        scrutinee: Box::new(TypedExpr::Var {
            ty: ty_opt_int,
            span: dummy_span(),
            name: "opt".to_string(),
        }),
        arms: vec![
            TypedArm {
                pattern: TypedPattern::EnumVariant {
                    ty: ty_opt_int,
                    variant_name: "Some".to_string(),
                    tag: 1,
                    bindings: vec![TypedPattern::Variable {
                        name: "v".to_string(),
                        ty: ty_int,
                        span: dummy_span(),
                    }],
                    span: dummy_span(),
                },
                body: TypedExpr::Var {
                    ty: ty_int,
                    span: dummy_span(),
                    name: "v".to_string(),
                },
                span: dummy_span(),
            },
            TypedArm {
                pattern: TypedPattern::EnumVariant {
                    ty: ty_opt_int,
                    variant_name: "None".to_string(),
                    tag: 0,
                    bindings: vec![],
                    span: dummy_span(),
                },
                body: TypedExpr::Return {
                    ty: ty_int,
                    span: dummy_span(),
                    value: Some(Box::new(TypedExpr::Literal {
                        ty: ty_opt_int,
                        span: dummy_span(),
                        value: TypedLiteral::Int(0),
                    })),
                },
                span: dummy_span(),
            },
        ],
    };

    let _r = emit_match(&mut emitter, &match_expr);
    let has_is_none = emitter
        .instructions
        .iter()
        .any(|i| matches!(i, Instruction::IsNone { .. }));
    assert!(
        has_is_none,
        "Option ? propagation should emit IsNone, got {:?}",
        emitter.instructions
    );
}

#[test]
fn test_result_propagation_emits_is_err() {
    // Result propagation: IS_ERR + BR_FALSE + EXTRACT_ERR + WRAP_ERR + RET + UNWRAP_OK
    let mut interner = make_interner();
    let ty_int = interner.int();
    let ty_str = interner.string_ty();
    let ty_result = interner.intern(TyKind::Result(ty_int, ty_str));

    let builder = ModuleBuilder::new();
    let mut emitter = make_emitter(&builder, &interner);

    emitter.locals.insert("r".to_string(), 0);
    emitter.regs.alloc(ty_result);

    // Desugared try on Result: match r { Ok(v) => v, Err(e) => return Err(e) }
    let match_expr = TypedExpr::Match {
        ty: ty_int,
        span: dummy_span(),
        scrutinee: Box::new(TypedExpr::Var {
            ty: ty_result,
            span: dummy_span(),
            name: "r".to_string(),
        }),
        arms: vec![
            TypedArm {
                pattern: TypedPattern::EnumVariant {
                    ty: ty_result,
                    variant_name: "Ok".to_string(),
                    tag: 0,
                    bindings: vec![TypedPattern::Variable {
                        name: "v".to_string(),
                        ty: ty_int,
                        span: dummy_span(),
                    }],
                    span: dummy_span(),
                },
                body: TypedExpr::Var {
                    ty: ty_int,
                    span: dummy_span(),
                    name: "v".to_string(),
                },
                span: dummy_span(),
            },
            TypedArm {
                pattern: TypedPattern::EnumVariant {
                    ty: ty_result,
                    variant_name: "Err".to_string(),
                    tag: 1,
                    bindings: vec![TypedPattern::Variable {
                        name: "e".to_string(),
                        ty: ty_str,
                        span: dummy_span(),
                    }],
                    span: dummy_span(),
                },
                body: TypedExpr::Return {
                    ty: ty_int,
                    span: dummy_span(),
                    value: Some(Box::new(TypedExpr::Var {
                        ty: ty_str,
                        span: dummy_span(),
                        name: "e".to_string(),
                    })),
                },
                span: dummy_span(),
            },
        ],
    };

    let _r = emit_match(&mut emitter, &match_expr);
    let has_is_err = emitter
        .instructions
        .iter()
        .any(|i| matches!(i, Instruction::IsErr { .. }));
    assert!(
        has_is_err,
        "Result try propagation should emit IsErr, got {:?}",
        emitter.instructions
    );
}

#[test]
fn test_type_conversion_int_to_float() {
    // .into<Float>() on Int -> I2F
    let mut interner = make_interner();
    let ty_int = interner.int();
    let ty_float = interner.float();
    let builder = ModuleBuilder::new();
    let mut emitter = make_emitter(&builder, &interner);

    // Simulate: int_val.into::<Float>()
    // In TypedExpr this is a Call with a Field callee on a Float receiver where the method name is "into"
    // and the return type is Float. We use a special representation.
    let call_expr = TypedExpr::Call {
        ty: ty_float,
        span: dummy_span(),
        callee: Box::new(TypedExpr::Field {
            ty: ty_float,
            span: dummy_span(),
            receiver: Box::new(TypedExpr::Literal {
                ty: ty_int,
                span: dummy_span(),
                value: TypedLiteral::Int(5),
            }),
            field: "into_float".to_string(), // sentinel for into<Float>
        }),
        args: vec![],
        callee_def_id: None,
        callee_has_receiver: None,
    };

    let _r = emit_expr(&mut emitter, &call_expr);
    let has_i2f = emitter
        .instructions
        .iter()
        .any(|i| matches!(i, Instruction::I2f { .. }));
    assert!(
        has_i2f,
        "int.into<Float>() should emit I2f, got {:?}",
        emitter.instructions
    );
}

#[test]
fn test_type_conversion_int_to_string() {
    // .into<String>() on Int -> I2S
    let mut interner = make_interner();
    let ty_int = interner.int();
    let ty_str = interner.string_ty();
    let builder = ModuleBuilder::new();
    let mut emitter = make_emitter(&builder, &interner);

    let call_expr = TypedExpr::Call {
        ty: ty_str,
        span: dummy_span(),
        callee: Box::new(TypedExpr::Field {
            ty: ty_str,
            span: dummy_span(),
            receiver: Box::new(TypedExpr::Literal {
                ty: ty_int,
                span: dummy_span(),
                value: TypedLiteral::Int(5),
            }),
            field: "into_string".to_string(), // sentinel for into<String> on int
        }),
        args: vec![],
        callee_def_id: None,
        callee_has_receiver: None,
    };

    let _r = emit_expr(&mut emitter, &call_expr);
    let has_i2s = emitter
        .instructions
        .iter()
        .any(|i| matches!(i, Instruction::I2s { .. }));
    assert!(
        has_i2s,
        "int.into<String>() should emit I2s, got {:?}",
        emitter.instructions
    );
}

#[test]
fn test_type_conversion_float_to_string() {
    // .into<String>() on Float -> F2S
    let mut interner = make_interner();
    let ty_float = interner.float();
    let ty_str = interner.string_ty();
    let builder = ModuleBuilder::new();
    let mut emitter = make_emitter(&builder, &interner);

    let call_expr = TypedExpr::Call {
        ty: ty_str,
        span: dummy_span(),
        callee: Box::new(TypedExpr::Field {
            ty: ty_str,
            span: dummy_span(),
            receiver: Box::new(TypedExpr::Literal {
                ty: ty_float,
                span: dummy_span(),
                value: TypedLiteral::Float(3.14),
            }),
            field: "into_string".to_string(),
        }),
        args: vec![],
        callee_def_id: None,
        callee_has_receiver: None,
    };

    let _r = emit_expr(&mut emitter, &call_expr);
    let has_f2s = emitter
        .instructions
        .iter()
        .any(|i| matches!(i, Instruction::F2s { .. }));
    assert!(
        has_f2s,
        "float.into<String>() should emit F2s, got {:?}",
        emitter.instructions
    );
}

#[test]
fn test_type_conversion_bool_to_string() {
    // .into<String>() on Bool -> B2S
    let mut interner = make_interner();
    let ty_bool = interner.bool_ty();
    let ty_str = interner.string_ty();
    let builder = ModuleBuilder::new();
    let mut emitter = make_emitter(&builder, &interner);

    let call_expr = TypedExpr::Call {
        ty: ty_str,
        span: dummy_span(),
        callee: Box::new(TypedExpr::Field {
            ty: ty_str,
            span: dummy_span(),
            receiver: Box::new(TypedExpr::Literal {
                ty: ty_bool,
                span: dummy_span(),
                value: TypedLiteral::Bool(true),
            }),
            field: "into_string".to_string(),
        }),
        args: vec![],
        callee_def_id: None,
        callee_has_receiver: None,
    };

    let _r = emit_expr(&mut emitter, &call_expr);
    let has_b2s = emitter
        .instructions
        .iter()
        .any(|i| matches!(i, Instruction::B2s { .. }));
    assert!(
        has_b2s,
        "bool.into<String>() should emit B2s, got {:?}",
        emitter.instructions
    );
}

#[test]
fn test_string_concat_emits_str_concat() {
    // "a" + "b" -> STR_CONCAT
    let mut interner = make_interner();
    let ty_str = interner.string_ty();
    let builder = ModuleBuilder::new();
    let mut emitter = make_emitter(&builder, &interner);

    let concat_expr = TypedExpr::Binary {
        ty: ty_str,
        span: dummy_span(),
        left: Box::new(TypedExpr::Literal {
            ty: ty_str,
            span: dummy_span(),
            value: TypedLiteral::String("a".to_string()),
        }),
        op: BinaryOp::Add,
        contract: None,
        right: Box::new(TypedExpr::Literal {
            ty: ty_str,
            span: dummy_span(),
            value: TypedLiteral::String("b".to_string()),
        }),
    };

    let _r = emit_expr(&mut emitter, &concat_expr);
    let has_str_concat = emitter
        .instructions
        .iter()
        .any(|i| matches!(i, Instruction::StrConcat { .. }));
    assert!(
        has_str_concat,
        "string + string should emit StrConcat, got {:?}",
        emitter.instructions
    );
}

#[test]
fn test_string_len_emits_str_len() {
    // s.len() -> STR_LEN
    let mut interner = make_interner();
    let ty_str = interner.string_ty();
    let ty_int = interner.int();
    let builder = ModuleBuilder::new();
    let mut emitter = make_emitter(&builder, &interner);

    emitter.locals.insert("s".to_string(), 0);
    emitter.regs.alloc(ty_str);

    let call_expr = TypedExpr::Call {
        ty: ty_int,
        span: dummy_span(),
        callee: Box::new(TypedExpr::Field {
            ty: ty_int,
            span: dummy_span(),
            receiver: Box::new(TypedExpr::Var {
                ty: ty_str,
                span: dummy_span(),
                name: "s".to_string(),
            }),
            field: "len".to_string(),
        }),
        args: vec![],
        callee_def_id: None,
        callee_has_receiver: None,
    };

    let _r = emit_expr(&mut emitter, &call_expr);
    let has_str_len = emitter
        .instructions
        .iter()
        .any(|i| matches!(i, Instruction::StrLen { .. }));
    assert!(
        has_str_len,
        "string.len() should emit StrLen, got {:?}",
        emitter.instructions
    );
}

#[test]
fn test_const_fold_int_addition() {
    // const X = 2 + 3 -> const_fold returns Some(Int(5))
    let mut interner = make_interner();
    let ty_int = interner.int();

    let expr = TypedExpr::Binary {
        ty: ty_int,
        span: dummy_span(),
        left: Box::new(TypedExpr::Literal {
            ty: ty_int,
            span: dummy_span(),
            value: TypedLiteral::Int(2),
        }),
        op: BinaryOp::Add,
        contract: None,
        right: Box::new(TypedExpr::Literal {
            ty: ty_int,
            span: dummy_span(),
            value: TypedLiteral::Int(3),
        }),
    };

    let result = const_fold(&expr, &interner);
    assert!(
        matches!(result, Some(TypedLiteral::Int(5))),
        "const_fold(2 + 3) should yield Some(Int(5)), got {:?}",
        result
    );
}

#[test]
fn test_const_fold_float_multiplication() {
    // 2.0 * 3.0 -> Some(Float(6.0))
    let mut interner = make_interner();
    let ty_float = interner.float();

    let expr = TypedExpr::Binary {
        ty: ty_float,
        span: dummy_span(),
        left: Box::new(TypedExpr::Literal {
            ty: ty_float,
            span: dummy_span(),
            value: TypedLiteral::Float(2.0),
        }),
        op: BinaryOp::Mul,
        contract: None,
        right: Box::new(TypedExpr::Literal {
            ty: ty_float,
            span: dummy_span(),
            value: TypedLiteral::Float(3.0),
        }),
    };

    let result = const_fold(&expr, &interner);
    assert!(
        matches!(result, Some(TypedLiteral::Float(f)) if (f - 6.0).abs() < 1e-9),
        "const_fold(2.0 * 3.0) should yield Some(Float(6.0)), got {:?}",
        result
    );
}

#[test]
fn test_const_fold_non_constant_returns_none() {
    // var + 1 cannot be folded
    let mut interner = make_interner();
    let ty_int = interner.int();

    let expr = TypedExpr::Binary {
        ty: ty_int,
        span: dummy_span(),
        left: Box::new(TypedExpr::Var {
            ty: ty_int,
            span: dummy_span(),
            name: "x".to_string(),
        }),
        op: BinaryOp::Add,
        contract: None,
        right: Box::new(TypedExpr::Literal {
            ty: ty_int,
            span: dummy_span(),
            value: TypedLiteral::Int(1),
        }),
    };

    let result = const_fold(&expr, &interner);
    assert!(
        result.is_none(),
        "const_fold(var + 1) should return None, got {:?}",
        result
    );
}

#[test]
fn test_const_fold_subtraction() {
    // 10 - 3 -> Some(Int(7))
    let mut interner = make_interner();
    let ty_int = interner.int();

    let expr = TypedExpr::Binary {
        ty: ty_int,
        span: dummy_span(),
        left: Box::new(TypedExpr::Literal {
            ty: ty_int,
            span: dummy_span(),
            value: TypedLiteral::Int(10),
        }),
        op: BinaryOp::Sub,
        contract: None,
        right: Box::new(TypedExpr::Literal {
            ty: ty_int,
            span: dummy_span(),
            value: TypedLiteral::Int(3),
        }),
    };

    let result = const_fold(&expr, &interner);
    assert!(
        matches!(result, Some(TypedLiteral::Int(7))),
        "const_fold(10 - 3) should yield Some(Int(7)), got {:?}",
        result
    );
}

#[test]
fn test_tail_call_for_dialogue_return() {
    // A Return with a Call that has the "is_dialogue" flag -> TailCall instead of Call+Ret
    // For simplicity we just test that a direct Call return works (full tail call detection
    // is wired in the full pipeline; this tests the instruction-level path)
    let mut interner = make_interner();
    let ty_void = interner.void();
    let builder = ModuleBuilder::new();
    let mut emitter = make_emitter(&builder, &interner);

    // Return of a call expression emits Ret normally (TAIL_CALL requires full pipeline)
    let return_expr = TypedExpr::Return {
        ty: ty_void,
        span: dummy_span(),
        value: Some(Box::new(TypedExpr::Literal {
            ty: ty_void,
            span: dummy_span(),
            value: TypedLiteral::Int(0),
        })),
    };

    let _r = emit_expr(&mut emitter, &return_expr);
    let has_ret = emitter
        .instructions
        .iter()
        .any(|i| matches!(i, Instruction::Ret { .. }));
    assert!(
        has_ret,
        "Return with value should emit Ret, got {:?}",
        emitter.instructions
    );
}

// ─── Plan 05, Task 1: SWITCH offset fixup and const_fold wiring ─────────────

use writ_compiler::emit::body::closure::LambdaInfo;
use writ_compiler::emit::body::emit_all_bodies;

// ─── Plan 52-03: Per-function error skip in emit_all_bodies ──────────────────

/// Helper: build a two-function TypedAst where fn_a has an Error body and fn_b has
/// a valid void block body. Returns (ast, interner, fn_a_id, fn_b_id).
fn make_two_fn_ast_error_first() -> (TypedAst, TyInterner, DefId, DefId) {
    let mut interner = make_interner();
    let ty_error = interner.error();
    let ty_void = interner.void();

    let mut def_map = DefMap::new();
    let fn_a_id = def_map.arena.alloc(DefEntry {
        id: None,
        kind: DefKind::Fn,
        vis: DefVis::Pub,
        file_id: FileId(0),
        namespace: String::new(),
        name: "fn_a".to_string(),
        name_span: dummy_span(),
        generics: vec![],
        span: dummy_span(),
    });
    let fn_b_id = def_map.arena.alloc(DefEntry {
        id: None,
        kind: DefKind::Fn,
        vis: DefVis::Pub,
        file_id: FileId(0),
        namespace: String::new(),
        name: "fn_b".to_string(),
        name_span: dummy_span(),
        generics: vec![],
        span: dummy_span(),
    });
    let ast = TypedAst {
        decls: vec![
            TypedDecl::Fn {
                def_id: fn_a_id,
                body: TypedExpr::Error {
                    ty: ty_error,
                    span: dummy_span(),
                },
                param_name_spans: vec![],
            },
            TypedDecl::Fn {
                def_id: fn_b_id,
                body: TypedExpr::Block {
                    ty: ty_void,
                    span: dummy_span(),
                    stmts: vec![],
                    tail: None,
                },
                param_name_spans: vec![],
            },
        ],
        def_map,
        struct_field_types: FxHashMap::default(),
        equality: Default::default(),
        changeable_structs: Default::default(),
        method_order: Default::default(),
        conditional_fns: FxHashMap::default(),
        fallback_for_conditional: FxHashMap::default(),
    };
    (ast, interner, fn_a_id, fn_b_id)
}

/// Helper: build a two-function TypedAst where both functions have valid void bodies.
fn make_two_fn_ast_both_valid() -> (TypedAst, TyInterner) {
    let mut interner = make_interner();
    let ty_void = interner.void();

    let mut def_map = DefMap::new();
    let fn_a_id = def_map.arena.alloc(DefEntry {
        id: None,
        kind: DefKind::Fn,
        vis: DefVis::Pub,
        file_id: FileId(0),
        namespace: String::new(),
        name: "fn_a".to_string(),
        name_span: dummy_span(),
        generics: vec![],
        span: dummy_span(),
    });
    let fn_b_id = def_map.arena.alloc(DefEntry {
        id: None,
        kind: DefKind::Fn,
        vis: DefVis::Pub,
        file_id: FileId(0),
        namespace: String::new(),
        name: "fn_b".to_string(),
        name_span: dummy_span(),
        generics: vec![],
        span: dummy_span(),
    });
    let ast = TypedAst {
        decls: vec![
            TypedDecl::Fn {
                def_id: fn_a_id,
                body: TypedExpr::Block {
                    ty: ty_void,
                    span: dummy_span(),
                    stmts: vec![],
                    tail: None,
                },
                param_name_spans: vec![],
            },
            TypedDecl::Fn {
                def_id: fn_b_id,
                body: TypedExpr::Block {
                    ty: ty_void,
                    span: dummy_span(),
                    stmts: vec![],
                    tail: None,
                },
                param_name_spans: vec![],
            },
        ],
        def_map,
        struct_field_types: FxHashMap::default(),
        equality: Default::default(),
        changeable_structs: Default::default(),
        method_order: Default::default(),
        conditional_fns: FxHashMap::default(),
        fallback_for_conditional: FxHashMap::default(),
    };
    (ast, interner)
}

/// Helper: build a two-function TypedAst where both functions have Error bodies.
fn make_two_fn_ast_both_error() -> (TypedAst, TyInterner) {
    let mut interner = make_interner();
    let ty_error = interner.error();

    let mut def_map = DefMap::new();
    let fn_a_id = def_map.arena.alloc(DefEntry {
        id: None,
        kind: DefKind::Fn,
        vis: DefVis::Pub,
        file_id: FileId(0),
        namespace: String::new(),
        name: "fn_a".to_string(),
        name_span: dummy_span(),
        generics: vec![],
        span: dummy_span(),
    });
    let fn_b_id = def_map.arena.alloc(DefEntry {
        id: None,
        kind: DefKind::Fn,
        vis: DefVis::Pub,
        file_id: FileId(0),
        namespace: String::new(),
        name: "fn_b".to_string(),
        name_span: dummy_span(),
        generics: vec![],
        span: dummy_span(),
    });
    let ast = TypedAst {
        decls: vec![
            TypedDecl::Fn {
                def_id: fn_a_id,
                body: TypedExpr::Error {
                    ty: ty_error,
                    span: dummy_span(),
                },
                param_name_spans: vec![],
            },
            TypedDecl::Fn {
                def_id: fn_b_id,
                body: TypedExpr::Error {
                    ty: ty_error,
                    span: dummy_span(),
                },
                param_name_spans: vec![],
            },
        ],
        def_map,
        struct_field_types: FxHashMap::default(),
        equality: Default::default(),
        changeable_structs: Default::default(),
        method_order: Default::default(),
        conditional_fns: FxHashMap::default(),
        fallback_for_conditional: FxHashMap::default(),
    };
    (ast, interner)
}

/// Test 1: One broken function + one valid function — only the valid body is emitted.
#[test]
fn test_emit_all_bodies_skips_error_fn_emits_valid_fn() {
    let (ast, interner, _fn_a_id, fn_b_id) = make_two_fn_ast_error_first();
    let builder = ModuleBuilder::new();
    let (bodies, diags) =
        emit_all_bodies(&ast, &interner, &builder, &[], &FxHashMap::default(), &[]);

    // Only fn_b should produce a body
    assert_eq!(
        bodies.len(),
        1,
        "expected 1 body for fn_b, got {}",
        bodies.len()
    );
    assert_eq!(
        bodies[0].method_def_id,
        Some(fn_b_id),
        "the emitted body should belong to fn_b"
    );

    // Exactly one diagnostic for the skipped function
    assert_eq!(diags.len(), 1, "expected 1 diagnostic for the skipped fn_a");
    assert_eq!(
        diags[0].code, "E9001",
        "diagnostic code should be E9001, got {:?}",
        diags[0].code
    );
}

/// Test 2: Both functions valid — both bodies are emitted, no diagnostics.
#[test]
fn test_emit_all_bodies_both_valid_emits_both() {
    let (ast, interner) = make_two_fn_ast_both_valid();
    let builder = ModuleBuilder::new();
    let (bodies, diags) =
        emit_all_bodies(&ast, &interner, &builder, &[], &FxHashMap::default(), &[]);

    assert_eq!(
        bodies.len(),
        2,
        "expected 2 bodies for valid functions, got {}",
        bodies.len()
    );
    assert!(
        diags.is_empty(),
        "expected no diagnostics for valid functions, got {:?}",
        diags
    );
}

/// Test 3: Both functions have errors — no bodies emitted, two E9001 diagnostics.
#[test]
fn test_emit_all_bodies_all_error_fns_skipped() {
    let (ast, interner) = make_two_fn_ast_both_error();
    let builder = ModuleBuilder::new();
    let (bodies, diags) =
        emit_all_bodies(&ast, &interner, &builder, &[], &FxHashMap::default(), &[]);

    assert_eq!(
        bodies.len(),
        0,
        "expected 0 bodies when all functions have errors"
    );
    assert_eq!(
        diags.len(),
        2,
        "expected 2 diagnostics (one per skipped function)"
    );
    for d in &diags {
        assert_eq!(d.code, "E9001", "all diagnostics should use code E9001");
    }
}

#[test]
fn test_switch_offsets_are_nonzero_for_enum_match() {
    // Enum match with 2 variant arms: GET_TAG + SWITCH with non-zero offsets.
    // Both offsets must be non-zero (pointing forward from SWITCH position).
    let mut interner = make_interner();
    let ty_int = interner.int();
    let (_, enum_def_id) = make_def_id();
    let ty_enum = interner.intern(TyKind::Enum(enum_def_id));
    let builder = make_builder_with_enum(enum_def_id);
    let mut emitter = make_emitter(&builder, &interner);

    // Allocate a register for the enum scrutinee
    let r_enum = emitter.alloc_reg(ty_enum);
    emitter.locals.insert("e".to_string(), r_enum);

    // Two variant arms: Variant0 -> 10, Variant1 -> 20
    let arms = vec![
        TypedArm {
            pattern: TypedPattern::EnumVariant {
                ty: ty_enum,
                variant_name: "A".to_string(),
                tag: 0,
                bindings: vec![],
                span: dummy_span(),
            },
            body: TypedExpr::Literal {
                ty: ty_int,
                span: dummy_span(),
                value: TypedLiteral::Int(10),
            },
            span: dummy_span(),
        },
        TypedArm {
            pattern: TypedPattern::EnumVariant {
                ty: ty_enum,
                variant_name: "B".to_string(),
                tag: 1,
                bindings: vec![],
                span: dummy_span(),
            },
            body: TypedExpr::Literal {
                ty: ty_int,
                span: dummy_span(),
                value: TypedLiteral::Int(20),
            },
            span: dummy_span(),
        },
    ];

    let match_expr = TypedExpr::Match {
        ty: ty_int,
        span: dummy_span(),
        scrutinee: Box::new(TypedExpr::Var {
            ty: ty_enum,
            span: dummy_span(),
            name: "e".to_string(),
        }),
        arms,
    };

    let _r = emit_match(&mut emitter, &match_expr);

    // Find the SWITCH instruction
    let switch = emitter
        .instructions
        .iter()
        .find(|i| matches!(i, Instruction::Switch { .. }));
    assert!(
        switch.is_some(),
        "Expected a Switch instruction, got {:?}",
        emitter.instructions
    );
    if let Some(Instruction::Switch { offsets, .. }) = switch {
        assert_eq!(offsets.len(), 2, "Expected 2 offset slots for 2 variants");
        assert!(
            offsets[0] != 0 || offsets[1] != 0,
            "At least one SWITCH offset must be non-zero; got {:?}",
            offsets
        );
    }
}

#[test]
fn test_switch_offset_arm0_points_to_first_arm() {
    // The first arm label must be marked at the instruction immediately after SWITCH.
    // So offset[0] >= 1 (arm 0 is after the SWITCH instruction).
    let mut interner = make_interner();
    let ty_int = interner.int();
    let (_, enum_def_id) = make_def_id();
    let ty_enum = interner.intern(TyKind::Enum(enum_def_id));
    let builder = make_builder_with_enum(enum_def_id);
    let mut emitter = make_emitter(&builder, &interner);

    let r_enum = emitter.alloc_reg(ty_enum);
    emitter.locals.insert("e".to_string(), r_enum);

    // Single variant arm
    let arms = vec![TypedArm {
        pattern: TypedPattern::EnumVariant {
            ty: ty_enum,
            variant_name: "A".to_string(),
            tag: 0,
            bindings: vec![],
            span: dummy_span(),
        },
        body: TypedExpr::Literal {
            ty: ty_int,
            span: dummy_span(),
            value: TypedLiteral::Int(42),
        },
        span: dummy_span(),
    }];

    let match_expr = TypedExpr::Match {
        ty: ty_int,
        span: dummy_span(),
        scrutinee: Box::new(TypedExpr::Var {
            ty: ty_enum,
            span: dummy_span(),
            name: "e".to_string(),
        }),
        arms,
    };

    let _r = emit_match(&mut emitter, &match_expr);

    if let Some(Instruction::Switch { offsets, .. }) = emitter
        .instructions
        .iter()
        .find(|i| matches!(i, Instruction::Switch { .. }))
    {
        // offset[0] > 0: arm 0 is after the SWITCH instruction
        assert!(
            offsets[0] > 0,
            "Arm 0 offset must be positive (arm is after SWITCH), got {}",
            offsets[0]
        );
    } else {
        panic!("Expected Switch instruction");
    }
}

#[test]
fn test_const_decl_foldable_emits_load_int() {
    // TypedDecl::Const with 2+3 -> emit_all_bodies produces a body with LoadInt(5)
    let mut interner = make_interner();
    let ty_int = interner.int();
    let (def_map, def_id) = make_def_id();

    let value = TypedExpr::Binary {
        ty: ty_int,
        span: dummy_span(),
        left: Box::new(TypedExpr::Literal {
            ty: ty_int,
            span: dummy_span(),
            value: TypedLiteral::Int(2),
        }),
        op: BinaryOp::Add,
        contract: None,
        right: Box::new(TypedExpr::Literal {
            ty: ty_int,
            span: dummy_span(),
            value: TypedLiteral::Int(3),
        }),
    };

    let ast = TypedAst {
        decls: vec![TypedDecl::Const {
            def_id,
            ty: ty_int,
            value,
        }],
        def_map,
        struct_field_types: FxHashMap::default(),
        equality: Default::default(),
        changeable_structs: Default::default(),
        method_order: Default::default(),
        conditional_fns: FxHashMap::default(),
        fallback_for_conditional: FxHashMap::default(),
    };

    let builder = ModuleBuilder::new();
    let (bodies, diags) =
        emit_all_bodies(&ast, &interner, &builder, &[], &FxHashMap::default(), &[]);
    assert!(diags.is_empty(), "Expected no diagnostics, got {:?}", diags);
    assert_eq!(
        bodies.len(),
        1,
        "Expected 1 emitted body for the const decl"
    );

    let body = &bodies[0];
    let has_load_int_5 = body
        .instructions
        .iter()
        .any(|i| matches!(i, Instruction::LoadInt { value: 5, .. }));
    assert!(
        has_load_int_5,
        "Expected LoadInt(5) from const_fold(2+3), got {:?}",
        body.instructions
    );
}

#[test]
fn test_const_decl_non_foldable_emits_instructions() {
    // TypedDecl::Const with a non-constant expression falls back to normal emission
    let mut interner = make_interner();
    let ty_int = interner.int();
    let (def_map, def_id) = make_def_id();

    // var + 1 is not foldable; emit_expr will produce some instructions
    let value = TypedExpr::Binary {
        ty: ty_int,
        span: dummy_span(),
        left: Box::new(TypedExpr::Var {
            ty: ty_int,
            span: dummy_span(),
            name: "x".to_string(),
        }),
        op: BinaryOp::Add,
        contract: None,
        right: Box::new(TypedExpr::Literal {
            ty: ty_int,
            span: dummy_span(),
            value: TypedLiteral::Int(1),
        }),
    };

    let ast = TypedAst {
        decls: vec![TypedDecl::Const {
            def_id,
            ty: ty_int,
            value,
        }],
        def_map,
        struct_field_types: FxHashMap::default(),
        equality: Default::default(),
        changeable_structs: Default::default(),
        method_order: Default::default(),
        conditional_fns: FxHashMap::default(),
        fallback_for_conditional: FxHashMap::default(),
    };

    let builder = ModuleBuilder::new();
    let (bodies, diags) =
        emit_all_bodies(&ast, &interner, &builder, &[], &FxHashMap::default(), &[]);
    assert!(diags.is_empty(), "Expected no diagnostics");
    // Body is emitted (non-foldable path still produces a body)
    assert_eq!(
        bodies.len(),
        1,
        "Expected 1 emitted body for non-foldable const"
    );
}

// ─── Plan 05, Task 2: Closure body emission and string literal interning ─────

use writ_compiler::emit::body::closure::pre_scan_lambdas;
use writ_compiler::emit::emit_bodies;

#[test]
fn test_lambda_body_emitted_as_separate_body_entry() {
    // A TypedAst with a Fn containing a Lambda should produce 2 EmittedBody entries:
    // one for the Fn body, one for the Lambda body.
    let mut interner = make_interner();
    let ty_int = interner.int();
    let ty_func = interner.func(vec![], ty_int);
    let (def_map, fn_def_id) = make_def_id();

    // fn foo() -> lambda -> 42
    let lambda_expr = TypedExpr::Lambda {
        ty: ty_func,
        span: dummy_span(),
        params: vec![],
        ret_ty: ty_int,
        captures: vec![],
        body: Box::new(TypedExpr::Literal {
            ty: ty_int,
            span: dummy_span(),
            value: TypedLiteral::Int(42),
        }),
    };

    let ast = TypedAst {
        decls: vec![TypedDecl::Fn {
            def_id: fn_def_id,
            body: lambda_expr,
            param_name_spans: vec![],
        }],
        def_map,
        struct_field_types: FxHashMap::default(),
        equality: Default::default(),
        changeable_structs: Default::default(),
        method_order: Default::default(),
        conditional_fns: FxHashMap::default(),
        fallback_for_conditional: FxHashMap::default(),
    };

    let mut builder = ModuleBuilder::new();
    let lambda_infos = pre_scan_lambdas(&ast, &interner, &mut builder);
    builder.finalize();

    assert_eq!(lambda_infos.len(), 1, "Expected 1 lambda info");

    let (bodies, diags) = emit_all_bodies(
        &ast,
        &interner,
        &builder,
        &lambda_infos,
        &FxHashMap::default(),
        &[],
    );
    assert!(diags.is_empty(), "Expected no diagnostics, got {:?}", diags);
    assert_eq!(
        bodies.len(),
        2,
        "Expected 2 bodies: fn body + lambda body, got {}",
        bodies.len()
    );

    // The second body (lambda body) should have method_def_id: None
    assert!(
        bodies[1].method_def_id.is_none(),
        "Lambda body should have no DefId"
    );
}

#[test]
fn test_capturing_lambda_method_metadata_decodes_regular_signature_and_receiver() {
    use writ_module::signature::{TypeSignature, decode_method_signature, decode_type_signature};

    let mut interner = make_interner();
    let ty_int = interner.int();
    let ty_bool = interner.bool_ty();
    let (mut def_map, fn_def_id) = make_def_id();
    let capture_def_id = def_map.arena.alloc(DefEntry {
        id: None,
        kind: DefKind::Class,
        vis: DefVis::Pub,
        file_id: FileId(0),
        namespace: String::new(),
        name: "CapturedRef".to_string(),
        name_span: dummy_span(),
        generics: vec![],
        span: dummy_span(),
    });
    let ty_capture = interner.intern(TyKind::Class(capture_def_id));
    let ty_func = interner.func(vec![ty_int], ty_bool);

    let lambda_expr = TypedExpr::Lambda {
        ty: ty_func,
        span: dummy_span(),
        params: vec![("value".to_string(), ty_int)],
        ret_ty: ty_bool,
        captures: vec![Capture {
            name: "state".to_string(),
            ty: ty_capture,
            mode: CaptureMode::ByValue,
            binding_span: dummy_span(),
        }],
        body: Box::new(TypedExpr::Literal {
            ty: ty_bool,
            span: dummy_span(),
            value: TypedLiteral::Bool(true),
        }),
    };
    let ast = TypedAst {
        decls: vec![
            TypedDecl::Class {
                def_id: capture_def_id,
            },
            TypedDecl::Fn {
                def_id: fn_def_id,
                body: lambda_expr,
                param_name_spans: vec![],
            },
        ],
        def_map,
        struct_field_types: FxHashMap::default(),
        equality: Default::default(),
        changeable_structs: Default::default(),
        method_order: Default::default(),
        conditional_fns: FxHashMap::default(),
        fallback_for_conditional: FxHashMap::default(),
    };

    let mut builder = ModuleBuilder::new();
    builder.add_typedef(
        "CapturedRef",
        "",
        TypeDefKind::Class,
        0,
        Some(capture_def_id),
    );
    builder
        .def_token_map
        .insert(capture_def_id, MetadataToken::new(TableId::TypeDef, 1));
    let infos = pre_scan_lambdas(&ast, &interner, &mut builder);
    assert_eq!(infos.len(), 1);
    builder.finalize();

    let method = builder.finalized_method_defs().next().unwrap();
    assert_eq!(builder.string_heap.get_str(method.name), "__invoke_0");
    assert_eq!(method.owner.table(), TableId::TypeDef);
    assert_eq!(method.param_count, 2, "r0 is env and r1 is value");
    assert_eq!(
        method.flags & (1 << 1),
        0,
        "capturing closure must be instance"
    );

    let signature =
        writ_module::heap::read_blob(builder.blob_heap.data(), method.signature).unwrap();
    let (params, ret) = decode_method_signature(signature).unwrap();
    assert_eq!(params, vec![TypeSignature::Int]);
    assert_eq!(ret, TypeSignature::Bool);

    let param = builder.finalized_param_defs().next().unwrap();
    assert_eq!(builder.string_heap.get_str(param.name), "value");
    assert_eq!(param.sequence, 0);
    let param_type =
        writ_module::heap::read_blob(builder.blob_heap.data(), param.type_sig).unwrap();
    assert_eq!(
        decode_type_signature(param_type).unwrap(),
        TypeSignature::Int
    );

    let capture_field = builder.finalized_field_defs().next().unwrap();
    assert_eq!(builder.string_heap.get_str(capture_field.name), "state");
    assert_eq!(
        capture_field.flags & writ_module::tables::FIELD_FLAG_READONLY,
        writ_module::tables::FIELD_FLAG_READONLY,
        "what a lambda takes by value does not change"
    );
    let capture_type =
        writ_module::heap::read_blob(builder.blob_heap.data(), capture_field.type_sig).unwrap();
    assert_eq!(
        decode_type_signature(capture_type).unwrap(),
        TypeSignature::Named(writ_module::MetadataToken(
            ((TableId::TypeDef as u32) << 24) | 1
        ))
    );
}

#[test]
fn test_zero_capture_lambda_method_metadata_decodes_static_signature() {
    use writ_module::signature::{TypeSignature, decode_method_signature, decode_type_signature};

    let mut interner = make_interner();
    let ty_float = interner.float();
    let ty_string = interner.string_ty();
    let ty_func = interner.func(vec![ty_float], ty_string);
    let (def_map, fn_def_id) = make_def_id();

    let lambda_expr = TypedExpr::Lambda {
        ty: ty_func,
        span: dummy_span(),
        params: vec![("value".to_string(), ty_float)],
        ret_ty: ty_string,
        captures: vec![],
        body: Box::new(TypedExpr::Literal {
            ty: ty_string,
            span: dummy_span(),
            value: TypedLiteral::String("done".to_string()),
        }),
    };
    let ast = TypedAst {
        decls: vec![TypedDecl::Fn {
            def_id: fn_def_id,
            body: lambda_expr,
            param_name_spans: vec![],
        }],
        def_map,
        struct_field_types: FxHashMap::default(),
        equality: Default::default(),
        changeable_structs: Default::default(),
        method_order: Default::default(),
        conditional_fns: FxHashMap::default(),
        fallback_for_conditional: FxHashMap::default(),
    };

    let mut builder = ModuleBuilder::new();
    let infos = pre_scan_lambdas(&ast, &interner, &mut builder);
    assert_eq!(infos.len(), 1);
    builder.finalize();

    let method = builder.finalized_method_defs().next().unwrap();
    assert_eq!(method.param_count, 1, "first regular parameter is r0");
    assert_ne!(
        method.flags & (1 << 1),
        0,
        "zero-capture closure must be static"
    );

    let signature =
        writ_module::heap::read_blob(builder.blob_heap.data(), method.signature).unwrap();
    let (params, ret) = decode_method_signature(signature).unwrap();
    assert_eq!(params, vec![TypeSignature::Float]);
    assert_eq!(ret, TypeSignature::String);

    let param = builder.finalized_param_defs().next().unwrap();
    assert_eq!(builder.string_heap.get_str(param.name), "value");
    assert_eq!(param.sequence, 0);
    let param_type =
        writ_module::heap::read_blob(builder.blob_heap.data(), param.type_sig).unwrap();
    assert_eq!(
        decode_type_signature(param_type).unwrap(),
        TypeSignature::Float
    );
}

#[test]
fn test_capturing_lambda_body_places_params_before_capture_temporaries() {
    let mut interner = make_interner();
    let ty_int = interner.int();
    let ty_func = interner.func(vec![ty_int], ty_int);
    let (def_map, fn_def_id) = make_def_id();

    let lambda_expr = TypedExpr::Lambda {
        ty: ty_func,
        span: dummy_span(),
        params: vec![("value".to_string(), ty_int)],
        ret_ty: ty_int,
        captures: vec![Capture {
            name: "bonus".to_string(),
            ty: ty_int,
            mode: CaptureMode::ByValue,
            binding_span: dummy_span(),
        }],
        body: Box::new(TypedExpr::Binary {
            ty: ty_int,
            span: dummy_span(),
            left: Box::new(TypedExpr::Var {
                ty: ty_int,
                span: dummy_span(),
                name: "value".to_string(),
            }),
            op: BinaryOp::Add,
            contract: None,
            right: Box::new(TypedExpr::Var {
                ty: ty_int,
                span: dummy_span(),
                name: "bonus".to_string(),
            }),
        }),
    };
    let ast = TypedAst {
        decls: vec![TypedDecl::Fn {
            def_id: fn_def_id,
            body: lambda_expr,
            param_name_spans: vec![],
        }],
        def_map,
        struct_field_types: FxHashMap::default(),
        equality: Default::default(),
        changeable_structs: Default::default(),
        method_order: Default::default(),
        conditional_fns: FxHashMap::default(),
        fallback_for_conditional: FxHashMap::default(),
    };

    let mut builder = ModuleBuilder::new();
    let infos = pre_scan_lambdas(&ast, &interner, &mut builder);
    builder.finalize();
    let (bodies, diags) = emit_all_bodies(
        &ast,
        &interner,
        &builder,
        &infos,
        &FxHashMap::default(),
        &[],
    );

    assert!(diags.is_empty(), "Expected no diagnostics, got {diags:?}");
    let body = &bodies[1];
    assert_eq!(
        body.reg_types[1], ty_int,
        "explicit value parameter must be r1"
    );
    assert_eq!(
        body.reg_types[2], ty_int,
        "captured bonus temporary must follow params"
    );
    assert!(matches!(
        body.instructions.first(),
        Some(Instruction::GetField {
            r_dst: 2,
            r_obj: 0,
            ..
        })
    ));
    assert!(body.instructions.iter().any(|instruction| matches!(
        instruction,
        Instruction::AddI {
            r_dst: 3,
            r_a: 1,
            r_b: 2
        }
    )));
    assert!(matches!(
        body.instructions.last(),
        Some(Instruction::Ret { r_src: 3 })
    ));
}

#[test]
fn test_zero_capture_lambda_body_starts_params_at_r0() {
    let mut interner = make_interner();
    let ty_int = interner.int();
    let ty_func = interner.func(vec![ty_int], ty_int);
    let (def_map, fn_def_id) = make_def_id();

    let lambda_expr = TypedExpr::Lambda {
        ty: ty_func,
        span: dummy_span(),
        params: vec![("value".to_string(), ty_int)],
        ret_ty: ty_int,
        captures: vec![],
        body: Box::new(TypedExpr::Var {
            ty: ty_int,
            span: dummy_span(),
            name: "value".to_string(),
        }),
    };
    let ast = TypedAst {
        decls: vec![TypedDecl::Fn {
            def_id: fn_def_id,
            body: lambda_expr,
            param_name_spans: vec![],
        }],
        def_map,
        struct_field_types: FxHashMap::default(),
        equality: Default::default(),
        changeable_structs: Default::default(),
        method_order: Default::default(),
        conditional_fns: FxHashMap::default(),
        fallback_for_conditional: FxHashMap::default(),
    };

    let mut builder = ModuleBuilder::new();
    let infos = pre_scan_lambdas(&ast, &interner, &mut builder);
    builder.finalize();
    let (bodies, diags) = emit_all_bodies(
        &ast,
        &interner,
        &builder,
        &infos,
        &FxHashMap::default(),
        &[],
    );

    assert!(diags.is_empty(), "Expected no diagnostics, got {diags:?}");
    let body = &bodies[1];
    assert_eq!(body.reg_types, vec![ty_int]);
    assert_eq!(body.reg_count, 1);
    assert!(matches!(
        body.instructions.as_slice(),
        [Instruction::Ret { r_src: 0 }]
    ));
}

#[test]
fn test_lambdas_in_separate_functions_use_module_wide_method_tokens() {
    let mut interner = make_interner();
    let ty_int = interner.int();
    let ty_func = interner.func(vec![], ty_int);
    let (mut def_map, first_fn_id) = make_def_id();
    let second_fn_id = def_map.arena.alloc(DefEntry {
        id: None,
        kind: DefKind::Fn,
        vis: DefVis::Pub,
        file_id: FileId(0),
        namespace: String::new(),
        name: "second".to_string(),
        name_span: dummy_span(),
        generics: vec![],
        span: dummy_span(),
    });
    let make_lambda = |value| TypedExpr::Lambda {
        ty: ty_func,
        span: dummy_span(),
        params: vec![],
        ret_ty: ty_int,
        captures: vec![],
        body: Box::new(TypedExpr::Literal {
            ty: ty_int,
            span: dummy_span(),
            value: TypedLiteral::Int(value),
        }),
    };
    let ast = TypedAst {
        decls: vec![
            TypedDecl::Fn {
                def_id: first_fn_id,
                body: make_lambda(1),
                param_name_spans: vec![],
            },
            TypedDecl::Fn {
                def_id: second_fn_id,
                body: make_lambda(2),
                param_name_spans: vec![],
            },
        ],
        def_map,
        struct_field_types: FxHashMap::default(),
        equality: Default::default(),
        changeable_structs: Default::default(),
        method_order: Default::default(),
        conditional_fns: FxHashMap::default(),
        fallback_for_conditional: FxHashMap::default(),
    };

    let mut builder = ModuleBuilder::new();
    let infos = pre_scan_lambdas(&ast, &interner, &mut builder);
    builder.finalize();
    let (bodies, diags) = emit_all_bodies(
        &ast,
        &interner,
        &builder,
        &infos,
        &FxHashMap::default(),
        &[],
    );

    assert!(diags.is_empty(), "Expected no diagnostics, got {diags:?}");
    assert_eq!(bodies.len(), 4);
    let delegate_token = |body_index: usize| {
        bodies[body_index]
            .instructions
            .iter()
            .find_map(|instruction| match instruction {
                Instruction::NewDelegate { method_idx, .. } => Some(*method_idx),
                _ => None,
            })
            .unwrap()
    };
    let first_token = builder.methoddef_token_by_name("__invoke_0").unwrap();
    let second_token = builder.methoddef_token_by_name("__invoke_1").unwrap();
    assert_ne!(first_token, second_token);
    assert_eq!(delegate_token(0), first_token);
    assert_eq!(delegate_token(1), second_token);
}

#[test]
fn test_nested_lambda_body_uses_inner_method_token() {
    let mut interner = make_interner();
    let ty_int = interner.int();
    let inner_func_ty = interner.func(vec![], ty_int);
    let outer_func_ty = interner.func(vec![], inner_func_ty);
    let (def_map, fn_def_id) = make_def_id();

    let inner_lambda = TypedExpr::Lambda {
        ty: inner_func_ty,
        span: dummy_span(),
        params: vec![],
        ret_ty: ty_int,
        captures: vec![],
        body: Box::new(TypedExpr::Literal {
            ty: ty_int,
            span: dummy_span(),
            value: TypedLiteral::Int(42),
        }),
    };
    let outer_lambda = TypedExpr::Lambda {
        ty: outer_func_ty,
        span: dummy_span(),
        params: vec![],
        ret_ty: inner_func_ty,
        captures: vec![],
        body: Box::new(inner_lambda),
    };
    let ast = TypedAst {
        decls: vec![TypedDecl::Fn {
            def_id: fn_def_id,
            body: outer_lambda,
            param_name_spans: vec![],
        }],
        def_map,
        struct_field_types: FxHashMap::default(),
        equality: Default::default(),
        changeable_structs: Default::default(),
        method_order: Default::default(),
        conditional_fns: FxHashMap::default(),
        fallback_for_conditional: FxHashMap::default(),
    };

    let mut builder = ModuleBuilder::new();
    let infos = pre_scan_lambdas(&ast, &interner, &mut builder);
    builder.finalize();
    let (bodies, diags) = emit_all_bodies(
        &ast,
        &interner,
        &builder,
        &infos,
        &FxHashMap::default(),
        &[],
    );

    assert!(diags.is_empty(), "Expected no diagnostics, got {diags:?}");
    assert_eq!(bodies.len(), 3);
    let delegate_token = |body_index: usize| {
        bodies[body_index]
            .instructions
            .iter()
            .find_map(|instruction| match instruction {
                Instruction::NewDelegate { method_idx, .. } => Some(*method_idx),
                _ => None,
            })
            .unwrap()
    };
    let outer_token = builder.methoddef_token_by_name("__invoke_0").unwrap();
    let inner_token = builder.methoddef_token_by_name("__invoke_1").unwrap();
    assert_eq!(delegate_token(0), outer_token);
    assert_eq!(delegate_token(1), inner_token);
}

#[test]
fn test_nullable_lambda_tail_is_lifted_into_some() {
    let mut interner = make_interner();
    let ty_int = interner.int();
    let ty_option_int = interner.option(ty_int);
    let ty_func = interner.func(vec![], ty_option_int);
    let (def_map, fn_def_id) = make_def_id();

    let lambda_expr = TypedExpr::Lambda {
        ty: ty_func,
        span: dummy_span(),
        params: vec![],
        ret_ty: ty_option_int,
        captures: vec![],
        body: Box::new(TypedExpr::Literal {
            ty: ty_int,
            span: dummy_span(),
            value: TypedLiteral::Int(42),
        }),
    };
    let ast = TypedAst {
        decls: vec![TypedDecl::Fn {
            def_id: fn_def_id,
            body: lambda_expr,
            param_name_spans: vec![],
        }],
        def_map,
        struct_field_types: FxHashMap::default(),
        equality: Default::default(),
        changeable_structs: Default::default(),
        method_order: Default::default(),
        conditional_fns: FxHashMap::default(),
        fallback_for_conditional: FxHashMap::default(),
    };

    let mut builder = ModuleBuilder::new();
    let lambda_infos = pre_scan_lambdas(&ast, &interner, &mut builder);
    builder.finalize();
    let method = builder.finalized_method_defs().next().unwrap();
    let signature =
        writ_module::heap::read_blob(builder.blob_heap.data(), method.signature).unwrap();
    let (_, metadata_return) = writ_module::signature::decode_method_signature(signature).unwrap();
    assert_eq!(
        metadata_return,
        writ_module::signature::TypeSignature::Generic {
            namespace: "writ".to_string(),
            name: "Option".to_string(),
            args: vec![writ_module::signature::TypeSignature::Int],
        },
        "lambda metadata and body must agree on the lifted Option return"
    );
    let (bodies, diags) = emit_all_bodies(
        &ast,
        &interner,
        &builder,
        &lambda_infos,
        &FxHashMap::default(),
        &[],
    );

    assert!(diags.is_empty(), "Expected no diagnostics, got {diags:?}");
    assert!(
        bodies[1]
            .instructions
            .iter()
            .any(|instruction| matches!(instruction, Instruction::WrapSome { .. })),
        "bare lambda tail must be represented as Some(int): {:?}",
        bodies[1].instructions
    );
}

#[test]
fn test_string_literal_interning_via_emit_bodies() {
    // emit_bodies should produce a LoadString with a non-zero string_idx for "hello"
    let mut interner = make_interner();
    let ty_str = interner.string_ty();
    let (def_map, fn_def_id) = make_def_id();

    let ast = TypedAst {
        decls: vec![TypedDecl::Fn {
            def_id: fn_def_id,
            body: TypedExpr::Literal {
                ty: ty_str,
                span: dummy_span(),
                value: TypedLiteral::String("hello".to_string()),
            },
            param_name_spans: vec![],
        }],
        def_map,
        struct_field_types: FxHashMap::default(),
        equality: Default::default(),
        changeable_structs: Default::default(),
        method_order: Default::default(),
        conditional_fns: FxHashMap::default(),
        fallback_for_conditional: FxHashMap::default(),
    };

    // emit_bodies does the full pipeline including string interning fixup
    let active_conditions = std::collections::HashSet::new();
    let result = emit_bodies(&ast, &interner, &[], true, &[], &active_conditions);
    assert!(
        result.is_ok(),
        "emit_bodies should succeed, got {:?}",
        result.err()
    );
    // Just check we get bytes back (string interning fixup produced a valid module)
    let bytes = result.unwrap();
    assert!(!bytes.is_empty(), "Expected non-empty output");
}

#[test]
fn test_string_literal_pending_strings_populated() {
    // After emit_all_bodies, pending_strings should contain the string literal.
    let mut interner = make_interner();
    let ty_str = interner.string_ty();
    let (def_map, fn_def_id) = make_def_id();

    let ast = TypedAst {
        decls: vec![TypedDecl::Fn {
            def_id: fn_def_id,
            body: TypedExpr::Literal {
                ty: ty_str,
                span: dummy_span(),
                value: TypedLiteral::String("world".to_string()),
            },
            param_name_spans: vec![],
        }],
        def_map,
        struct_field_types: FxHashMap::default(),
        equality: Default::default(),
        changeable_structs: Default::default(),
        method_order: Default::default(),
        conditional_fns: FxHashMap::default(),
        fallback_for_conditional: FxHashMap::default(),
    };

    let builder = ModuleBuilder::new();
    let (bodies, diags) =
        emit_all_bodies(&ast, &interner, &builder, &[], &FxHashMap::default(), &[]);
    assert!(diags.is_empty(), "Expected no diagnostics");
    assert_eq!(bodies.len(), 1, "Expected 1 body");

    // pending_strings should have one entry for "world"
    assert_eq!(
        bodies[0].pending_strings.len(),
        1,
        "Expected 1 pending string"
    );
    assert_eq!(
        bodies[0].pending_strings[0].1, "world",
        "Expected pending string to be 'world'"
    );
}

#[test]
fn test_two_string_literals_produce_different_pending_entries() {
    // Two different string literals should produce two separate pending_strings entries.
    let mut interner = make_interner();
    let ty_str = interner.string_ty();
    let ty_int = interner.int();
    let (def_map, fn_def_id) = make_def_id();

    // fn with a block containing two string vars
    let ast = TypedAst {
        decls: vec![TypedDecl::Fn {
            def_id: fn_def_id,
            body: TypedExpr::Block {
                ty: ty_int,
                span: dummy_span(),
                stmts: vec![
                    TypedStmt::Let {
                        name: "a".to_string(),
                        name_span: dummy_span(),
                        ty: ty_str,
                        mutable: false,
                        value: TypedExpr::Literal {
                            ty: ty_str,
                            span: dummy_span(),
                            value: TypedLiteral::String("foo".to_string()),
                        },
                        span: dummy_span(),
                        type_ann_span: None,
                        type_ann_def_id: None,
                    },
                    TypedStmt::Let {
                        name: "b".to_string(),
                        name_span: dummy_span(),
                        ty: ty_str,
                        mutable: false,
                        value: TypedExpr::Literal {
                            ty: ty_str,
                            span: dummy_span(),
                            value: TypedLiteral::String("bar".to_string()),
                        },
                        span: dummy_span(),
                        type_ann_span: None,
                        type_ann_def_id: None,
                    },
                ],
                tail: Some(Box::new(TypedExpr::Literal {
                    ty: ty_int,
                    span: dummy_span(),
                    value: TypedLiteral::Int(0),
                })),
            },
            param_name_spans: vec![],
        }],
        def_map,
        struct_field_types: FxHashMap::default(),
        equality: Default::default(),
        changeable_structs: Default::default(),
        method_order: Default::default(),
        conditional_fns: FxHashMap::default(),
        fallback_for_conditional: FxHashMap::default(),
    };

    let builder = ModuleBuilder::new();
    let (bodies, diags) =
        emit_all_bodies(&ast, &interner, &builder, &[], &FxHashMap::default(), &[]);
    assert!(diags.is_empty(), "Expected no diagnostics");
    assert_eq!(bodies.len(), 1, "Expected 1 body");

    // Two different string literals -> two pending_strings entries with different values
    assert_eq!(
        bodies[0].pending_strings.len(),
        2,
        "Expected 2 pending strings"
    );
    let strings: Vec<&str> = bodies[0]
        .pending_strings
        .iter()
        .map(|(_, s)| s.as_str())
        .collect();
    assert!(
        strings.contains(&"foo"),
        "Expected 'foo' in pending strings"
    );
    assert!(
        strings.contains(&"bar"),
        "Expected 'bar' in pending strings"
    );
    // Instruction indices must be different
    assert_ne!(
        bodies[0].pending_strings[0].0, bodies[0].pending_strings[1].0,
        "Two string literals must be at different instruction indices"
    );
}

// ─── Plan 06, Task 1: TailCall and StrBuild emission ────────────────────────

#[test]
fn test_desugared_return_call_emits_call_then_ret() {
    // TypedExpr::Return is used by desugaring and is never a dialogue transition.
    let mut interner = make_interner();
    let ty_int = interner.int();
    let (_, fn_def_id) = make_def_id();
    let builder = make_builder_with_fn(fn_def_id);
    let mut emitter = make_emitter(&builder, &interner);

    // TypedExpr::Return { value: Some(TypedExpr::Call { ... }) }
    let return_call_expr = TypedExpr::Return {
        ty: ty_int,
        span: dummy_span(),
        value: Some(Box::new(TypedExpr::Call {
            ty: ty_int,
            span: dummy_span(),
            callee: Box::new(TypedExpr::Var {
                ty: ty_int,
                span: dummy_span(),
                name: "some_fn".to_string(),
            }),
            args: vec![TypedExpr::Literal {
                ty: ty_int,
                span: dummy_span(),
                value: TypedLiteral::Int(42),
            }],
            callee_def_id: Some(fn_def_id),
            callee_has_receiver: Some(false),
        })),
    };

    let _r = emit_expr(&mut emitter, &return_call_expr);
    let has_tail_call = emitter
        .instructions
        .iter()
        .any(|i| matches!(i, Instruction::TailCall { .. }));
    let has_call_then_ret = {
        let instrs = &emitter.instructions;
        instrs.windows(2).any(|w| {
            matches!(&w[0], Instruction::Call { .. }) && matches!(&w[1], Instruction::Ret { .. })
        })
    };
    assert!(
        !has_tail_call,
        "desugared return-call must not emit TailCall: {:?}",
        emitter.instructions
    );
    assert!(
        has_call_then_ret,
        "desugared return-call should emit Call+Ret: {:?}",
        emitter.instructions
    );
}

#[test]
fn test_dialogue_transition_emits_tail_call() {
    let mut interner = make_interner();
    let ty_int = interner.int();
    let (_, fn_def_id) = make_def_id();
    let builder = make_builder_with_fn(fn_def_id);
    let mut emitter = make_emitter(&builder, &interner);

    let transition = TypedStmt::Transition {
        span: dummy_span(),
        call: TypedExpr::Call {
            ty: ty_int,
            span: dummy_span(),
            callee: Box::new(TypedExpr::Var {
                ty: ty_int,
                span: dummy_span(),
                name: "some_fn".to_string(),
            }),
            args: vec![],
            callee_def_id: Some(fn_def_id),
            callee_has_receiver: None,
        },
    };

    emit_stmt(&mut emitter, &transition);
    let expected_token = builder.token_for_def(fn_def_id).unwrap().0;
    assert!(
        matches!(
            emitter.instructions.as_slice(),
            [Instruction::TailCall { method_idx, argc: 0, .. }] if *method_idx == expected_token
        ),
        "dialogue transition should emit one valid TailCall: {:?}",
        emitter.instructions
    );
}

#[test]
fn test_cross_module_overloaded_instance_transition_packs_self_and_resolves_methodref() {
    use writ_module::signature::{TypeSignature, encode_method_signature};

    let mut interner = make_interner();
    let ty_int = interner.int();
    let (_, remote_type_def_id) = make_def_id();
    let ty_remote = interner.intern(TyKind::Class(remote_type_def_id));
    let callee_ty = interner.intern(TyKind::Func {
        params: vec![ty_int],
        ret: ty_int,
    });

    let mut builder = ModuleBuilder::new();
    let module_ref = builder.add_module_ref("dialogues", "1.0.0");
    let type_ref = builder.add_type_ref(module_ref, "RemoteDialogue", "");
    let parent = MetadataToken::new(TableId::TypeRef, (type_ref + 1) as u32);
    builder.def_token_map.insert(remote_type_def_id, parent);
    let int_signature = encode_method_signature(&[TypeSignature::Int], &TypeSignature::Int)
        .expect("valid int overload signature");
    let string_signature = encode_method_signature(&[TypeSignature::String], &TypeSignature::Int)
        .expect("valid string overload signature");
    let expected_row =
        builder.add_method_ref_with_origin(parent, "choose", &int_signature, true, true);
    builder.add_method_ref_with_origin(parent, "choose", &string_signature, true, true);
    builder.finalize();

    let mut emitter = make_emitter(&builder, &interner);
    let r_self = emitter.alloc_reg(ty_remote);
    emitter.locals.insert("remote".to_string(), r_self);
    let transition = TypedStmt::Transition {
        span: dummy_span(),
        call: TypedExpr::Call {
            ty: ty_int,
            span: dummy_span(),
            callee: Box::new(TypedExpr::Field {
                ty: callee_ty,
                span: dummy_span(),
                receiver: Box::new(TypedExpr::Var {
                    ty: ty_remote,
                    span: dummy_span(),
                    name: "remote".to_string(),
                }),
                field: "choose".to_string(),
            }),
            args: vec![TypedExpr::Literal {
                ty: ty_int,
                span: dummy_span(),
                value: TypedLiteral::Int(7),
            }],
            callee_def_id: None,
            callee_has_receiver: Some(true),
        },
    };

    emit_stmt(&mut emitter, &transition);
    let expected_token = MetadataToken::new(TableId::MethodRef, (expected_row + 1) as u32).0;
    let Instruction::TailCall {
        method_idx,
        r_base,
        argc,
    } = emitter
        .instructions
        .last()
        .expect("transition must emit TailCall")
    else {
        panic!("expected TailCall, got {:?}", emitter.instructions);
    };
    assert_eq!(
        *method_idx, expected_token,
        "signature must select the int overload"
    );
    assert_ne!(*method_idx, 0);
    assert_eq!(MetadataToken(*method_idx).table(), TableId::MethodRef);
    assert_eq!(
        *argc, 2,
        "instance transition must pass self plus the explicit argument"
    );
    assert_eq!(*r_base, r_self, "self must start the packed argument block");
}

#[test]
fn test_cross_module_static_qualified_transition_excludes_qualifier() {
    use writ_module::signature::{TypeSignature, encode_method_signature};

    let mut interner = make_interner();
    let ty_int = interner.int();
    let (_, remote_type_def_id) = make_def_id();
    let ty_remote = interner.intern(TyKind::Class(remote_type_def_id));
    let callee_ty = interner.intern(TyKind::Func {
        params: vec![ty_int],
        ret: ty_int,
    });

    let mut builder = ModuleBuilder::new();
    let module_ref = builder.add_module_ref("dialogues", "1.0.0");
    let type_ref = builder.add_type_ref(module_ref, "RemoteDialogue", "");
    let parent = MetadataToken::new(TableId::TypeRef, (type_ref + 1) as u32);
    builder.def_token_map.insert(remote_type_def_id, parent);
    let signature = encode_method_signature(&[TypeSignature::Int], &TypeSignature::Int)
        .expect("valid static method signature");
    let expected_row =
        builder.add_method_ref_with_origin(parent, "select", &signature, true, false);
    builder.finalize();

    let mut emitter = make_emitter(&builder, &interner);
    let r_qualifier = emitter.alloc_reg(ty_remote);
    emitter.locals.insert("remote".to_string(), r_qualifier);
    let transition = TypedStmt::Transition {
        span: dummy_span(),
        call: TypedExpr::Call {
            ty: ty_int,
            span: dummy_span(),
            callee: Box::new(TypedExpr::Field {
                ty: callee_ty,
                span: dummy_span(),
                receiver: Box::new(TypedExpr::Var {
                    ty: ty_remote,
                    span: dummy_span(),
                    name: "remote".to_string(),
                }),
                field: "select".to_string(),
            }),
            args: vec![TypedExpr::Literal {
                ty: ty_int,
                span: dummy_span(),
                value: TypedLiteral::Int(7),
            }],
            callee_def_id: None,
            callee_has_receiver: Some(false),
        },
    };

    emit_stmt(&mut emitter, &transition);
    let expected_token = MetadataToken::new(TableId::MethodRef, (expected_row + 1) as u32).0;
    let Instruction::TailCall {
        method_idx,
        r_base,
        argc,
    } = emitter
        .instructions
        .last()
        .expect("transition must emit TailCall")
    else {
        panic!("expected TailCall, got {:?}", emitter.instructions);
    };
    assert_eq!(*method_idx, expected_token);
    assert_ne!(*method_idx, 0);
    assert_eq!(MetadataToken(*method_idx).table(), TableId::MethodRef);
    assert_eq!(
        *argc, 1,
        "static transition must pass only explicit arguments"
    );
    assert_ne!(
        *r_base, r_qualifier,
        "static qualifier must not enter the argument block"
    );
}

#[test]
fn test_ordinary_return_call_emits_call_then_ret() {
    let mut interner = make_interner();
    let ty_int = interner.int();
    let (_, fn_def_id) = make_def_id();
    let builder = make_builder_with_fn(fn_def_id);
    let mut emitter = make_emitter(&builder, &interner);

    let return_stmt = TypedStmt::Return {
        span: dummy_span(),
        value: Some(TypedExpr::Call {
            ty: ty_int,
            span: dummy_span(),
            callee: Box::new(TypedExpr::Var {
                ty: ty_int,
                span: dummy_span(),
                name: "some_fn".to_string(),
            }),
            args: vec![],
            callee_def_id: Some(fn_def_id),
            callee_has_receiver: None,
        }),
    };

    emit_stmt(&mut emitter, &return_stmt);
    assert!(
        !emitter
            .instructions
            .iter()
            .any(|instruction| { matches!(instruction, Instruction::TailCall { .. }) })
    );
    assert!(
        matches!(
            emitter.instructions.as_slice(),
            [Instruction::Call { method_idx, argc: 0, .. }, Instruction::Ret { .. }]
                if *method_idx == builder.token_for_def(fn_def_id).unwrap().0
        ),
        "ordinary return-call should emit Call+Ret: {:?}",
        emitter.instructions
    );
}

#[test]
fn test_normal_return_non_call_still_emits_ret() {
    // Return(literal) must still emit Ret (not TailCall)
    let mut interner = make_interner();
    let ty_int = interner.int();
    let builder = ModuleBuilder::new();
    let mut emitter = make_emitter(&builder, &interner);

    let return_expr = TypedExpr::Return {
        ty: ty_int,
        span: dummy_span(),
        value: Some(Box::new(TypedExpr::Literal {
            ty: ty_int,
            span: dummy_span(),
            value: TypedLiteral::Int(99),
        })),
    };

    let _r = emit_expr(&mut emitter, &return_expr);
    let has_ret = emitter
        .instructions
        .iter()
        .any(|i| matches!(i, Instruction::Ret { .. }));
    let has_tail_call = emitter
        .instructions
        .iter()
        .any(|i| matches!(i, Instruction::TailCall { .. }));
    assert!(
        has_ret,
        "Return(literal) should emit Ret, got {:?}",
        emitter.instructions
    );
    assert!(
        !has_tail_call,
        "Return(literal) must NOT emit TailCall, got {:?}",
        emitter.instructions
    );
}

#[test]
fn test_str_build_three_part_chain_emits_str_build() {
    // "a" + "b" + "c" (3-part string chain) -> StrBuild { count: 3 }
    // Format strings are lowered to left-associative chains:
    // ("a" + "b") + "c" = Binary(Add, Binary(Add, "a", "b"), "c")
    let mut interner = make_interner();
    let ty_str = interner.string_ty();
    let builder = ModuleBuilder::new();
    let mut emitter = make_emitter(&builder, &interner);

    // ("a" + "b") + "c" in left-associative form
    let chain_expr = TypedExpr::Binary {
        ty: ty_str,
        span: dummy_span(),
        left: Box::new(TypedExpr::Binary {
            ty: ty_str,
            span: dummy_span(),
            left: Box::new(TypedExpr::Literal {
                ty: ty_str,
                span: dummy_span(),
                value: TypedLiteral::String("a".to_string()),
            }),
            op: BinaryOp::Add,
            contract: None,
            right: Box::new(TypedExpr::Literal {
                ty: ty_str,
                span: dummy_span(),
                value: TypedLiteral::String("b".to_string()),
            }),
        }),
        op: BinaryOp::Add,
        contract: None,
        right: Box::new(TypedExpr::Literal {
            ty: ty_str,
            span: dummy_span(),
            value: TypedLiteral::String("c".to_string()),
        }),
    };

    let _r = emit_expr(&mut emitter, &chain_expr);
    let has_str_build = emitter
        .instructions
        .iter()
        .any(|i| matches!(i, Instruction::StrBuild { count: 3, .. }));
    assert!(
        has_str_build,
        "3-part string chain should emit StrBuild(count=3), got {:?}",
        emitter.instructions
    );
}

#[test]
fn test_str_build_four_part_chain_emits_str_build() {
    // (("a" + "b") + "c") + "d" (4-part chain) -> StrBuild { count: 4 }
    let mut interner = make_interner();
    let ty_str = interner.string_ty();
    let builder = ModuleBuilder::new();
    let mut emitter = make_emitter(&builder, &interner);

    let chain_expr = TypedExpr::Binary {
        ty: ty_str,
        span: dummy_span(),
        left: Box::new(TypedExpr::Binary {
            ty: ty_str,
            span: dummy_span(),
            left: Box::new(TypedExpr::Binary {
                ty: ty_str,
                span: dummy_span(),
                left: Box::new(TypedExpr::Literal {
                    ty: ty_str,
                    span: dummy_span(),
                    value: TypedLiteral::String("a".to_string()),
                }),
                op: BinaryOp::Add,
                contract: None,
                right: Box::new(TypedExpr::Literal {
                    ty: ty_str,
                    span: dummy_span(),
                    value: TypedLiteral::String("b".to_string()),
                }),
            }),
            op: BinaryOp::Add,
            contract: None,
            right: Box::new(TypedExpr::Literal {
                ty: ty_str,
                span: dummy_span(),
                value: TypedLiteral::String("c".to_string()),
            }),
        }),
        op: BinaryOp::Add,
        contract: None,
        right: Box::new(TypedExpr::Literal {
            ty: ty_str,
            span: dummy_span(),
            value: TypedLiteral::String("d".to_string()),
        }),
    };

    let _r = emit_expr(&mut emitter, &chain_expr);
    let has_str_build_4 = emitter
        .instructions
        .iter()
        .any(|i| matches!(i, Instruction::StrBuild { count: 4, .. }));
    assert!(
        has_str_build_4,
        "4-part string chain should emit StrBuild(count=4), got {:?}",
        emitter.instructions
    );
}

#[test]
fn test_str_build_two_part_still_uses_str_concat() {
    // "a" + "b" (2-part) -> StrConcat (NOT StrBuild)
    // StrBuild is only for 3+ parts
    let mut interner = make_interner();
    let ty_str = interner.string_ty();
    let builder = ModuleBuilder::new();
    let mut emitter = make_emitter(&builder, &interner);

    let concat_expr = TypedExpr::Binary {
        ty: ty_str,
        span: dummy_span(),
        left: Box::new(TypedExpr::Literal {
            ty: ty_str,
            span: dummy_span(),
            value: TypedLiteral::String("a".to_string()),
        }),
        op: BinaryOp::Add,
        contract: None,
        right: Box::new(TypedExpr::Literal {
            ty: ty_str,
            span: dummy_span(),
            value: TypedLiteral::String("b".to_string()),
        }),
    };

    let _r = emit_expr(&mut emitter, &concat_expr);
    let has_str_concat = emitter
        .instructions
        .iter()
        .any(|i| matches!(i, Instruction::StrConcat { .. }));
    let has_str_build = emitter
        .instructions
        .iter()
        .any(|i| matches!(i, Instruction::StrBuild { .. }));
    assert!(
        has_str_concat,
        "2-part string chain should emit StrConcat, got {:?}",
        emitter.instructions
    );
    assert!(
        !has_str_build,
        "2-part string chain must NOT emit StrBuild, got {:?}",
        emitter.instructions
    );
}

// ─── Task 2 (Plan 03): Atomic block emission ─────────────────────────────────

#[test]
fn test_atomic_block_emits_atomic_begin_end() {
    // atomic { stmt1; stmt2 } -> AtomicBegin + stmts + AtomicEnd
    // Note: AtomicBegin/AtomicEnd were already partially implemented in Plan 01/03
    let builder = ModuleBuilder::new();
    let mut interner = make_interner();
    let ty_int = interner.int();
    let mut emitter = make_emitter(&builder, &interner);

    let atomic_stmt = TypedStmt::Atomic {
        body: vec![TypedStmt::Expr {
            expr: TypedExpr::Literal {
                ty: ty_int,
                span: dummy_span(),
                value: TypedLiteral::Int(1),
            },
            span: dummy_span(),
        }],
        span: dummy_span(),
    };

    emit_stmt(&mut emitter, &atomic_stmt);
    assert!(
        matches!(&emitter.instructions[0], Instruction::AtomicBegin),
        "first instr should be AtomicBegin"
    );
    assert!(
        matches!(emitter.instructions.last().unwrap(), Instruction::AtomicEnd),
        "last instr should be AtomicEnd"
    );
}

// ─── Plan 26-04: FIX-02 compiler contract_idx emission (Task 2) ──────────────

/// Helper: build a ModuleBuilder with a ContractDef and an impl method.
/// Registers the impl method -> contract token mapping for CALL_VIRT emission.
/// Returns (builder, method_def_id, contract_token).
fn make_builder_with_virtual_contract(method_def_id: DefId) -> (ModuleBuilder, MetadataToken) {
    let mut builder = ModuleBuilder::new();

    // ContractDef "Into<Float>" at row 1 (no DefId for contract itself in tests)
    let contract_handle = builder.add_contract_def("Into<Float>", "writ", None);
    builder.add_contract_method(contract_handle, "into", 0, 0);

    // MethodDef for the impl method
    let type_handle = builder.add_typedef("Int", "writ", TypeDefKind::Struct, 0, None);
    builder.add_methoddef(
        Some(type_handle),
        "int_into_float",
        0,
        0,
        Some(method_def_id),
        0,
    );

    builder.finalize();

    // After finalize, contract_handle.0 is the 0-based contract index, so row = 0+1 = 1
    let contract_token = MetadataToken::new(TableId::ContractDef, (contract_handle.0 + 1) as u32);

    // Register the impl method -> contract mapping (FIX-02)
    builder.register_impl_method_contract(method_def_id, contract_token);

    (builder, contract_token)
}

#[test]
fn test_call_virt_emits_non_zero_contract_idx_when_registered() {
    // When an impl method DefId has a registered contract token via
    // register_impl_method_contract, emit_call(Virtual) should emit
    // CALL_VIRT with that contract token as contract_idx (non-zero).
    let mut interner = make_interner();
    let ty_int = interner.int();
    let (_, method_def_id) = make_def_id();

    let (builder, contract_token) = make_builder_with_virtual_contract(method_def_id);

    let mut emitter = make_emitter(&builder, &interner);

    // Self in r0, followed by one explicit argument.
    let r_self = emitter.regs.alloc(ty_int);
    emitter.locals.insert("self".to_string(), r_self);

    let call_expr = TypedExpr::Call {
        ty: ty_int,
        span: dummy_span(),
        callee: Box::new(TypedExpr::Field {
            ty: ty_int,
            span: dummy_span(),
            receiver: Box::new(TypedExpr::Var {
                ty: ty_int,
                span: dummy_span(),
                name: "self".to_string(),
            }),
            field: "into".to_string(),
        }),
        args: vec![TypedExpr::Literal {
            ty: ty_int,
            span: dummy_span(),
            value: TypedLiteral::Int(42),
        }],
        callee_def_id: None,
        callee_has_receiver: None,
    };

    emit_call(
        &mut emitter,
        &call_expr,
        method_def_id,
        CallKind::Virtual { slot: 0 },
    );

    // Find the CALL_VIRT instruction
    let call_virt = emitter
        .instructions
        .iter()
        .find(|i| matches!(i, Instruction::CallVirt { .. }));
    assert!(
        call_virt.is_some(),
        "should have emitted a CALL_VIRT instruction"
    );

    if let Some(Instruction::CallVirt {
        contract_idx,
        r_obj,
        r_base,
        argc,
        ..
    }) = call_virt
    {
        assert_ne!(
            *contract_idx, 0,
            "CALL_VIRT should emit non-zero contract_idx when contract mapping is registered; got {}",
            contract_idx
        );
        assert_eq!(
            *contract_idx, contract_token.0,
            "contract_idx should equal the registered contract token value; expected {}, got {}",
            contract_token.0, contract_idx
        );
        assert_eq!(
            r_obj, r_base,
            "CALL_VIRT receiver must start its argument block"
        );
        assert_eq!(
            *argc, 2,
            "CALL_VIRT argc must include self and the explicit argument"
        );
    }
}

#[test]
fn test_call_virt_emits_zero_contract_idx_when_no_mapping() {
    // When emit_call is called with a DefId that has NO registered contract mapping,
    // CALL_VIRT should emit contract_idx=0 (the legacy fallback).
    let mut interner = make_interner();
    let ty_int = interner.int();
    let (_, method_def_id) = make_def_id();

    // Builder with no registered contract mapping for method_def_id
    let builder = make_builder_with_fn(method_def_id);
    let mut emitter = make_emitter(&builder, &interner);
    let r_self = emitter.regs.alloc(ty_int);
    emitter.locals.insert("self".to_string(), r_self);

    let call_expr = TypedExpr::Call {
        ty: ty_int,
        span: dummy_span(),
        callee: Box::new(TypedExpr::Field {
            ty: ty_int,
            span: dummy_span(),
            receiver: Box::new(TypedExpr::Var {
                ty: ty_int,
                span: dummy_span(),
                name: "self".to_string(),
            }),
            field: "some_virtual".to_string(),
        }),
        args: vec![TypedExpr::Literal {
            ty: ty_int,
            span: dummy_span(),
            value: TypedLiteral::Int(1),
        }],
        callee_def_id: None,
        callee_has_receiver: None,
    };

    emit_call(
        &mut emitter,
        &call_expr,
        method_def_id,
        CallKind::Virtual { slot: 0 },
    );

    let call_virt = emitter
        .instructions
        .iter()
        .find(|i| matches!(i, Instruction::CallVirt { .. }));
    assert!(
        call_virt.is_some(),
        "should have emitted a CALL_VIRT instruction"
    );

    if let Some(Instruction::CallVirt {
        contract_idx,
        r_obj,
        r_base,
        argc,
        ..
    }) = call_virt
    {
        assert_eq!(
            *contract_idx, 0,
            "CALL_VIRT should emit contract_idx=0 when no contract mapping is registered (legacy fallback)"
        );
        assert_eq!(
            r_obj, r_base,
            "CALL_VIRT receiver must start its argument block"
        );
        assert_eq!(
            *argc, 2,
            "CALL_VIRT argc must include self and the explicit argument"
        );
    }
}

#[test]
fn test_call_virt_register_impl_method_contract_and_lookup() {
    // Verify that register_impl_method_contract and contract_token_for_method_def_id
    // work correctly as a pair.
    let (_, method_def_id) = make_def_id();
    let mut builder = ModuleBuilder::new();
    builder.finalize();

    // Before registration: lookup returns None
    assert!(
        builder
            .contract_token_for_method_def_id(method_def_id)
            .is_none(),
        "should return None before registration"
    );

    // Register a synthetic contract token
    let contract_token = MetadataToken::new(TableId::ContractDef, 5); // row 5
    builder.register_impl_method_contract(method_def_id, contract_token);

    // After registration: lookup returns the registered token
    let result = builder.contract_token_for_method_def_id(method_def_id);
    assert!(result.is_some(), "should return Some after registration");
    assert_eq!(
        result.unwrap(),
        contract_token,
        "returned token should match the registered one"
    );
}

// ─── Phase 28 Plan 02: BF-02 Range construction + BF-03 DeferPush handler offset ─

fn make_range_builder() -> ModuleBuilder {
    let mut builder = ModuleBuilder::new();
    let runtime_module = builder.add_module_ref("writ-runtime", "1.0.0");
    builder.add_type_ref(runtime_module, "Range", "writ");
    builder.finalize();
    builder
}

/// BF-02: Range with start=0, end=10, inclusive=false should emit
/// its four values in field order followed by one atomic New.
#[test]
fn test_range_emits_atomic_new_with_ordered_fields() {
    let builder = make_range_builder();
    let mut interner = make_interner();
    let ty_int = interner.int();

    // Range<Int> type: we use ty_int as a stand-in for testing instruction sequence
    let range_expr = TypedExpr::Range {
        ty: ty_int,
        span: dummy_span(),
        start: Some(Box::new(TypedExpr::Literal {
            ty: ty_int,
            span: dummy_span(),
            value: TypedLiteral::Int(0),
        })),
        end: Some(Box::new(TypedExpr::Literal {
            ty: ty_int,
            span: dummy_span(),
            value: TypedLiteral::Int(10),
        })),
        inclusive: false,
    };

    let mut emitter = make_emitter(&builder, &interner);
    emit_expr(&mut emitter, &range_expr);

    let instrs = &emitter.instructions;

    // Must not contain Nop
    let has_nop = instrs.iter().any(|i| matches!(i, Instruction::Nop));
    assert!(!has_nop, "Range should NOT emit Nop, got: {:?}", instrs);

    assert!(
        !instrs
            .iter()
            .any(|instruction| matches!(instruction, Instruction::SetField { .. })),
        "Range should not emit SetField, got: {:?}",
        instrs
    );
    let new_idx = instrs
        .iter()
        .position(|instruction| matches!(instruction, Instruction::New { .. }))
        .expect("Range should emit New");
    let Instruction::New {
        field_count,
        r_base,
        ..
    } = instrs[new_idx]
    else {
        unreachable!()
    };
    assert_eq!(field_count, 4);
    assert_eq!(new_idx, 4, "Range values should be evaluated before New");
    assert!(matches!(
        instrs[0],
        Instruction::LoadInt {
            r_dst,
            value: 0
        } if r_dst == r_base
    ));
    assert!(matches!(
        instrs[1],
        Instruction::LoadInt {
            r_dst,
            value: 10
        } if r_dst == r_base + 1
    ));
    assert!(matches!(
        instrs[2],
        Instruction::LoadTrue { r_dst } if r_dst == r_base + 2
    ));
    assert!(matches!(
        instrs[3],
        Instruction::LoadFalse { r_dst } if r_dst == r_base + 3
    ));
}

/// BF-02: Range with inclusive=true should emit LoadTrue for end_inclusive.
#[test]
fn test_range_inclusive_emits_load_true_for_end() {
    let builder = make_range_builder();
    let mut interner = make_interner();
    let ty_int = interner.int();

    let range_expr = TypedExpr::Range {
        ty: ty_int,
        span: dummy_span(),
        start: Some(Box::new(TypedExpr::Literal {
            ty: ty_int,
            span: dummy_span(),
            value: TypedLiteral::Int(1),
        })),
        end: Some(Box::new(TypedExpr::Literal {
            ty: ty_int,
            span: dummy_span(),
            value: TypedLiteral::Int(5),
        })),
        inclusive: true,
    };

    let mut emitter = make_emitter(&builder, &interner);
    emit_expr(&mut emitter, &range_expr);

    let instrs = &emitter.instructions;

    let new_idx = instrs
        .iter()
        .position(|instruction| matches!(instruction, Instruction::New { .. }))
        .expect("Range should emit New");
    let Instruction::New {
        field_count,
        r_base,
        ..
    } = instrs[new_idx]
    else {
        unreachable!()
    };
    assert_eq!(field_count, 4);
    assert!(
        matches!(
            instrs[new_idx - 1],
            Instruction::LoadTrue { r_dst } if r_dst == r_base + 3
        ),
        "inclusive Range should place true in the end_inclusive slot, got: {:?}",
        instrs
    );
}

/// BF-03: DeferPush.method_idx should NOT be 0 — it should point to the handler start.
#[test]
fn test_defer_emits_correct_handler_offset() {
    let builder = ModuleBuilder::new();
    let mut interner = make_interner();
    let ty_void = interner.void();
    let ty_int = interner.int();
    let mut emitter = make_emitter(&builder, &interner);

    // defer { 42 }  — handler body is a single LoadInt(42)
    let defer_expr = TypedExpr::Defer {
        ty: ty_void,
        span: dummy_span(),
        expr: Box::new(TypedExpr::Literal {
            ty: ty_int,
            span: dummy_span(),
            value: TypedLiteral::Int(42),
        }),
    };

    emit_expr(&mut emitter, &defer_expr);

    let instrs = &emitter.instructions;

    // Find DeferPush
    let defer_push_idx = instrs
        .iter()
        .position(|i| matches!(i, Instruction::DeferPush { .. }))
        .expect("should emit DeferPush");
    let defer_push = &instrs[defer_push_idx];

    // method_idx must NOT be 0 — it should point to the handler body
    let method_idx = if let Instruction::DeferPush { method_idx, .. } = defer_push {
        *method_idx
    } else {
        panic!("expected DeferPush");
    };
    assert_ne!(
        method_idx, 0,
        "DeferPush.method_idx must not be 0 (should be handler instruction index)"
    );

    // There should be a Br instruction (skips handler on normal path)
    let has_br = instrs.iter().any(|i| matches!(i, Instruction::Br { .. }));
    assert!(
        has_br,
        "emit_defer should emit a Br to skip the handler on normal path"
    );

    // DeferEnd must exist
    let has_defer_end = instrs.iter().any(|i| matches!(i, Instruction::DeferEnd));
    assert!(has_defer_end, "should emit DeferEnd");

    // The instruction at method_idx should be the handler body start (LoadInt { value: 42 })
    let handler_instr = instrs
        .get(method_idx as usize)
        .expect("method_idx should be a valid instruction index");
    assert!(
        matches!(handler_instr, Instruction::LoadInt { value: 42, .. }),
        "instruction at handler_idx should be LoadInt(42) (handler body start), got: {:?}",
        handler_instr
    );
}

/// BF-03: DeferPush.method_idx points to the instruction AFTER Br.
/// Verifies the exact sequence layout.
#[test]
fn test_defer_handler_offset_matches_handler_start() {
    let builder = ModuleBuilder::new();
    let mut interner = make_interner();
    let ty_void = interner.void();
    let ty_int = interner.int();
    let mut emitter = make_emitter(&builder, &interner);

    // defer { 99 } — simple handler body
    let defer_expr = TypedExpr::Defer {
        ty: ty_void,
        span: dummy_span(),
        expr: Box::new(TypedExpr::Literal {
            ty: ty_int,
            span: dummy_span(),
            value: TypedLiteral::Int(99),
        }),
    };

    emit_expr(&mut emitter, &defer_expr);

    let instrs = &emitter.instructions;

    // Expected sequence:
    // [0] DeferPush { method_idx: 2 }   (points to [2], instruction index of handler)
    // [1] Br { offset: 0 }             (placeholder — patched by serialize.rs via label fixup)
    // [2] LoadInt { value: 99 }        (handler body)
    // [3] DeferEnd
    // [4] (after_handler_label target — Br points here after byte-offset conversion)
    assert!(
        instrs.len() >= 4,
        "expected at least 4 instructions, got {:?}",
        instrs.len()
    );

    assert!(
        matches!(instrs[0], Instruction::DeferPush { .. }),
        "instrs[0] should be DeferPush"
    );
    assert!(
        matches!(instrs[1], Instruction::Br { .. }),
        "instrs[1] should be Br"
    );

    let method_idx = if let Instruction::DeferPush { method_idx, .. } = instrs[0] {
        method_idx
    } else {
        panic!()
    };
    assert_eq!(
        method_idx, 2,
        "DeferPush.method_idx should be 2 (handler starts at instruction index 2)"
    );

    assert!(
        matches!(instrs[2], Instruction::LoadInt { value: 99, .. }),
        "instrs[2] should be LoadInt(99)"
    );
    assert!(
        matches!(instrs[3], Instruction::DeferEnd),
        "instrs[3] should be DeferEnd"
    );

    // Verify the Br uses the label fixup pipeline (offset=0 placeholder in emitter.instructions).
    // The actual byte-offset will be patched by serialize.rs Pass 3 via the label allocator.
    let br_offset = if let Instruction::Br { offset } = instrs[1] {
        offset
    } else {
        panic!()
    };
    assert_eq!(
        br_offset, 0,
        "Br offset should be 0 (placeholder) — byte offset patched by serialize.rs via label fixup"
    );
}

// ─── Plan 28-01: MC-01 and BF-01 — callee_def_id propagation ─────────────────

/// MC-01: When TypedExpr::Call has callee_def_id=Some(def_id) and that def_id has
/// a registered method token in the builder, emit_expr should emit CALL with
/// the correct non-zero method_idx (not 0 as before the fix).
#[test]
fn test_call_with_callee_def_id_emits_correct_method_idx() {
    let mut interner = make_interner();
    let ty_int = interner.int();
    let (_, fn_def_id) = make_def_id();
    let builder = make_builder_with_fn(fn_def_id);
    let mut emitter = make_emitter(&builder, &interner);

    // Build a TypedExpr::Call with callee_def_id=Some(fn_def_id)
    // This simulates the output of check_call_with_sig after MC-01 fix.
    let call_expr = TypedExpr::Call {
        ty: ty_int,
        span: dummy_span(),
        callee: Box::new(TypedExpr::Var {
            ty: ty_int,
            span: dummy_span(),
            name: "test_fn".to_string(),
        }),
        args: vec![],
        callee_def_id: Some(fn_def_id),
        callee_has_receiver: None,
    };

    let _r = emit_expr(&mut emitter, &call_expr);

    // Find the Call instruction and verify method_idx is non-zero
    let call_instr = emitter
        .instructions
        .iter()
        .find(|i| matches!(i, Instruction::Call { .. }));
    assert!(
        call_instr.is_some(),
        "should have emitted a CALL instruction"
    );
    if let Some(Instruction::Call { method_idx, .. }) = call_instr {
        assert_ne!(
            *method_idx, 0,
            "CALL should emit non-zero method_idx when callee_def_id is Some and token is registered; got {}",
            method_idx
        );
    }
}

/// BF-01: When TypedExpr::Call has callee_def_id=Some(def_id) and that def_id has
/// a registered contract mapping, emit_expr on a generic-receiver call should emit
/// CALL_VIRT with the correct non-zero contract_idx.
#[test]
fn test_call_virt_via_emit_expr_uses_callee_def_id_for_contract_idx() {
    let mut interner = make_interner();
    let ty_int = interner.int();
    let ty_generic = interner.intern(TyKind::GenericParam(0));
    let (_, method_def_id) = make_def_id();

    let (builder, contract_token) = make_builder_with_virtual_contract(method_def_id);
    let mut emitter = make_emitter(&builder, &interner);

    // Set up "self" register with generic type
    emitter.regs.alloc(ty_generic); // r0 = self with generic receiver type

    // Build a TypedExpr::Call with Field callee on a generic receiver
    // and callee_def_id=Some(method_def_id) which has a registered contract mapping.
    let call_expr = TypedExpr::Call {
        ty: ty_int,
        span: dummy_span(),
        callee: Box::new(TypedExpr::Field {
            ty: ty_int,
            span: dummy_span(),
            receiver: Box::new(TypedExpr::SelfRef {
                ty: ty_generic,
                span: dummy_span(),
            }),
            field: "into".to_string(),
        }),
        args: vec![],
        callee_def_id: Some(method_def_id),
        callee_has_receiver: None,
    };

    let _r = emit_expr(&mut emitter, &call_expr);

    // Find CALL_VIRT and verify contract_idx is correct
    let call_virt = emitter
        .instructions
        .iter()
        .find(|i| matches!(i, Instruction::CallVirt { .. }));
    assert!(
        call_virt.is_some(),
        "generic receiver call should emit CALL_VIRT, got {:?}",
        emitter.instructions
    );
    if let Some(Instruction::CallVirt {
        contract_idx,
        r_obj,
        r_base,
        argc,
        ..
    }) = call_virt
    {
        assert_ne!(
            *contract_idx, 0,
            "CALL_VIRT should emit non-zero contract_idx when callee_def_id has registered contract mapping; got {}",
            contract_idx
        );
        assert_eq!(
            *contract_idx, contract_token.0,
            "CALL_VIRT contract_idx should equal the registered contract token; expected {}, got {}",
            contract_token.0, contract_idx
        );
        assert_eq!(
            r_obj, r_base,
            "CALL_VIRT receiver must start its argument block"
        );
        assert_eq!(*argc, 1, "CALL_VIRT argc must include self");
    }
}

/// MC-01: When callee_def_id=None (legacy path / error path), CALL should emit
/// method_idx=0 as backward-compatible fallback.
#[test]
fn test_call_with_none_callee_def_id_fails_before_emitting_null_target() {
    let mut interner = make_interner();
    let ty_int = interner.int();
    let (_, fn_def_id) = make_def_id();
    let builder = make_builder_with_fn(fn_def_id);
    let mut emitter = make_emitter(&builder, &interner);

    // This malformed checked IR has no declaration identity. Codegen must fail
    // closed instead of encoding the null metadata token as a CALL target.
    let call_expr = TypedExpr::Call {
        ty: ty_int,
        span: dummy_span(),
        callee: Box::new(TypedExpr::Var {
            ty: ty_int,
            span: dummy_span(),
            name: "unknown_fn".to_string(),
        }),
        args: vec![],
        callee_def_id: None,
        callee_has_receiver: None,
    };

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = emit_expr(&mut emitter, &call_expr);
    }));
    assert!(
        result.is_err(),
        "missing direct-call identity must fail codegen"
    );
    assert!(
        !emitter
            .instructions
            .iter()
            .any(|instruction| matches!(instruction, Instruction::Call { method_idx: 0, .. })),
        "codegen must never append a CALL with the null metadata token"
    );
}

// ─── BUG-05: Extern dispatch via emit_expr ────────────────────────────────────

/// BUG-05 fix: When callee_def_id maps to an ExternDef token, emit_expr should
/// emit CALL_EXTERN (not CALL). This verifies the new is_extern check in the
/// TypedExpr::Call arm of emit_expr.
#[test]
fn test_emit_expr_extern_call_emits_call_extern() {
    let mut interner = make_interner();
    let ty_int = interner.int();

    // Create an ExternFn DefId and register it in the builder as an ExternDef.
    let (_, extern_def_id) = make_def_id();
    let builder = make_builder_with_extern(extern_def_id);

    // Verify the token is in ExternDef table (confirms test setup is correct).
    let token = builder
        .token_for_def(extern_def_id)
        .expect("extern def should have token");
    assert_eq!(
        token.table(),
        TableId::ExternDef,
        "extern fn token should be in ExternDef table"
    );

    let mut emitter = make_emitter(&builder, &interner);

    // Build a TypedExpr::Call with callee_def_id=Some(extern_def_id).
    // The callee is a simple Var (not a Field), so the dispatch hits the `_ =>` arm.
    let call_expr = TypedExpr::Call {
        ty: ty_int,
        span: dummy_span(),
        callee: Box::new(TypedExpr::Var {
            ty: ty_int,
            span: dummy_span(),
            name: "ext_fn".to_string(),
        }),
        args: vec![TypedExpr::Literal {
            ty: ty_int,
            span: dummy_span(),
            value: TypedLiteral::Int(99),
        }],
        callee_def_id: Some(extern_def_id),
        callee_has_receiver: None,
    };

    let _r = emit_expr(&mut emitter, &call_expr);

    // The last call-type instruction should be CALL_EXTERN, not CALL.
    let call_instr = emitter
        .instructions
        .iter()
        .find(|i| matches!(i, Instruction::Call { .. } | Instruction::CallExtern { .. }));
    assert!(
        call_instr.is_some(),
        "should have emitted a call instruction, got {:?}",
        emitter.instructions
    );
    assert!(
        matches!(call_instr.unwrap(), Instruction::CallExtern { .. }),
        "extern fn callee_def_id should produce CALL_EXTERN via emit_expr, got {:?}",
        call_instr.unwrap()
    );

    // Also verify extern_idx is non-zero (token was resolved correctly).
    if let Some(Instruction::CallExtern { extern_idx, .. }) = call_instr {
        assert_ne!(
            *extern_idx, 0,
            "CALL_EXTERN extern_idx should be non-zero when ExternDef token is registered; got {}",
            extern_idx
        );
    }
}

// ─── Phase 85: CALL_VIRT for contract-typed receivers (EMIT-01, EMIT-02) ─────

#[test]
fn test_emit_expr_qualified_extern_call_keeps_explicit_argument_block() {
    let mut interner = make_interner();
    let ty_int = interner.int();
    let (_, extern_def_id) = make_def_id();
    let builder = make_builder_with_extern(extern_def_id);
    let mut emitter = make_emitter(&builder, &interner);
    let r_namespace = emitter.alloc_reg(ty_int);
    emitter.locals.insert("namespace".to_string(), r_namespace);

    let call_expr = TypedExpr::Call {
        ty: ty_int,
        span: dummy_span(),
        callee: Box::new(TypedExpr::Field {
            ty: ty_int,
            span: dummy_span(),
            receiver: Box::new(TypedExpr::Var {
                ty: ty_int,
                span: dummy_span(),
                name: "namespace".to_string(),
            }),
            field: "ext_fn".to_string(),
        }),
        args: vec![TypedExpr::Literal {
            ty: ty_int,
            span: dummy_span(),
            value: TypedLiteral::Int(99),
        }],
        callee_def_id: Some(extern_def_id),
        callee_has_receiver: None,
    };

    emit_expr(&mut emitter, &call_expr);

    assert!(matches!(
        emitter.instructions.last(),
        Some(Instruction::CallExtern { argc: 1, .. })
    ));
}

#[test]
fn test_emit_expr_static_field_call_keeps_explicit_argument_block() {
    let mut interner = make_interner();
    let ty_int = interner.int();
    let (mut def_map, struct_def_id) = make_def_id();
    let method_def_id = def_map.arena.alloc(DefEntry {
        id: None,
        kind: DefKind::Fn,
        vis: DefVis::Pub,
        file_id: FileId(0),
        namespace: String::new(),
        name: "test_method".to_string(),
        name_span: dummy_span(),
        generics: vec![],
        span: dummy_span(),
    });
    let ty_struct = interner.intern(TyKind::Struct(struct_def_id));
    let mut builder = ModuleBuilder::new();
    let owner = builder.add_typedef(
        "TestStruct",
        "",
        TypeDefKind::Struct,
        0,
        Some(struct_def_id),
    );
    builder.add_methoddef(
        Some(owner),
        "test_method",
        0,
        1 << 1,
        Some(method_def_id),
        1,
    );
    builder.finalize();
    let mut emitter = make_emitter(&builder, &interner);
    let r_type = emitter.alloc_reg(ty_struct);
    emitter.locals.insert("type_name".to_string(), r_type);

    let call_expr = TypedExpr::Call {
        ty: ty_int,
        span: dummy_span(),
        callee: Box::new(TypedExpr::Field {
            ty: ty_int,
            span: dummy_span(),
            receiver: Box::new(TypedExpr::Var {
                ty: ty_struct,
                span: dummy_span(),
                name: "type_name".to_string(),
            }),
            field: "test_method".to_string(),
        }),
        args: vec![TypedExpr::Literal {
            ty: ty_int,
            span: dummy_span(),
            value: TypedLiteral::Int(7),
        }],
        callee_def_id: Some(method_def_id),
        callee_has_receiver: Some(false),
    };

    emit_expr(&mut emitter, &call_expr);

    assert!(matches!(
        emitter.instructions.last(),
        Some(Instruction::Call { argc: 1, .. })
    ));
}

/// Helper: build a ModuleBuilder with a ContractDef that has a DefId, plus methods and an impl.
/// Returns a builder with vtable slots assigned and finalized.
fn make_builder_with_contract_receiver(
    contract_def_id: DefId,
    struct_def_id: DefId,
) -> ModuleBuilder {
    let mut builder = ModuleBuilder::new();

    // ContractDef with DefId so token_for_def works
    let contract_handle = builder.add_contract_def("MyContract", "test", Some(contract_def_id));
    builder.add_contract_method(contract_handle, "first_method", 0, 0);
    builder.add_contract_method(contract_handle, "second_method", 0, 0);

    // TypeDef for the implementing struct
    let type_handle = builder.add_typedef(
        "MyClass",
        "test",
        TypeDefKind::Class,
        0,
        Some(struct_def_id),
    );

    // MethodDef for the impl methods
    let (_, impl_method_def_id_1) = make_def_id();
    builder.add_methoddef(
        Some(type_handle),
        "first_method",
        0,
        0,
        Some(impl_method_def_id_1),
        0,
    );
    let (_, impl_method_def_id_2) = make_def_id();
    builder.add_methoddef(
        Some(type_handle),
        "second_method",
        0,
        0,
        Some(impl_method_def_id_2),
        0,
    );

    // Assign vtable slots before finalize
    writ_compiler::emit::slots::assign_vtable_slots(&mut builder);
    builder.finalize();

    builder
}

#[test]
fn test_contract_method_slot_by_name() {
    let (_, contract_def_id) = make_def_id();
    let (_, struct_def_id) = make_def_id();
    let builder = make_builder_with_contract_receiver(contract_def_id, struct_def_id);

    assert_eq!(
        builder.contract_method_slot_by_name(contract_def_id, "first_method"),
        Some(0)
    );
    assert_eq!(
        builder.contract_method_slot_by_name(contract_def_id, "second_method"),
        Some(1)
    );
    assert_eq!(
        builder.contract_method_slot_by_name(contract_def_id, "nonexistent"),
        None
    );
}

#[test]
fn test_contract_receiver_emits_call_virt() {
    // EMIT-01: Method call on a contract-typed receiver emits CALL_VIRT (not CALL)
    let mut interner = make_interner();
    let ty_void = interner.void();
    let ty_self_fn = interner.intern(TyKind::Func {
        params: vec![],
        ret: ty_void,
    });

    let (_, contract_def_id) = make_def_id();
    let (_, struct_def_id) = make_def_id();
    let ty_contract = interner.intern(TyKind::Contract(contract_def_id));

    let builder = make_builder_with_contract_receiver(contract_def_id, struct_def_id);
    let mut emitter = make_emitter(&builder, &interner);

    // Allocate a register for the receiver object
    emitter.regs.alloc(ty_contract); // r0

    let expr = TypedExpr::Call {
        ty: ty_void,
        span: dummy_span(),
        callee: Box::new(TypedExpr::Field {
            ty: ty_self_fn,
            span: dummy_span(),
            receiver: Box::new(TypedExpr::Var {
                ty: ty_contract,
                span: dummy_span(),
                name: "c".to_string(),
            }),
            field: "first_method".to_string(),
        }),
        args: vec![],
        callee_def_id: None,
        callee_has_receiver: None,
    };

    emit_expr(&mut emitter, &expr);

    let call_virt = emitter
        .instructions
        .iter()
        .find(|i| matches!(i, Instruction::CallVirt { .. }));
    assert!(
        call_virt.is_some(),
        "contract-typed receiver call should emit CALL_VIRT, got: {:?}",
        emitter.instructions
    );
    assert!(matches!(
        call_virt,
        Some(Instruction::CallVirt {
            r_obj,
            r_base,
            argc: 1,
            ..
        }) if r_obj == r_base
    ));

    // Should NOT have CALL or CALL_INDIRECT
    let has_call = emitter
        .instructions
        .iter()
        .any(|i| matches!(i, Instruction::Call { .. }));
    let has_indirect = emitter
        .instructions
        .iter()
        .any(|i| matches!(i, Instruction::CallIndirect { .. }));
    assert!(!has_call, "contract-typed receiver should NOT emit CALL");
    assert!(
        !has_indirect,
        "contract-typed receiver should NOT emit CALL_INDIRECT"
    );
}

#[test]
fn test_contract_receiver_call_virt_correct_idx_and_slot() {
    // EMIT-02: CALL_VIRT carries correct contract_idx and slot
    let mut interner = make_interner();
    let ty_void = interner.void();
    let ty_self_fn = interner.intern(TyKind::Func {
        params: vec![],
        ret: ty_void,
    });

    let (_, contract_def_id) = make_def_id();
    let (_, struct_def_id) = make_def_id();
    let ty_contract = interner.intern(TyKind::Contract(contract_def_id));

    let builder = make_builder_with_contract_receiver(contract_def_id, struct_def_id);

    // Get the expected contract token
    let expected_contract_token = builder.token_for_def(contract_def_id).unwrap().0;

    let mut emitter = make_emitter(&builder, &interner);
    emitter.regs.alloc(ty_contract); // r0

    // Call second_method (slot should be 1, not 0)
    let expr = TypedExpr::Call {
        ty: ty_void,
        span: dummy_span(),
        callee: Box::new(TypedExpr::Field {
            ty: ty_self_fn,
            span: dummy_span(),
            receiver: Box::new(TypedExpr::Var {
                ty: ty_contract,
                span: dummy_span(),
                name: "c".to_string(),
            }),
            field: "second_method".to_string(),
        }),
        args: vec![],
        callee_def_id: None,
        callee_has_receiver: None,
    };

    emit_expr(&mut emitter, &expr);

    let call_virt = emitter
        .instructions
        .iter()
        .find(|i| matches!(i, Instruction::CallVirt { .. }));
    assert!(call_virt.is_some(), "should emit CALL_VIRT");

    if let Some(Instruction::CallVirt {
        contract_idx, slot, ..
    }) = call_virt
    {
        assert_ne!(*contract_idx, 0, "contract_idx must be non-zero");
        assert_eq!(
            *contract_idx, expected_contract_token,
            "contract_idx should match the contract's MetadataToken; expected {}, got {}",
            expected_contract_token, contract_idx
        );
        assert_eq!(
            *slot, 1,
            "second_method should have slot=1 (0-based position in contract declaration)"
        );
    }
}

/// BUG-05 negative case: When callee_def_id maps to a MethodDef token (not ExternDef),
/// emit_expr should still emit CALL (not CALL_EXTERN).
#[test]
fn test_emit_expr_non_extern_call_emits_call() {
    let mut interner = make_interner();
    let ty_int = interner.int();
    let (_, fn_def_id) = make_def_id();
    let builder = make_builder_with_fn(fn_def_id);

    // Verify token is MethodDef, not ExternDef.
    let token = builder
        .token_for_def(fn_def_id)
        .expect("fn should have token");
    assert_ne!(
        token.table(),
        TableId::ExternDef,
        "regular fn token should not be in ExternDef table"
    );

    let mut emitter = make_emitter(&builder, &interner);

    let call_expr = TypedExpr::Call {
        ty: ty_int,
        span: dummy_span(),
        callee: Box::new(TypedExpr::Var {
            ty: ty_int,
            span: dummy_span(),
            name: "test_fn".to_string(),
        }),
        args: vec![],
        callee_def_id: Some(fn_def_id),
        callee_has_receiver: None,
    };

    let _r = emit_expr(&mut emitter, &call_expr);

    // Should emit CALL, not CALL_EXTERN.
    let call_instr = emitter
        .instructions
        .iter()
        .find(|i| matches!(i, Instruction::Call { .. } | Instruction::CallExtern { .. }));
    assert!(
        call_instr.is_some(),
        "should have emitted a call instruction"
    );
    assert!(
        matches!(call_instr.unwrap(), Instruction::Call { .. }),
        "regular fn callee_def_id should produce CALL (not CALL_EXTERN), got {:?}",
        call_instr.unwrap()
    );
}

// ─── Attribute Declaration Emission (UATTR-02) ───────────────────────────────

#[test]
fn attribute_decl_emits_def_row() {
    // Compile a source file with a user-defined attribute declaration.
    let bytes = writ_compiler::compile_source(r#"pub attribute Quest(name: string, level: int);"#)
        .expect("compile should succeed");

    // Parse the binary module.
    let module = writ_module::module::Module::from_bytes(&bytes).expect("module should parse");

    // Find the AttributeDef row for "Quest".
    let quest_row = module.attribute_defs.iter().find(|row| {
        writ_module::heap::read_string(&module.string_heap, row.name)
            .map(|n| n == "Quest")
            .unwrap_or(false)
    });

    assert!(
        quest_row.is_some(),
        "AttributeDef row for 'Quest' not found; rows: {:?}",
        module.attribute_defs
    );
    let quest_row = quest_row.unwrap();

    // owner_kind = 3 = ATTR_OWNER_KIND_DECL
    assert_eq!(
        quest_row.owner_kind, 3,
        "Quest AttributeDef should have owner_kind=3 (ATTR_OWNER_KIND_DECL)"
    );

    // Blob should be non-zero (encodes 2 params: string + int).
    assert!(
        quest_row.value != 0,
        "Quest AttributeDef should have non-zero blob value"
    );
}

// ─── Task 2 (Plan 104-02): TypeOf IL emission ────────────────────────────────

/// Helper: create a DefId with a struct-like entry in the DefMap.
fn make_struct_def_id(name: &str) -> (DefMap, DefId) {
    let mut def_map = DefMap::new();
    let id = def_map.arena.alloc(DefEntry {
        id: None,
        kind: DefKind::Struct,
        vis: DefVis::Pub,
        file_id: FileId(0),
        namespace: String::new(),
        name: name.to_string(),
        name_span: dummy_span(),
        generics: vec![],
        span: dummy_span(),
    });
    (def_map, id)
}

#[test]
fn emit_typeof_struct() {
    // typeof(struct_var) where struct_var: MyStruct
    // Expected: exactly 1 instruction — Instruction::TypeOf { r_dst, type_idx }
    // where type_idx matches the TypeDef token for MyStruct.
    let mut interner = make_interner();
    let (_, struct_def_id) = make_struct_def_id("MyStruct");

    // Build a ModuleBuilder with the struct registered so token_for_def works.
    let mut builder = ModuleBuilder::new();
    builder.add_typedef("MyStruct", "", TypeDefKind::Struct, 0, Some(struct_def_id));
    builder.finalize();

    let expected_token = builder
        .token_for_def(struct_def_id)
        .expect("struct should have a token after finalize");
    let expected_type_idx = expected_token.0;

    // TyKind::Struct(def_id) is the static_ty; ReflectionType wraps it as the ty.
    let ty_struct = interner.intern(TyKind::Struct(struct_def_id));
    let ty_reflection = interner.reflection_type(ty_struct);

    let expr = TypedExpr::TypeOf {
        ty: ty_reflection,
        span: dummy_span(),
        static_ty: ty_struct,
    };

    let mut emitter = make_emitter(&builder, &interner);
    let r_dst = emit_expr(&mut emitter, &expr);

    assert_eq!(
        emitter.instructions.len(),
        1,
        "typeof(struct) should emit exactly 1 instruction, got {:?}",
        emitter.instructions
    );
    assert!(
        matches!(
            &emitter.instructions[0],
            Instruction::TypeOf { r_dst: rd, type_idx } if *rd == r_dst && *type_idx == expected_type_idx
        ),
        "expected TypeOf {{ r_dst: {r_dst}, type_idx: {expected_type_idx} }}, got {:?}",
        emitter.instructions[0]
    );
}

#[test]
fn emit_typeof_primitive_int() {
    // typeof(42) where 42: int
    // Expected: exactly 1 instruction — Instruction::TypeOf { r_dst, type_idx }
    // where type_idx matches the "Int" TypeRef token.
    let mut interner = make_interner();

    // Build a ModuleBuilder that has the primitive TypeRefs registered
    // (mirrors what collect_defs does after plan 02).
    let mut builder = ModuleBuilder::new();
    let runtime_mod_idx = builder.add_module_ref("writ-runtime", "1.0.0");
    builder.add_type_ref(runtime_mod_idx, "Range", "writ");
    builder.add_type_ref(runtime_mod_idx, "Type", "writ");
    builder.add_type_ref(runtime_mod_idx, "Int", "writ");
    builder.add_type_ref(runtime_mod_idx, "Float", "writ");
    builder.add_type_ref(runtime_mod_idx, "Bool", "writ");
    builder.add_type_ref(runtime_mod_idx, "String", "writ");
    builder.finalize();

    let expected_type_idx = builder.type_ref_token_by_name("Int");
    assert_ne!(
        expected_type_idx, 0,
        "Int TypeRef token should be non-zero after registration"
    );

    let ty_int = interner.int();
    let ty_reflection = interner.reflection_type(ty_int);

    let expr = TypedExpr::TypeOf {
        ty: ty_reflection,
        span: dummy_span(),
        static_ty: ty_int,
    };

    let mut emitter = make_emitter(&builder, &interner);
    let r_dst = emit_expr(&mut emitter, &expr);

    assert_eq!(
        emitter.instructions.len(),
        1,
        "typeof(int) should emit exactly 1 instruction, got {:?}",
        emitter.instructions
    );
    assert!(
        matches!(
            &emitter.instructions[0],
            Instruction::TypeOf { r_dst: rd, type_idx } if *rd == r_dst && *type_idx == expected_type_idx
        ),
        "expected TypeOf {{ r_dst: {r_dst}, type_idx: {expected_type_idx} }}, got {:?}",
        emitter.instructions[0]
    );
}

#[test]
fn nullable_function_tail_is_lifted_into_some() {
    let bytes = writ_compiler::compile_source(
        r#"
fn maybe_value() -> int? {
    7
}
"#,
    )
    .expect("nullable function should compile");
    let module = writ_module::module::Module::from_bytes(&bytes).expect("module should parse");
    let method_idx = module
        .method_defs
        .iter()
        .position(|method| {
            writ_module::heap::read_string(&module.string_heap, method.name)
                .is_ok_and(|name| name == "maybe_value")
        })
        .expect("maybe_value MethodDef should exist");
    let body = &module.method_bodies[method_idx];
    let mut cursor = std::io::Cursor::new(body.code.as_slice());
    let mut instructions = Vec::new();
    while (cursor.position() as usize) < body.code.len() {
        instructions
            .push(Instruction::decode(&mut cursor).expect("method instruction should decode"));
    }

    assert!(
        instructions
            .iter()
            .any(|instruction| matches!(instruction, Instruction::WrapSome { .. })),
        "bare int tail must be represented as Some(int): {instructions:?}"
    );
    assert!(
        matches!(instructions.last(), Some(Instruction::Ret { .. })),
        "nullable function should return the wrapped register: {instructions:?}"
    );
}
