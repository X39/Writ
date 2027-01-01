# 1.23 Globals & Atomic Access

## 1.23.1 Global Variables

Global mutable state is declared with `global mut`. Global immutable values use `const`. Globals are visible throughout
their namespace.

```writ
// Immutable constant (compile-time known)
const MAX_REPUTATION: int = 100;

// Mutable global (requires explicit global mut)
global mut reputation: int = 0;
global mut questLog: Map<string, QuestStatus> = Map::new();
global mut partyMembers: List<Entity> = List::new();
```

The initial value of a `global mut` may be any expression. It is evaluated once, when the module is loaded, before any
other code of the module runs: modules after those they depend on, and within a module in the order of the GlobalDef rows
(IL spec §2.16.5). The host must answer at once while this happens. If an initial value waits, crashes, or reads a global
that has no value yet, the module does not load.

## 1.23.2 Concurrency Safety

All reads and writes to `global mut` variables are implicitly serialized by the runtime. Individual read or write
operations are atomic. No manual locking is required for single-operation access.

```writ
// These are safe — each is a single atomic operation
reputation += 10;
let currentRep = reputation;
```

## 1.23.3 Atomic Blocks

For multi-step operations that must execute without interleaving from other tasks, use `atomic { }`. The runtime
guarantees no other task reads or writes the involved globals during an atomic block.

```writ
atomic {
    let old = reputation;
    reputation = old + bonus;
    if reputation > MAX_REPUTATION {
        reputation = MAX_REPUTATION;
    }
}

// Simple operations don't need atomic
reputation += 10;  // already atomic (single operation)
```

> **Note:** `atomic` blocks should be kept small. Long-running operations inside `atomic` will block all other tasks
> that access the same globals. The runtime may warn on `atomic` blocks that contain yield points (`wait`, `say`, etc.).

---

