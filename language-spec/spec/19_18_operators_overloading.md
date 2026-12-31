# 1.18 Operators & Overloading

## 1.18.1 Operator Precedence (highest to lowest)

| Prec | Operators                    | Assoc | Notes                                        |
|------|------------------------------|-------|----------------------------------------------|
| 1    | `.` `[]` `!` `?`             | Left  | Member access, index, unwrap, null-propagate |
| 2    | `- (unary)` `! (unary)`      | Right | Negation, logical NOT                        |
| 3    | `*` `/` `%`                  | Left  | Multiplication, division, modulo             |
| 4    | `+` `-`                      | Left  | Addition, subtraction                        |
| 5    | `<<` `>>`                    | Left  | Bit shifts                                   |
| 6    | `&`                          | Left  | Bitwise AND                                  |
| 7    | `\|`                         | Left  | Bitwise OR                                   |
| 8    | `<` `>` `<=` `>=`            | Left  | Comparison                                   |
| 9    | `==` `!=`                    | Left  | Equality                                     |
| 10   | `&&`                         | Left  | Logical AND (short-circuit)                  |
| 11   | `\|\|`                       | Left  | Logical OR (short-circuit)                   |
| 12   | `..` `..=`                   | Left  | Range (exclusive, inclusive)                 |
| 13   | `=` `+=` `-=` `*=` `/=` `%=` | Right | Assignment                                   |

## 1.18.2 Overloading Syntax

Operators are overloaded inside `impl` blocks using the `operator` keyword. The compiler automatically maps these to the
corresponding builtin contract.

```writ
// vec2.x and vec2.y are mutable fields.
impl vec2 {
    // Binary operators
    operator +(other: vec2) -> vec2 {
        vec2 { x: self.x + other.x, y: self.y + other.y }
    }

    operator *(scalar: float) -> vec2 {
        vec2 { x: self.x * scalar, y: self.y * scalar }
    }

    operator %(other: vec2) -> vec2 {
        vec2 { x: self.x % other.x, y: self.y % other.y }
    }

    // Unary operators
    operator -() -> vec2 {
        vec2 { x: -self.x, y: -self.y }
    }

    // Comparison
    operator ==(other: vec2) -> bool {
        self.x == other.x && self.y == other.y
    }

    // Index read
    operator [](index: int) -> float {
        match index {
            0 => { self.x }
            1 => { self.y }
        }
    }

    // Index write
    operator []=(index: int, value: float) {
        match index {
            0 => { self.x = value; }
            1 => { self.y = value; }
        }
    }
}

// Implicitly registers: impl Add<vec2, vec2> for vec2,
//   impl Neg<vec2> for vec2, impl Index<int, float> for vec2, etc.
```

## 1.18.3 Compound Assignment

Compound assignment operators (`+=`, `-=`, `*=`, `/=`, `%=`) are syntactic sugar. They are not independently
overloadable.

```writ
a += b;     // desugars to: a = a + b;   (uses Add)
a -= b;     // desugars to: a = a - b;   (uses Sub)
a *= b;     // desugars to: a = a * b;   (uses Mul)
a /= b;     // desugars to: a = a / b;   (uses Div)
a %= b;     // desugars to: a = a % b;   (uses Mod)
```

## 1.18.4 Derived Operators

Some operators are auto-derived from a base implementation and cannot be overridden individually:

| Derived  | Base         | Rule                |
|----------|--------------|---------------------|
| `a != b` | `Eq`         | `!(a == b)`         |
| `a > b`  | `Ord`        | `b < a`             |
| `a <= b` | `Eq` + `Ord` | `a < b \|\| a == b` |
| `a >= b` | `Eq` + `Ord` | `b < a \|\| a == b` |

## 1.18.5 Equality

Every type has exactly one `==`. The type decides what it means, not the place where the value stands. `!=` is always
`!(a == b)`.

| Type                             | `a == b`                                                                                              |
|----------------------------------|-------------------------------------------------------------------------------------------------------|
| `int`                            | the same number                                                                                       |
| `float`                          | the same number; NaN equals nothing, not even itself                                                  |
| `bool`                           | the same value                                                                                        |
| `string`                         | the same text                                                                                         |
| Struct                           | its own `operator ==`, else: every field is equal, each by the `==` of its type                       |
| Enum, also `Option` and `Result` | its own `operator ==`, else: the same variant, and every value in it is equal by the `==` of its type |
| Class                            | its own `operator ==`, else: the same object                                                          |
| Array                            | the same array; the contents are not compared                                                         |
| Function value                   | the same function value; every use of a function's name makes a new one                               |
| Entity                           | its own `operator ==`, else: the same entity, alive or dead                                           |
| Component                        | the same component of the same entity                                                                 |
| Contract as a type               | only if the contract declares `operator ==`, else a compile error                                     |

A variable of type `Entity` changes nothing: if both entities have the same type and that type declares `operator ==`,
it is used. If an entity's own `operator ==` reads a script field of a dead entity, it crashes like any other access.

---

