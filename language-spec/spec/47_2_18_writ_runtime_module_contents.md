# 2.18 `writ-runtime` Module Contents

The `writ-runtime` module is a virtual module provided by every conforming runtime. It is not compiled from Writ
source — the runtime supplies it as part of its implementation. The compiler references types, contracts, and methods
in `writ-runtime` via standard cross-module TypeRef and MethodRef resolution, exactly as it would reference any other
dependency module.

The spec mandates the types, contracts, and implementations listed below. The runtime must provide these with the
exact layouts specified. Additional types or methods beyond this list are permitted but not required.

## 2.18.1 Core Enums

Both enums have their EnumVariant rows and payload fields like every enum (§2.16.5).

### Option\<T\>

```
enum Option<T> {
    None,           // tag 0 — no payload
    Some(value: T), // tag 1 — payload: T
}
```

Tag assignments are mandatory: `None = 0`, `Some = 1`. Zero-initialization of an Option register produces `None`.
The specialized IL instructions (`WRAP_SOME`, `UNWRAP`, `IS_SOME`, `IS_NONE`) depend on these tag values. The query and extraction instructions are exposed as intrinsic methods — see table below.

The `T?` syntax is sugar for `Option<T>`. The `null` literal is sugar for `Option::None`.

**Methods (intrinsic):**

| Method    | Signature                  | Intrinsic IL |
|-----------|----------------------------|--------------|
| `is_some` | `fn is_some(self) -> bool` | `IS_SOME`    |
| `is_none` | `fn is_none(self) -> bool` | `IS_NONE`    |
| `unwrap`  | `fn unwrap(self) -> T`     | `UNWRAP`     |

The `unwrap` method crashes the task if the value is `None`. This is equivalent to the `!` postfix operator — `opt.unwrap()` and `opt!` produce identical IL.

### Result\<T, E: Error\>

```
enum Result<T, E: Error> {
    Ok(value: T),     // tag 0 — payload: T
    Err(error: E),    // tag 1 — payload: E
}
```

Tag assignments are mandatory: `Ok = 0`, `Err = 1`. The `E` parameter is constrained to the `Error` contract
(§2.18.3). Specialized IL instructions: `WRAP_OK`, `WRAP_ERR`, `UNWRAP_OK`, `IS_OK`, `IS_ERR`, `EXTRACT_ERR`. The query and extraction instructions are exposed as intrinsic methods — see table below.

**Methods (intrinsic):**

| Method       | Signature                  | Intrinsic IL  |
|--------------|----------------------------|---------------|
| `is_ok`      | `fn is_ok(self) -> bool`   | `IS_OK`       |
| `is_err`     | `fn is_err(self) -> bool`  | `IS_ERR`      |
| `unwrap`     | `fn unwrap(self) -> T`     | `UNWRAP_OK`   |
| `unwrap_err` | `fn unwrap_err(self) -> E` | `EXTRACT_ERR` |

The `unwrap` method crashes the task if the value is `Err`. This is equivalent to the `!` postfix operator — `result.unwrap()` and `result!` produce identical IL.

## 2.18.2 Range\<T\>

```
struct Range<T> {
    start: T,
    end: T,
    start_inclusive: bool,
    end_inclusive: bool,
}
```

The `..` and `..=` operators construct Range values:

| Syntax  | start_inclusive | end_inclusive |
|---------|-----------------|---------------|
| `a..b`  | `true`          | `false`       |
| `a..=b` | `true`          | `true`        |

Range is a generic struct with no constraints on `T`. The type is deliberately general — while the current syntax
only produces ranges with `start_inclusive = true`, the struct supports all four inclusivity combinations for use by
library code and future language extensions.

**Range iteration:** The runtime provides `Iterable<T>` implementations for `Range<int>` (step by 1) and
`Range<float>` (step by 1.0). User types may provide their own `Iterable<T>` implementations for `Range<UserType>`
to support custom range iteration.

**Range indexing:** Arrays and strings use `Range<int>` for slice operations via `Index<Range<int>, T[]>` and
`Index<Range<int>, string>` (§6.9).

## 2.18.3 Contracts

The following contracts are defined in `writ-runtime`. The compiler maps operator syntax to these contracts
automatically (§1.11.1, §2.7). Each contract produces a `ContractDef` row in the `writ-runtime` module metadata.

**Arithmetic:**

| Contract    | Method Signature            | Operator  |
|-------------|-----------------------------|-----------|
| `Add<T, R>` | `operator +(other: T) -> R` | `+`       |
| `Sub<T, R>` | `operator -(other: T) -> R` | `-`       |
| `Mul<T, R>` | `operator *(other: T) -> R` | `*`       |
| `Div<T, R>` | `operator /(other: T) -> R` | `/`       |
| `Mod<T, R>` | `operator %(other: T) -> R` | `%`       |
| `Neg<R>`    | `operator -() -> R`         | unary `-` |
| `Not<R>`    | `operator !() -> R`         | `!`       |

**Comparison:**

| Contract | Method Signature                | Operator |
|----------|---------------------------------|----------|
| `Eq<T>`  | `operator ==(other: T) -> bool` | `==`     |
| `Ord<T>` | `operator <(other: T) -> bool`  | `<`      |

Derived operators `!=`, `>`, `<=`, `>=` are compiler desugaring from `Eq` and `Ord` (§1.18.4).

**Indexing:**

| Contract         | Method Signature                 | Operator   |
|------------------|----------------------------------|------------|
| `Index<K, V>`    | `operator [](key: K) -> V`       | `x[k]`     |
| `IndexSet<K, V>` | `operator []=(key: K, value: V)` | `x[k] = v` |

**Bitwise:**

| Contract       | Method Signature             | Operator |
|----------------|------------------------------|----------|
| `BitAnd<T, R>` | `operator &(other: T) -> R`  | `&`      |
| `BitOr<T, R>`  | `operator \|(other: T) -> R` | `\|`     |

**Iteration:**

| Contract      | Method Signature                   |
|---------------|------------------------------------|
| `Iterable<T>` | `fn iterator(self) -> Iterator<T>` |
| `Iterator<T>` | `fn next(mut self) -> T?`          |

**Conversion and error:**

| Contract  | Method Signature             |
|-----------|------------------------------|
| `Into<T>` | `fn into(self) -> T`         |
| `Error`   | `fn message(self) -> string` |

**Dialogue:**

| Contract     | Method Signature                  |
|--------------|-----------------------------------|
| `ChoiceKind` | `fn run(mut self) -> Option<fn()>` |

## 2.18.4 Primitive Pseudo-Types

Primitive types (`int`, `float`, `bool`, `string`) have fixed type tags (§2.15.2) and are not constructed via `NEW`.
To anchor contract implementations in the metadata, `writ-runtime` provides **pseudo-TypeDefs** for each primitive.
These TypeDefs exist solely as targets for `ImplDef` entries — they are not constructable by user code and carry no
user-visible fields or methods beyond their contract implementations.

| Pseudo-TypeDef | Primitive Tag | Purpose                          |
|----------------|---------------|----------------------------------|
| `Int`          | `0x01`        | Anchor for int contract impls    |
| `Float`        | `0x02`        | Anchor for float contract impls  |
| `Bool`         | `0x03`        | Anchor for bool contract impls   |
| `String`       | `0x04`        | Anchor for string contract impls |

The runtime maps primitive type tags to these pseudo-TypeDefs for contract dispatch. When generic code calls a
contract method on a boxed `int`, the runtime resolves via the `Int` pseudo-TypeDef's `ImplDef` entries.

## 2.18.5 Primitive Contract Implementations

All primitive contract implementations are intrinsic — the runtime provides native implementations that correspond
to dedicated IL instructions. For direct primitive operations, the compiler emits the dedicated instruction (§2.7).
The `ImplDef` entries exist for generic dispatch when primitives are boxed through generic parameters.

`Option`, `Result`, and `Range` implement `Eq` like every enum and struct (§1.18.5).

**int:**

| Contract           | Intrinsic Instruction      |
|--------------------|----------------------------|
| `Add<int, int>`    | `ADD_I`                    |
| `Sub<int, int>`    | `SUB_I`                    |
| `Mul<int, int>`    | `MUL_I`                    |
| `Div<int, int>`    | `DIV_I`                    |
| `Mod<int, int>`    | `MOD_I`                    |
| `Neg<int>`         | `NEG_I`                    |
| `Not<int>`         | `NOT` (bitwise complement) |
| `Eq<int>`          | `CMP_EQ_I`                 |
| `Ord<int>`         | `CMP_LT_I`                 |
| `BitAnd<int, int>` | `BIT_AND`                  |
| `BitOr<int, int>`  | `BIT_OR`                   |
| `Into<float>`      | `I2F`                      |
| `Into<string>`     | `I2S`                      |

**float:**

| Contract            | Intrinsic Instruction |
|---------------------|-----------------------|
| `Add<float, float>` | `ADD_F`               |
| `Sub<float, float>` | `SUB_F`               |
| `Mul<float, float>` | `MUL_F`               |
| `Div<float, float>` | `DIV_F`               |
| `Mod<float, float>` | `MOD_F`               |
| `Neg<float>`        | `NEG_F`               |
| `Eq<float>`         | `CMP_EQ_F`            |
| `Ord<float>`        | `CMP_LT_F`            |
| `Into<int>`         | `F2I`                 |
| `Into<string>`      | `F2S`                 |

**bool:**

| Contract       | Intrinsic Instruction    |
|----------------|--------------------------|
| `Eq<bool>`     | `CMP_EQ_B`               |
| `Not<bool>`    | `NOT` (logical negation) |
| `Into<string>` | `B2S`                    |

**string:**

| Contract                    | Intrinsic                    |
|-----------------------------|------------------------------|
| `Add<string, string>`       | `STR_CONCAT`                 |
| `Eq<string>`                | `CMP_EQ_S`                   |
| `Ord<string>`               | Intrinsic (lexicographic)    |
| `Index<int, string>`        | Intrinsic (single character) |
| `Index<Range<int>, string>` | Intrinsic (substring)        |
| `Into<string>`              | Identity (returns self)      |

## 2.18.6 Array Type

The `Array<T>` TypeDef provides methods and contract implementations for the built-in array type. The `T[]` syntax
is sugar for `Array<T>`. In the type encoding, arrays use kind `0x20` (§2.15.3); the runtime maps this to the
`Array<T>` TypeDef for method resolution and contract dispatch.

**Fields:**

| Field    | Type  | Access    | Intrinsic   |
|----------|-------|-----------|-------------|
| `length` | `int` | Read-only | `ARRAY_LEN` |

**Methods (intrinsic):**

| Method      | Signature                                                                         | Intrinsic IL   |
|-------------|-----------------------------------------------------------------------------------|----------------|
| `len`       | `fn len(self) -> int`                                                             | `ARRAY_LEN`    |
| `slice`     | `fn slice(self, start: int, end: int) -> T[]`                                     | `ARRAY_SLICE`  |
| `resize`    | `fn resize(mut self, length: int)`                                                | `ARRAY_RESIZE` |
| `copy_from` | `fn copy_from(mut self, src: T[], src_index: int, dst_index: int, length: int)`    | `ARRAY_COPY`   |

These four MethodDef rows mirror the compiler-known array surface. The compiler lowers each call directly to the
listed opcode; they are not aliases for append/remove operations. Arrays have explicit size changes through `resize`
and do not provide `add`, `removeAt`, or `insert`. Iteration remains the `Iterable<T>` contract implementation below,
not an additional directly owned `Array<T>` method.

**Contract implementations:**

| Contract                      | Intrinsic                                         |
|-------------------------------|---------------------------------------------------|
| `Index<int, T>`               | `ARRAY_LOAD` — crashes on out-of-bounds           |
| `IndexSet<int, T>`            | `ARRAY_STORE` — crashes on out-of-bounds          |
| `Index<Range<int>, Array<T>>` | `ARRAY_SLICE`                                     |
| `Iterable<T>`                 | Returns a runtime-provided iterator over elements |

## 2.18.7 Entity Base Type

The `Entity` TypeDef (kind=Entity) serves as the base handle type for all entity references. When a variable is
typed as `Entity` (rather than a specific entity type like `Guard`), it refers to this base type. All user-defined
entity types are assignable to `Entity` for handle operations.

**Static methods (intrinsic):**

| Method        | Signature                            | Intrinsic IL      |
|---------------|--------------------------------------|-------------------|
| `destroy`     | `fn destroy(entity: Entity)`         | `DESTROY_ENTITY`  |
| `isAlive`     | `fn isAlive(entity: Entity) -> bool` | `ENTITY_IS_ALIVE` |
| `getOrCreate` | `fn getOrCreate<T>() -> T`           | `GET_OR_CREATE`   |
| `findAll`     | `fn findAll<T>() -> T[]`             | `FIND_ALL`        |

## 2.18.8 Versioning

The `writ-runtime` module version tracks the IL specification version. A major version bump in the IL spec
corresponds to a major version bump in `writ-runtime`. Compiled modules reference `writ-runtime` via `ModuleRef`
with a `min_version` matching the IL spec version they were compiled against.

Since `writ-runtime` is provided by the runtime rather than loaded from disk, the runtime ensures its provided module
matches the version expected by loaded user modules. On version mismatch, the runtime reports the conflict via the
logging interface (§2.14.7).

## 2.18.9 Reflection Types

The `writ-runtime` module provides six class TypeDefs for reflection metadata and one contract for dynamic type queries. All reflection type methods are intrinsic — the runtime provides native implementations. Reflection types are class types (kind=4 in TypeDef).

### Type

Represents the metadata for a single type definition.

**Fields:**

| Field       | Type     | Description                                      |
|-------------|----------|--------------------------------------------------|
| `name`      | `string` | Unqualified type name                            |
| `namespace` | `string` | Fully-qualified namespace                        |
| `kind`      | `string` | One of: "struct", "class", "enum", "entity"      |
| `is_generic`| `bool`   | Whether the type has generic parameters          |

**Methods (intrinsic):**

| Method       | Signature                                       | Intrinsic IL          |
|--------------|-------------------------------------------------|-----------------------|
| `fields`     | `fn fields(self) -> FieldInfo[]`                | `TypeFields`          |
| `methods`    | `fn methods(self) -> MethodInfo[]`              | `TypeMethods`         |
| `attributes` | `fn attributes(self) -> AttributeInfo[]`        | `TypeAttributes`      |
| `contracts`  | `fn contracts(self) -> ContractInfo[]`           | `TypeContracts`       |
| `implements` | `fn implements(self, contract: Type) -> bool`   | `TypeImplements`      |
| `type_args`  | `fn type_args(self) -> Type[]`                  | `TypeTypeArgs`        |

Type objects are lazily-allocated singletons — one per TypeDef. `typeof(T) == typeof(T)` is always true (identity by TypeDef index). The runtime registers Type heap objects as permanent GC roots so they are never freed by garbage collection.

### FieldInfo

Describes a single public field of a type.

**Fields:**

| Field          | Type   | Description                                        |
|----------------|--------|----------------------------------------------------|
| `name`         | `string` | Field name                                       |
| `declared_type`| `Type`   | Type of the field                                |
| `is_mutable`   | `bool`   | false when FieldDef's read-only bit is set       |

**Methods (intrinsic):**

| Method | Signature                                           | Intrinsic IL     |
|--------|-----------------------------------------------------|------------------|
| `get`  | `fn get(self, instance: Box) -> Box`                | `FieldGet`       |
| `set`  | `fn set(self, instance: Box, value: Box)`           | `FieldSet`       |
| `attributes` | `fn attributes(self) -> AttributeInfo[]`       | `FieldAttributes`|

`FieldInfo.set()` on a read-only field (`is_mutable == false`) crashes the current task before the field changes.
Source fields use `[visibility] [mut] name: type [= default]`: an unqualified field sets FieldDef bit 3 and a `mut`
field clears it. Runtime-provided and programmatically authored modules use the same metadata rule. The bit governs
all post-construction writes, including ordinary `SET_FIELD`; reflection does not define a separate mutability model.

### MethodInfo

Describes a single public method of a type.

**Fields:**

| Field         | Type              | Description            |
|---------------|-------------------|------------------------|
| `name`        | `string`          | Method name            |
| `parameters`  | `ParameterInfo[]` | Parameter descriptors  |
| `return_type` | `Type`            | Return type            |

**Methods (intrinsic):**

| Method       | Signature                                             | Intrinsic IL        |
|--------------|-------------------------------------------------------|---------------------|
| `invoke`     | `fn invoke(self, instance: Box, args: Box[]) -> Box`  | `MethodInvoke`      |
| `attributes` | `fn attributes(self) -> AttributeInfo[]`              | `MethodAttributes`  |

`MethodInfo.invoke()` executes on the current task's call stack. The invoked method participates in cooperative scheduling normally.

### ParameterInfo

Describes a method parameter.

**Fields:**

| Field          | Type     | Description    |
|----------------|----------|----------------|
| `name`         | `string` | Parameter name |
| `declared_type`| `Type`   | Parameter type |

### AttributeInfo

Describes an applied attribute. Integrates with the attribute system (section 1.17) and shares the underlying `AttributeIndex` with the `ModuleAttributeView` query API.

**Fields:**

| Field  | Type    | Description                          |
|--------|---------|--------------------------------------|
| `name` | `string`| Attribute name                       |
| `args` | `Box[]` | Attribute arguments (boxed values)   |

### ContractInfo

Describes an implemented contract.

**Fields:**

| Field  | Type     | Description              |
|--------|----------|--------------------------|
| `name` | `string` | Contract name            |
| `type` | `Type`   | The contract's Type object |

### Reflectable Contract

The `Reflectable` contract is defined as contract slot 19 in the `writ-runtime` module.

| Contract      | Method Signature              |
|---------------|-------------------------------|
| `Reflectable` | `fn get_type(self) -> Type`   |

The compiler auto-generates a `Reflectable` `ImplDef` for every user-defined type (struct, class, entity, enum). The auto-generated implementation returns the lazily-allocated Type singleton for that TypeDef.

For primitives, the runtime provides separate intrinsic dispatch:

| Primitive | Intrinsic ID     |
|-----------|------------------|
| `int`     | `IntGetType`     |
| `float`   | `FloatGetType`   |
| `bool`    | `BoolGetType`    |
| `string`  | `StringGetType`  |

These intrinsics are registered on the primitive pseudo-TypeDefs (section 2.18.4) as Reflectable implementations.

## 2.18.10 Choice Types

The types of the basic dialogue choice (§1.14.4). Other kinds of choices are ordinary types of user modules and need
nothing from this module but `Text` and `ChoiceKind`.

```
struct Text {
    key: string,
    text: string,
}

struct ChoiceOpt {
    label: Text,
    body: fn() -> Option<fn()>,
}

struct Choice {
    options: ChoiceOpt[],
}
```

All fields are public and read-only. `Choice` implements `ChoiceKind`: `run` calls `choice(self)`, returns `null` if that
gives `null`, and otherwise calls `body` of the selected option and returns what it gives.

