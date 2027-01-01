# 2.16 IL Module Format

The compiled IL is stored in a binary module format. Each module is a self-contained compilation unit that may reference
types and methods from other modules. At load time, the runtime loads all modules into a single domain and resolves
cross-module references by name.

## 2.16.1 Binary Container

**Magic and version:**

```
Bytes 0–3:   0x57 0x52 0x49 0x54  ("WRIT")
Bytes 4–5:   u16 format_version    (starts at 1, bumps on incompatible layout changes; see version history below)
Bytes 6–7:   u16 flags             (bit 0 = debug info present, rest reserved)
```

**Format version history:** Version 1 — initial format (MethodDef row: 20 bytes). Version 2 — added `param_count(u16)` to MethodDef (row: 24 bytes, padded from 22). Version 3 — TypeDef.kind=4 (class) added; kind=0 (struct) now means value type. Version 4 — TYPEOF opcode added (reflection; section 3.10, section 4.2 0x0A30). Version 5 — array opcode overhaul (`ARRAY_RESIZE`, `ARRAY_COPY`, sized and filled array construction). Version 6 — appended `owner(token)` to MethodDef (row: 28 bytes), making method ownership explicit. Version 7 — made generic-instance (`0x11`) and function (`0x30`) TypeRef payloads recursive and self-contained, replacing TypeSpec-row and blob-offset indirection. Version 8 — appended `flags(u16)` plus two bytes of padding to MethodRef (row: 16 bytes), recording the receiver ABI in cross-module method identity. Version 9 — removed `SPAWN_DETACHED`; made `GET_FIELD`/`SET_FIELD` operands strict FieldDef-or-FieldRef metadata tokens; expanded `NEW` and `SPAWN_ENTITY` to carry an exact, consecutive field-initializer block; and made FieldDef `READONLY` apply to every post-construction write. Raw field ordinals and the older two-operand construction encodings are no longer valid. Version 10 — added `CMP_EQ_R` (section 3.5, section 4.2 0x0506); added `GET_COMPONENT_OPT` (section 3.8, section 4.2 0x080A), and `GET_COMPONENT` now returns the component itself instead of an `Option`; `FIND_ALL` now returns an array; appended `init(token)` to FieldDef and `init(blob)` to ComponentSlot. Version 11 — added the EnumVariant table (22 tables, header: 208 bytes), which names the variants of an enum and says which payload fields belong to each and how they are written. Readers reject modules from older format versions with `UnsupportedVersion`.

**Module header** (fixed layout, immediately after the magic):

```
module_name:        u32   // string heap offset
module_version:     u32   // string heap offset — semver string (§2.16.3)

string_heap_offset: u32
string_heap_size:   u32
blob_heap_offset:   u32
blob_heap_size:     u32

table_directory:    [offset: u32, row_count: u32] × 22
```

The table directory has a fixed-order entry for each of the 22 metadata tables (§2.16.5). Empty tables have
`row_count = 0`. Total header size: 8 (magic/version/flags) + 8 (name/version) + 16 (heaps) + 176 (table directory)
= **208 bytes**.

**String Heap:** Length-prefixed UTF-8. Each entry is `u32(byte_length)` followed by the string bytes. No null
terminator. Offset 0 is reserved as the empty/null string.

**Blob Heap:** Same encoding as the string heap (length-prefixed byte sequences). Stores TypeRef encodings (§2.15.3),
method signatures, constant values, and the lists of initial component values.

**Byte order:** Little-endian throughout (§2.5). Table rows are aligned to 4-byte boundaries.

## 2.16.2 Multi-Module Architecture

Modules may depend on other modules. Dependencies are declared in the **ModuleRef** table and must form a directed
acyclic graph (DAG) — circular dependencies are forbidden. The runtime loads all modules into a single domain and
resolves cross-module references at load time.

**Cross-module references** are name-based:

- **TypeRef** rows reference a type in another module by `(ModuleRef, namespace, name)`. At load time, the runtime
  resolves each TypeRef to a TypeDef in the target module.
- **MethodRef** rows reference a method by `(parent, name, signature, has_receiver)`. The parent is a ModuleRef for a top-level
  function, a bare TypeDef/TypeRef for methods declared on the nominal type, or a TypeSpec for a method declared by a
  matching specialized ImplDef target. Resolution first retains inherent candidates when any exist, then retains the
  candidates with the most-specific matching target, and finally requires exactly one candidate; a remaining tie is
  an ambiguity error.
  The complete tuple is the method identity and is resolved to one MethodDef at load time; name-only overload selection
  is invalid.
- **FieldRef** rows reference a field by `(parent type, name, type signature)`. The parent is a TypeDef or TypeRef;
  loaders must reject unsupported parent tables rather than interpreting the reference as a field ordinal. Resolution
  compares complete canonical type signatures (including remapped nominal tokens) and produces both the owning TypeDef
  and the field's local offset within that type.
  This provides ABI-safe cross-module field access — recompiling a dependency that reorders fields does not break
  dependent modules as long as field names and types are preserved.

`GET_FIELD` and `SET_FIELD` take a non-null metadata token, never a physical field ordinal. The only valid token
tables are FieldDef (table 5) and FieldRef (table 6):

- A FieldDef token names an absolute, 1-based row in the currently executing module's FieldDef table. The runtime uses
  the TypeDef `field_list` ranges to recover that row's declaring TypeDef and its zero-based physical offset within the
  declaring type.
- A FieldRef token names a 1-based row in the currently executing module's FieldRef table. Its load-time resolution
  supplies the target module, declaring TypeDef, absolute FieldDef row, and physical offset.

Before reading or writing object storage, the runtime validates the token table, its non-zero row, row bounds,
resolution state, and the receiver's canonical runtime type identity against the field's declaring TypeDef. Any
failure is a runtime error and therefore crashes the current task. There is no compatibility interpretation of an
unqualified integer as a field ordinal and no fallback to field zero. Since this operand contract is incompatible
with older binaries, version 11 readers reject all older module versions instead of attempting to reinterpret them.

Entity allocation resolves its module-relative type operand before creating the instance. The resolved
`(module, TypeDef)` identity, together with the type arguments if the TypeDef has type parameters, is the type of the
entity for its complete lifetime. FieldRef owner checks and lifecycle-hook dispatch use it, also for entities that the
host made (§2.14.2, "type of entity"). For an entity type with type parameters, the operand of `SPAWN_ENTITY`,
`GET_OR_CREATE`, and `FIND_ALL` is a TypeSpec token without open type parameters (`0x12`, §2.15.3). Two such types are
equal if their `(module, TypeDef)` and all their type arguments are equal, whichever module names them.

`NEW` and `SPAWN_ENTITY` encode `r_dst:u16, type_token:u32, field_count:u16, r_base:u16` (12 bytes including the
opcode). The initializer block contains one value per resolved TypeDef field in declaration/layout order. Before any
allocation or destination write, the runtime must resolve the type token, validate the permitted type kind, require
`field_count` to equal the resolved field range exactly, validate the whole register span, and copy the values. A zero
field count makes `r_base` irrelevant. A malformed instruction crashes the current task without construction side
effects. Because `field_count` is `u16`, a source type with more than 65,535 fields is not constructible and the
compiler must reject its declaration or any attempted construction; it must never truncate the count.

After load-time resolution, cross-module references are equivalent to direct local references. The resolution cost is
paid once at load time.

**Compilation model:** The compiler needs access to referenced modules' metadata at compile time to emit correct
TypeRef, MethodRef, and FieldRef entries. This is analogous to include paths — the build system provides paths to
dependency modules, and the compiler reads their metadata tables.

## 2.16.3 Module Versioning

Each module declares its version as a **Semantic Versioning 3.0.0** (semver) string in the format `MAJOR.MINOR.PATCH`:

- **MAJOR** — incremented for breaking changes (removed types, changed signatures, incompatible behavior).
- **MINOR** — incremented for backwards-compatible additions (for example new types or new methods).
- **PATCH** — incremented for backwards-compatible bug fixes.

Semantic Versioning is a widely adopted convention that encodes compatibility information in a version number. The key
principle is that consumers can safely upgrade within the same major version. A change from `2.2.0` to `2.3.0` is safe
(new features, nothing removed). A change from `1.x` to `3.0.0` signals breaking changes that require consumer updates.

Adding any field is a semantic-MAJOR change. Atomic construction encodes an exact field count in every module that
constructs the type.

**Compatibility rule:** A loaded module with version `A.B.C` satisfies a dependency requirement of `>=X.Y.Z` when
`A == X` and `(A, B, C) >= (X, Y, Z)` by lexicographic comparison. The major version must match exactly (a major
version change signals breaking incompatibility); the minor and patch versions must be equal to or greater than the
requirement.

**ModuleRef** entries include a `min_version` field. At load time, the runtime checks that each dependency's version
satisfies the requirement and refuses resolution on a mismatch. Module and minimum-version strings that are not exactly
three dot-separated, non-negative decimal components are invalid; leading zeroes are permitted only for the component
`0`. If more than one loaded module with the requested name satisfies the same ModuleRef, resolution fails as ambiguous
rather than selecting a module based on load order.

## 2.16.4 Metadata Tokens

Instructions and metadata entries reference types, methods, and fields via **metadata tokens** — u32 values encoding
both the target table and the row index:

```
Bits 31–24:  table ID (0–21, matching the table directory order in §2.16.5)
Bits 23–0:   row index (1-based; 0 = null token)
```

This gives 24-bit row indices (up to 16,777,215 rows per table per module).

**Examples:**

| Token         | Meaning                                                        |
|---------------|----------------------------------------------------------------|
| `0x02_000005` | TypeDef row 5 (type defined in this module)                    |
| `0x03_000003` | TypeRef row 3 (type in another module — resolved at load time) |
| `0x07_00000A` | MethodDef row 10 (method defined here)                         |
| `0x08_000002` | MethodRef row 2 (method in another module)                     |

After load-time resolution, the runtime may remap cross-module tokens internally. The token encoding is a
storage/interchange format — the runtime's internal representation is implementation-defined.

## 2.16.5 Metadata Tables

All tables have **fixed-size rows**. References to heaps are u32 offsets. References to other tables are metadata tokens
(§2.16.4). Tables generally use the **list ownership** pattern: a parent's `xxx_list` field gives the index of the first
child row, and the range extends to the next parent's `xxx_list` value (or end of table). MethodDef is the format-version
6 exception: its explicit `owner` token is authoritative, because top-level functions share the same table and cannot be
represented unambiguously by adjacent parent ranges.
`TypeDef.field_list` is always a valid 1-based range start, including the one-past-end sentinel and types with no fields.
An empty type repeats the next type's start; an empty type at the end stores `FieldDef row count + 1`. Thus a TypeDef
with no fields has an empty range without using `field_list = 0`; zero is not a valid finalized `field_list` value.

| #  | Table                 | Key Fields                                                                               | Purpose                                               |
|----|-----------------------|------------------------------------------------------------------------------------------|-------------------------------------------------------|
| 0  | **ModuleDef**         | name(str), version(str), flags(u32)                                                      | Module identity (always 1 row)                        |
| 1  | **ModuleRef**         | name(str), min_version(str)                                                              | Dependencies on other modules                         |
| 2  | **TypeDef**           | name(str), namespace(str), kind(u8), flags(u16), field_list, method_list                 | Types defined in this module (kind distinguishes struct/class/enum/entity/component) |
| 3  | **TypeRef**           | scope(token:ModuleRef), name(str), namespace(str)                                        | Types in other modules (resolved at load time)        |
| 4  | **TypeSpec**          | signature(blob)                                                                          | Addressable instantiated type using a complete TypeRef descriptor |
| 5  | **FieldDef**          | name(str), type_sig(blob), flags(u16), init(token:MethodDef)                             | Fields on types defined here                          |
| 6  | **FieldRef**          | parent(token:TypeDef/TypeRef), name(str), type_sig(blob)                                 | Fields resolved by complete identity at load time     |
| 7  | **MethodDef**         | name(str), signature(blob), flags(u16), body_offset(u32), body_size(u32), reg_count(u16), param_count(u16), owner(token) | Methods/functions defined here                        |
| 8  | **MethodRef**         | parent(token:ModuleRef/TypeDef/TypeRef/TypeSpec), name(str), signature(blob), flags(u16) | Functions/methods in other modules (resolved by complete identity) |
| 9  | **ParamDef**          | name(str), type_sig(blob), sequence(u16)                                                 | Method parameters                                     |
| 10 | **ContractDef**       | name(str), namespace(str), method_list, generic_param_list                               | Contract declarations                                 |
| 11 | **ContractMethod**    | name(str), signature(blob), slot(u16)                                                    | Method slots within a contract                        |
| 12 | **ImplDef**           | type(token), contract(token), method_list                                                | Contract implementations                              |
| 13 | **GenericParam**      | owner(token), owner_kind(u8), ordinal(u16), name(str)                                    | Type parameters on types/methods                      |
| 14 | **GenericConstraint** | param(row:GenericParam), constraint(token)                                               | Bounds on type parameters                             |
| 15 | **GlobalDef**         | name(str), type_sig(blob), flags(u16), init(token:MethodDef)                             | Constants and `global mut` variables                  |
| 16 | **ExternDef**         | name(str), signature(blob), import_name(str), flags(u16)                                 | Extern function declarations                          |
| 17 | **ComponentSlot**     | owner_entity(token:TypeDef), component_type(token), init(blob)                           | Entity → component bindings with their initial values |
| 18 | **LocaleDef**         | dlg_method(token:MethodDef), locale(str), loc_method(token:MethodDef)                    | Dialogue locale dispatch                              |
| 19 | **ExportDef**         | name(str), item_kind(u8), item(token)                                                    | Convenience index of pub-visible items                |
| 20 | **AttributeDef**      | owner(token), owner_kind(u8), name(str), value(blob)                                     | Metadata attributes ([Singleton], etc.)               |
| 21 | **EnumVariant**       | owner(token:TypeDef), name(str), field_count(u16), flags(u16)                            | Variants of the enums defined here                    |

**TypeDef.kind:** `0 = struct (value type)`, `1 = enum`, `2 = entity`, `3 = component`, `4 = class (reference type)`.

**EnumVariant:** Every variant of an enum has one row, also a variant without a payload. The rows of one enum are
consecutive and in the order of the declaration, so the first has the tag 0. `field_count` says how many of the enum's
FieldDef rows belong to the variant: the first variant owns the first `field_count` of them, the next variant those
that follow. The counts of an enum add up to the number of its fields; a reader must reject a module in which they do
not, in which the rows of an enum are not consecutive, or in which the owner is not an enum of the module.

**EnumVariant.flags** is a `u16` bitset: bit 0 = the fields are declared in braces (§1.10). It is clear for fields in
parentheses and for a variant without fields. Remaining bits are reserved and readers must reject a row that sets them.
Code of other modules makes and matches the variant in the declared form.

**Payload fields without a name:** The FieldDef row of a field that is declared without a name, like in `Circle(float)`,
has the empty string (offset 0) as its name. Only payload fields in parentheses may lack a name; such a field is
identified by its position alone. The names of payload fields differ only within their variant, so no FieldRef row names
a payload field: instructions find it by tag and position.

**Tags and versions:** A module that uses an enum of another module contains only the tags of its variants. Adding,
removing, or moving a variant before the last changes the tags of those behind it, and is therefore an incompatible
change of the module that defines the enum. Adding a variant at the end keeps the tags, but a `match` that was complete
before handles the new variant like a value for which no arm is written.

**MethodDef.flags** includes: bit 0 = public visibility, bit 1 = static, bit 2 = mutable `self`, bits 3–5 = hook kind
(0=none, 1=create, 2=destroy, 3=finalize, 4=serialize, 5=deserialize, 6=interact), bit 7 = **intrinsic** for
`writ-runtime` native implementations (§2.16.8), and bit 8 = **dialogue**, preserving that a top-level MethodDef
originated from a `dlg` declaration so dependent modules can validate `->` targets.

**MethodRef.flags** is a `u16` bitset: bit 0 = `has_receiver`, meaning the referenced MethodDef consumes an implicit
instance receiver in its call argument block. A clear bit denotes a static method or top-level function. Remaining bits
are reserved and readers must reject a MethodRef that sets them. The row is padded with two zero bytes to 16 bytes.

**FieldDef.flags** is a `u16` bitset: bit 0 = public visibility, bit 1 = has_default, bit 2 =
is_component_field, and bit 3 = read-only after construction. Remaining bits are reserved. The source field grammar is
`[visibility] [mut] name: type [= default]`: the compiler sets bit 3 for an unqualified field and clears it only when
`mut` is present. Runtime-provided and programmatically-authored modules use the same bit, for example on
`Array.length`. The bit is enforced by ordinary `SET_FIELD` as well as reflection; visibility does not affect
mutability.

**Initializer methods:** An initial value is stored as a static method without parameters that returns it. It may contain
any expression. `FieldDef.init` names the method for the field's default; it is null exactly if `has_default` is clear.
`GlobalDef.init` names the method for the value with which a constant or variable starts.
`ComponentSlot.init` lists the initial values of a component:

```text
count:   u16
entries: count times { field: u32, method: u32 }
```

`field` is a FieldDef or FieldRef token, `method` a MethodDef or MethodRef token. There is an entry for every field that
the `use` declaration sets and for every other field with a default, in the order of the component's fields. A field
without an entry gets its initial value from the host.

**MethodDef.param_count:** The number of parameter registers at method entry — registers `r0` through `r(param_count-1)` hold argument values as described in §2.16.6. For methods with an explicit `self`, `r0` is `self` and counts toward `param_count`. For free functions, `r0` is the first regular parameter. This field allows tooling to determine the register layout without parsing the method body or counting entries in the ParamDef table.

**MethodDef.owner:** The authoritative owner of the method. A null token denotes a top-level function, a TypeDef token denotes a method declared directly on that type (including lifecycle hooks), and an ImplDef token denotes a method supplied by that implementation. The `method_list` fields retained on TypeDef and ImplDef are legacy display/index hints only; ownership and top-level classification must use `MethodDef.owner`.

**ImplDef type tokens:** `ImplDef.type` names the implementation target. It is a TypeDef or TypeRef token for a bare nominal target and a TypeSpec token for an instantiated generic target. `ImplDef.contract` is null for an inherent implementation, a ContractDef or contract-resolving TypeRef token for a bare contract, and a TypeSpec token for an instantiated generic contract. A TypeSpec used in either field contains the complete recursive TypeRef descriptor, including any GenericParam occurrences for an open generic implementation. Consumers resolve the descriptor's constructor to the underlying TypeDef or ContractDef while retaining its arguments for specialization matching and dispatch.

### Method signature blobs

The `signature` fields on MethodDef, MethodRef, ContractMethod, and ExternDef rows point to a complete blob with this layout:

```text
regular_param_count: u16
parameter_types:     TypeRef[regular_param_count]
return_type:         TypeRef
```

`regular_param_count` is little-endian. Each parameter and the return value uses the recursive TypeRef encoding from §2.15.3, and the return TypeRef must end at the end of the blob; truncated or trailing data is invalid.

The signature count covers regular source parameters only and excludes an explicit `self`. It is therefore distinct from `MethodDef.param_count`, which counts runtime parameter registers and includes `self` at `r0` for instance methods. For a free function the two counts are equal; for a method with `self`, the signature count is one less than `MethodDef.param_count`.
## 2.16.6 Method Body Layout

Each method body starts at the MethodDef's `body_offset` and occupies `body_size` bytes:

```
MethodBody {
    register_types: u32[reg_count]    // blob heap offsets — one TypeRef per register
    code_size:      u32
    code:           u8[code_size]     // instruction stream

    // Present only if module flags bit 0 (debug) is set:
    debug_local_count:  u16
    debug_locals:       DebugLocal[debug_local_count]
    source_span_count:  u32
    source_spans:       SourceSpan[source_span_count]
}
```

### Register layout

Registers are numbered `r0` through `r(reg_count-1)`. Their layout within a method's register file follows a fixed
convention:

| Range                              | Purpose                                                                 |
|------------------------------------|-------------------------------------------------------------------------|
| `r0 .. r(param_count - 1)`         | Parameters — `r0` is `self` for methods, first param for free functions |
| `r(param_count) .. r(reg_count-1)` | Locals and temporaries allocated by the compiler                        |

The `param_count` value is stored explicitly in the `MethodDef` row (§2.16.5) and equals the number of runtime register slots allocated for arguments. Generic type parameters do not occupy registers and are not counted.

At call sites, the caller places argument values into consecutive registers starting at `r_base` before issuing a
`CALL`/`CALL_VIRT`/`CALL_INDIRECT`. The callee sees those values in its own `r0..r(argc-1)` — the runtime maps the
caller's `r_base..r_base+argc-1` onto the callee's `r0..r(argc-1)` as part of frame setup. See §2.6 for the full
calling convention.

**There is no reserved return register in the callee's frame.** The callee returns a value via `RET r_src`, where
`r_src` is any register in its own frame. The runtime copies that value into `r_dst` in the *caller's* frame (§2.6).
`RET_VOID` returns nothing and requires no source register.

Consequently, a void method with no parameters may have `reg_count = 0` — no register file is needed at all.

### Register type table

`reg_count` (from MethodDef) entries, each a `u32` blob heap offset pointing to a TypeRef encoding (§2.15.3). The
runtime reads these at method load to determine per-register storage requirements (primitive storage width, reference
vs. value semantics, etc.). Common TypeRefs are naturally deduplicated in the blob heap.

The register type table covers every register in the frame. The disassembler uses it to emit `.reg rN <type>`
declarations; the verifier uses it to type-check instructions; the GC uses it to identify reference-typed slots for
scanning. For value-type struct registers, the runtime uses the TypeRef to locate the struct's TypeDef and FieldDef list, enabling multi-word copy on MOV and precise GC tracing of embedded reference fields.

### Debug info (optional)

Present only when the module's debug flag (bit 0 of the container flags, §2.16.1) is set. Stripped in release builds.

```
DebugLocal  { register: u16, name: u32(str_offset), start_pc: u32, end_pc: u32 }
SourceSpan  { pc: u32, line: u32, column: u16 }
```

**DebugLocal** maps a register to its source-level variable name and live range:

- `register` — the register index this entry describes.
- `name` — string heap offset of the variable's source name.
- `start_pc` / `end_pc` — byte offsets within `code` (inclusive start, exclusive end) over which the variable is
  in scope. A register may have multiple DebugLocal entries if the compiler reuses it for different variables in
  non-overlapping ranges.

A register with no DebugLocal entry is a compiler-generated temporary with no source-level name.

**SourceSpan** maps an instruction's byte offset to its source location:

- `pc` — byte offset within `code` of the first byte of the instruction.
- `line` / `column` — 1-based source coordinates. Column is a UTF-16 code unit offset (matching common debugger
  conventions).

SourceSpan entries are sorted by `pc`. An instruction with no entry inherits the nearest preceding entry's location.
Debuggers and disassemblers use SourceSpan to display source context alongside instructions.

### No exception or defer tables

No defer table or exception table is needed in the method body. The defer stack is runtime state managed by
`DEFER_PUSH`/`DEFER_POP` instructions. Writ has no try/catch, so no exception handler table.

## 2.16.7 Atomic Entity Construction

**Construction sequence:**

1. Evaluate and pack one value per script field in declaration order.
2. `SPAWN_ENTITY r, type_token, field_count, r_base` — Validate every operand before side effects. Evaluate the
   initial component values and have the host make the entity with them. The complete script-field vector belongs to it
   from the start. The entity is not yet alive and `on_create` has not run.
3. `INIT_ENTITY r` — Transition the pending entity to alive, complete host initialization, and fire `on_create`.

**Safety invariant:** Every `SPAWN_ENTITY` must be followed by exactly one `INIT_ENTITY` for the same entity before the
enclosing construction completes. The compiler guarantees this pairing for `new Entity { ... }`. `INIT_ENTITY` on an
invalid, already-initialized, or non-pending handle is a runtime error and crashes the current task.

There is no privileged `SET_FIELD` interval between the two instructions. Script fields, including read-only fields,
are complete when `SPAWN_ENTITY` returns. Post-construction component writes go to the host through the normal
suspend-and-confirm path (§2.14.2).

## 2.16.8 The `writ-runtime` Module

The `writ-runtime` module is a **runtime-provided module** containing core type definitions that the compiler and IL
instructions depend on. Unlike normal modules, `writ-runtime` is not compiled from Writ source — the runtime provides
it as part of its implementation. The spec mandates what types this module must contain and what layouts they must have.
The runtime is free to implement them however it chooses internally.

Every compiler frontend entry point MUST make exactly one `writ-runtime` module available during name resolution, type
checking, and IL emission. If a caller supplies one or more modules whose ModuleDef name is
`writ-runtime`, the first supplied module is authoritative and later duplicates are ignored. If none is supplied, the
compiler appends its canonical spec-conforming virtual module after the caller's explicit dependencies. This behavior is
part of the compiler pipeline and MUST NOT depend on a particular CLI or build-system wrapper.

Methods on `writ-runtime` types may carry an **intrinsic** flag on their MethodDef entries, indicating that the runtime
provides a native implementation rather than IL bytecode. This allows core operations (such as contract implementations
on primitive types) to execute as optimized native code while appearing as normal methods in the metadata for generic
dispatch, reflection, and cross-module referencing.
A separate **`writ-std`** module (a standard library written in Writ) may provide utility types like `List<T>`,
`Map<K, V>`, and common helper functions. Unlike `writ-runtime`, `writ-std` is ordinary Writ code compiled to a normal
module. It imports from `writ-runtime` via standard ModuleRef resolution. `writ-std` is not required for the language to
function — it is a convenience library that can be implemented incrementally.

From the module format's perspective, `writ-runtime` is an ordinary module — its specialness is that the runtime

provides it and the spec mandates its contents.

**Contents of `writ-runtime`:** See §2.18 for the complete manifest of types, contracts, and intrinsic methods that
this module must provide.
