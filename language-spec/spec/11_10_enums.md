# 1.10 Enums

Enums are tagged unions: a value is one of the variants, and each variant can carry data of its own. Pattern matching
via `match` is exhaustive — the compiler enforces that all variants are handled.

```writ
enum QuestStatus {
    NotStarted,
    InProgress(currentStep: int),
    Completed,
    Failed(reason: string),
}

fn describeQuest(status: QuestStatus) -> string {
    match status {
        QuestStatus::NotStarted => { "Not yet begun." }
        QuestStatus::InProgress(step) => { $"On step {step}" }
        QuestStatus::Completed => { "Done!" }
        QuestStatus::Failed(reason) => { "Failed: " + reason }
    }
}
```

A variant carries no data, fields in parentheses, or fields in braces. In parentheses, each field may have a name:

```writ
enum Shape {
    Empty,
    Circle(float),
    Rect(width: float, height: float),
    Label { text: string, size: int },
}
```

| Declared                            | Made                                      | Matched                          |
|-------------------------------------|-------------------------------------------|----------------------------------|
| `Empty`                             | `Shape::Empty`                            | `Shape::Empty`                   |
| `Circle(float)`                     | `Shape::Circle(1.5)`                      | `Shape::Circle(radius)`          |
| `Rect(width: float, height: float)` | `Shape::Rect(2.0, 3.0)`                   | `Shape::Rect(w, h)`              |
| `Label { text: string, size: int }` | `Shape::Label { text: "Exit", size: 12 }` | `Shape::Label { text, size: s }` |

**Rules:**

1. A variant is made and matched in the form in which it is declared. Any other form is an error.
2. Fields in parentheses are found by their position. A name in the declaration tells the reader what the field is
   for. An argument may repeat the name of its field, as in `Shape::Rect(width: 2.0, height: 3.0)`; any other name is
   an error.
3. Fields in braces are found by their name, in any order. Every field must be given a value, and only once.
4. The variants of an enum have different names, and so have the fields of a variant.
5. Empty parentheses or braces in a declaration are the same as none: the variant carries no data.
6. Variants have the visibility of their enum (§1.24.6), and their fields too. Code of another module makes and matches
   the variants of a `pub` enum like its own.

An enum may hold values of itself, directly or by way of other types. A struct that holds itself by way of an enum is
therefore not recursive in the sense of §1.8.5:

```writ
enum Tree {
    Leaf,
    Node(left: Tree, value: int, right: Tree),
}

fn sum(tree: Tree) -> int {
    match tree {
        Tree::Leaf => { 0 }
        Tree::Node(left, value, right) => { sum(left) + value + sum(right) }
    }
}
```

Such a value is a value like any other: it is copied with everything in it, and `==` compares everything in it.

## 1.10.1 Builtin Enums

The following enums are compiler-known and have special syntax support:

```writ
// Option<T> — nullable values. T? is sugar for Option<T>.
enum Option<T> {
    None,
    Some(value: T),
}

// Result<T, E> — fallible operations. E must implement Error.
enum Result<T, E: Error> {
    Ok(value: T),
    Err(error: E),
}
```

## 1.10.2 if let (Optional Pattern Matching)

The `if let` construct provides a concise way to match a single pattern, particularly useful for `Option` and
single-variant checks.

```writ
if let Option::Some(healer) = party.healer {
    healer.heal(player);
}

// With else branch:
if let Option::Some(quest) = activeQuest {
    showQuestUI(quest);
} else {
    showNoQuestMessage();
}
```

## 1.10.3 Patterns

Patterns appear in `match` arms and `if let` bindings. Writ supports seven pattern forms. A pattern binds each name only
once.

### 1.10.3.1 Literal Patterns

Integer, string, boolean, and null literals match by value.

```writ
match command {
    42 => { handleSpecial(); }
    "quit" => { exit(); }
    true => { enable(); }
    null => { handleMissing(); }
}
```

### 1.10.3.2 Wildcard

`_` matches any value and discards it. Commonly used as a catch-all arm.

```writ
match status {
    QuestStatus::Completed => { reward(player); }
    _ => { log("Not complete yet"); }
}
```

### 1.10.3.3 Variable Binding

A bare identifier matches any value and binds it to a new variable within the arm body.

```writ
match damage {
    0 => { log("Miss!"); }
    amount => { log($"Took {amount} damage"); }
}
```

### 1.10.3.4 Enum Destructuring

Qualified enum variants with parenthesized sub-patterns destructure variant payloads.

```writ
match result {
    Result::Ok(val) => { use(val); }
    Result::Err(err) => { log(err.message); }
}
```

In parentheses there is one sub-pattern for each field. `..` stands for all fields that are left, also none, and may
appear once at any position.

A variant with fields in braces is matched by the names of the fields, in any order. `name: pattern` matches the field
with a sub-pattern, and `name` alone binds the field to a variable of the same name. All fields must be named, unless
`..` at the end leaves out the others.

```writ
match shape {
    Shape::Empty => { }
    Shape::Circle(radius) => { drawCircle(radius); }
    Shape::Rect(width, ..) => { drawWidth(width); }
    Shape::Label { size: 0, .. } => { }
    Shape::Label { text, size: s } => { write(text, s); }
}
```

### 1.10.3.5 Nested Destructuring

Patterns nest arbitrarily — sub-patterns can themselves be enum destructuring, wildcards, literals, or bindings.

```writ
match result {
    Result::Ok(QuestStatus::InProgress(step)) => { log($"On step {step}"); }
    Result::Ok(QuestStatus::Completed) => { reward(player); }
    Result::Ok(_) => { log("Other OK status"); }
    Result::Err(err) => { log(err.message); }
}
```

### 1.10.3.6 Or-Patterns

Multiple patterns separated by `|` share a single arm body. All of them must bind the same names with the same types.

```writ
match status {
    QuestStatus::Completed | QuestStatus::Failed(_) => { removeFromActive(); }
    _ => { log("Still in progress"); }
}
```

### 1.10.3.7 Range Patterns

Inclusive ranges (`..=`) match any value within the range. Useful for numeric thresholds.

```writ
match health {
    0 => { die(); }
    1..=25 => { log("Critical!"); }
    26..=75 => { log("Wounded"); }
    _ => { log("Healthy"); }
}
```

---

