# 1.15 Entities

Entities are game objects declared with the `entity` keyword. They combine properties, components (`use`), lifecycle
hooks (`on`), and methods. Entities lower to classes with component fields, auto-generated contract implementations, and
engine registrations.

Entities in Writ are proxies of the host's entities, not copies. That is also why an entity type that is defined in a
script works exactly like one that the host defined.

## 1.15.1 Entity Declaration

```writ
entity Guard {
    // Properties (with defaults)
    name: string = "Guard",
    mut health: int = 80,
    maxHealth: int = 80,
    patrolRoute: List<vec2> = List::new(),

    // Components (extern, data-only — provided by host engine)
    use Speaker {
        displayName: "Guard",
    },
    use Sprite {
        texture: "res://sprites/guard.png",
    },
    use Collider {
        shape: "rect",
        width: 32,
        height: 48,
    },

    // Methods
    fn greet(self) -> string {
        $"Halt! I am {self.name}"
    }

    fn damage(mut self, amount: int) {
        self.health -= amount;
        if self.health <= 0 {
            Entity.destroy(self);
        }
    }

    fn heal(mut self, amount: int) {
        self.health = min(self.health + amount, self.maxHealth);
    }

    // Lifecycle hooks
    on create {
        log($"Guard spawned: {self.name}");
    }

    on interact(who: Entity) {
        -> guardDialog(self, who)
    }

    on destroy {
        dropLoot(self);
    }
}
```

Components are always extern and data-only. See [Components](components.md) for the full component declaration syntax.

### 1.15.1.1 Type Parameters

An entity may have type parameters, as a class may (see Section 1.12). Its properties, methods, and hooks can use them.

```writ
entity Spawner<T> {
    mut most: int = 3,
    mut made: List<T> = List::new(),

    use Sprite {
        texture: "res://sprites/burrow.png",
    },

    fn has_room(self) -> bool {
        self.made.len() < self.most
    }

    fn add(mut self, one: T) {
        self.made.add(one);
    }
}

let burrow = new Spawner<Wolf> { most: 5 };
let all = Entity.findAll<Spawner<Wolf>>(); // Spawner<Wolf>[], without those for other animals
```

- **The type arguments belong to the type of the entity.** `Spawner<Wolf>` and `Spawner<Deer>` are different types.
  Both are assignable to `Entity`.
- **The host knows the full type**, `Spawner<Wolf>`. It can make such an entity itself, and it answers with the full type
  when it is asked for one (IL spec §2.14.4).
- **`Entity.findAll<T>()` and `Entity.getOrCreate<T>()`** take a full type, too, and find only entities of exactly this
  type.
- **`[Singleton]`** allows one entity for each full type: one `Spawner<Wolf>` and one `Spawner<Deer>`. An `@speaker` in a
  dialogue cannot name such a singleton, because it has no place for type arguments.
- **Components** have no type parameters, and what follows `use` is always the name of a component, never a type
  parameter. The initial value of a component field may use the type parameters if it fits the type of the field.

The full type must be known where the code is compiled. Generic code cannot use its own type parameters in the entity
type that it gives to `new`, `findAll`, or `getOrCreate`:

```writ
fn all<T>() -> T[] {
    Entity.findAll<T>() // COMPILE ERROR: T is a type parameter
}

fn burrow_for<T>() -> Spawner<T> {
    new Spawner<T> {} // COMPILE ERROR: the host could not be told what T is
}
```

## 1.15.2 Creating Entities

Entities are constructed with the `new` keyword and brace syntax. The compiler knows the type is an entity and generates
the appropriate IL (entity creation by the host, component attachment, lifecycle hooks). Properties can be overridden.

```writ
let guard = new Guard {
    name: "Steve",
    patrolRoute: [new vec2 { x: 0, y: 0 }, new vec2 { x: 10, y: 0 }],
};

// Construct with all defaults
let defaultGuard = new Guard {};
```

## 1.15.3 Component Access

Components are accessed via `[]` indexing by type. Components are extern and data-only — script code reads and writes
their fields directly. For components declared in the entity definition, access is guaranteed non-null. For arbitrary
Entity references, component access returns `Option`.

```writ
// On a known entity type — guaranteed, no optional
let mut sprite = guard[Sprite];
sprite.visible = false;
let mut collider = guard[Collider];
collider.width = 48;

// On a generic Entity reference — returns Option
fn checkHealth(target: Entity) {
    if let Option::Some(hp) = target[Health] {
        if hp.current <= 0 {
            log("Target is dead");
        }
    }
}

// Unwrap if confident
let hp = target[Health]!.current;
```

> **Note:** If two components have a field with the same name, accessing it directly on the entity is a compile error.
> Use explicit component access: `self[Health].current` vs `self[Mana].current`.

## 1.15.4 Singleton Entities

Entities marked with the `[Singleton]` attribute are guaranteed to have at most one instance. They are accessed via
`Entity.getOrCreate<T>()`, which returns the existing instance or creates one. This is the mechanism used for
globally-referenced speakers in dialogue.

```writ
[Singleton]
entity Narrator {
    use Speaker {
        displayName: "The Narrator",
        color: "#CCCCCC",
    },
}

[Singleton]
entity OldTim {
    use Speaker {
        displayName: "Old Tim",
        color: "#AA8833",
        portrait: "res://portraits/tim.png",
    },
    use Sprite {
        texture: "res://sprites/tim.png",
    },
    on interact(who: Entity) {
        -> shopDialog(who)
    }
}

// Explicit access in code
let tim = Entity.getOrCreate<OldTim>();
log(Entity.isAlive(tim));

// In dialogue, @OldTim auto-resolves via Entity.getOrCreate<OldTim>()
dlg shopDialog(customer: Entity) {
    @Narrator You enter the shop.
    @OldTim Welcome, traveler!
    @OldTim Here, a discount for you.
}
```

## 1.15.5 Entity References

Entities reference each other by handle. Groups of entities are kept in ordinary collections.

```writ
entity Party {
    leader: Player,
    mut members: List<Entity> = List::new(),

    fn addMember(mut self, e: Entity) {
        self.members.add(e);
    }

    fn healAll(self, amount: int) {
        for member in self.members {
            if let Option::Some(found_hp) = member[Health] {
                let mut hp = found_hp;
                hp.current = min(hp.current + amount, hp.max);
            }
        }
    }
}
```

## 1.15.5.1 Entity Handles

Entity references are **handles**: opaque values that name an entity of the host. Unlike classes (which are direct GC
references to heap objects), entity handles add an indirection layer
because entities can disappear while other code still holds references to them.

After `Entity.destroy(entity)` is called:

- Existing handles are **not** invalidated or nulled. They remain valid values that can be stored, passed, and compared.
  `==` tells whether two handles name the same entity, alive or dead, unless the entity type declares its own
  `operator ==` (see Section 1.18.5).
- Accessing fields, components, or methods through a dead handle **crashes the task** — same severity as unwrapping
  None.
- Use `Entity.isAlive(entity)` to check whether a handle refers to a live entity without crashing.

An entity lives as long as the host has it. A handle does not keep it alive, and a dead handle stays a valid value.

```writ
let guard = new Guard {};
let ref = guard;                // both guard and ref hold handles to the same entity
Entity.destroy(guard);          // entity destroyed — on_destroy fires, marked dead
Entity.isAlive(ref);            // false
// ref.name;                    // would crash — dead handle
```

## 1.15.5.2 Entity Static Methods

The `Entity` namespace provides static methods for entity lifecycle and queries:

| Method               | Signature                            | Behavior                                                                   |
|----------------------|--------------------------------------|----------------------------------------------------------------------------|
| `Entity.destroy`     | `fn destroy(entity: Entity)`         | Destroy an entity. Fires `on destroy`, marks dead, notifies host.          |
| `Entity.isAlive`     | `fn isAlive(entity: Entity) -> bool` | Check if a handle refers to a live entity. Does not crash on dead handles. |
| `Entity.getOrCreate` | `fn getOrCreate<T>() -> T`           | Get or create a singleton entity (see §1.15.4).                              |
| `Entity.findAll`     | `fn findAll<T>() -> T[]`             | Find all live entities of a type. Returns a new array; what happens later does not change it. |

`Entity.destroy` and `Entity.isAlive` lower to dedicated IL instructions (`DESTROY_ENTITY`, `ENTITY_IS_ALIVE`).
`Entity.getOrCreate` and `Entity.findAll` lower to `GET_OR_CREATE` and `FIND_ALL` respectively.

## 1.15.6 Lifecycle Hooks

Entities support all the universal lifecycle hooks (shared with classes) plus entity-specific hooks. All hooks receive
an implicit `mut self` parameter.

### 1.15.6.1 Universal Hooks

| Hook             | When                                            | Purpose                                 |
|------------------|-------------------------------------------------|-----------------------------------------|
| `on create`      | After all fields and components are initialized | Post-initialization logic               |
| `on finalize`    | GC is about to collect the entity               | Last-chance cleanup of native resources |
| `on serialize`   | Before the entity is serialized                 | Park native state                       |
| `on deserialize` | After the entity is deserialized                | Recreate native state                   |

### 1.15.6.2 Entity-Specific Hooks

| Hook                       | When                               | Purpose                                           |
|----------------------------|------------------------------------|---------------------------------------------------|
| `on destroy`               | `Entity.destroy(entity)` is called | Deterministic cleanup, loot drops, deregistration |
| `on interact(who: Entity)` | Host fires interaction event       | Game-specific interaction logic                   |

`on destroy` is distinct from `on finalize`. Destruction is explicit and deterministic — the script calls
`Entity.destroy(entity)`. Finalization is implicit and non-deterministic — the GC collects the script fields of a
destroyed entity. If a script drops all references to a live entity, the host decides whether it goes (IL spec §2.14.2).

**Entity cleanup ordering:** When an entity is explicitly destroyed, the sequence is:

1. `on destroy` — deterministic cleanup (loot drops, deregistration, game logic).
2. The entity is marked destroyed. Accessing a destroyed entity handle crashes the task.
3. Eventually, when the GC determines the entity is unreachable: `on finalize` — native resource cleanup. Here `self`
   still has its script fields, but nothing that needs the entity of the host.
4. Runtime removes the entity from internal bookkeeping.

This ordering ensures `on finalize` always runs after `on destroy`, which is the expected pattern: `on destroy` handles
game logic, `on finalize` handles native resource cleanup (file handles, connections, etc.).

**Hook failure semantics:** If a lifecycle hook crashes, the crash unwinds and terminates the calling task's call stack.
The runtime must log the failure to the host via the runtime logging interface (see IL spec §1.14.7). An `on destroy`
crash still marks the entity as destroyed — the entity does not "survive" a failed destructor.

## 1.15.7 Entity Lowering

An entity declaration lowers to a TypeDef with fields, component slots, methods, and lifecycle hook registrations.

### 1.15.7.1 TypeDef Generation

Each `entity` declaration produces a TypeDef in the IL metadata with kind `Entity`. Type parameters become GenericParam
rows of that one TypeDef, as for a class (IL spec §2.15.4). The TypeDef contains:

- **Fields:** All entity properties (`name: string`, etc.) become regular fields on the TypeDef. FieldDef records
  whether a default exists and names the method that gives it.
- **Component slots:** Each `use Component { ... }` declaration registers a component type index on the entity type.
  Component instances are allocated and attached by the host engine during `SPAWN_ENTITY` — they are not stored as
  inline fields on the entity class.
- **Initial component values:** Values given in `use Health { current: 80, max: 80 }`, and the defaults of the component's
  other fields, are the values with which the component starts. They may be any expression, are evaluated for each new
  entity after its script fields, and are passed to the host with "entity spawned" (IL spec §2.14.2). From then on the
  host owns the component. Its `mut` fields can change at any time, and the initial values are not used again.

```writ
// entity Guard { name: string = "Guard", health: int = 80, use Sprite { ... }, ... }
// produces:
//   TypeDef(Guard, kind=Entity)
//     fields: [name: string, health: int, maxHealth: int, ...]
//     component_slots: [Speaker, Sprite, Collider]
//     initial component values: [Speaker.displayName="Guard", Sprite.texture="res://...", ...]
```

### 1.15.7.2 Method Lowering

Entity methods lower to regular functions with the entity handle as explicit `self`:

```writ
// fn greet(self) -> string { $"Halt! I am {self.name}" }
// lowers to:
//   MethodDef(Guard::greet, params=[self: Guard], returns=string)
```

### 1.15.7.3 Lifecycle Hook Lowering

Lifecycle hooks lower to registered callback functions with implicit `mut self`:

| Hook                               | Lowered Signature                                | Registration                                |
|------------------------------------|--------------------------------------------------|---------------------------------------------|
| `on create { ... }`                | `fn __on_create(mut self: Guard)`                | Called after field init during construction |
| `on interact(who: Entity) { ... }` | `fn __on_interact(mut self: Guard, who: Entity)` | Called by host via "fire event"             |
| `on destroy { ... }`               | `fn __on_destroy(mut self: Guard)`               | Called by `DESTROY_ENTITY`                  |
| `on finalize { ... }`              | `fn __on_finalize(mut self: Guard)`              | Called by GC before collection              |
| `on serialize { ... }`             | `fn __on_serialize(mut self: Guard)`             | Called before serialization snapshot        |
| `on deserialize { ... }`           | `fn __on_deserialize(mut self: Guard)`           | Called after deserialization restore        |

Each hook is a MethodDef that the TypeDef owns. The hook kind in `MethodDef.flags` (IL spec §2.16.5) marks it as a hook
and says which one. Its parameters are those of the table; its name has no meaning. `INIT_ENTITY` invokes `__on_create`.
`DESTROY_ENTITY` invokes `__on_destroy`. The host fires `__on_interact` through the runtime-host interface.

### 1.15.7.4 Component Access Lowering

Component access via `[]` lowers to IL instructions based on context:

- `guard[Health]` on a known entity type (component declared in entity) → `GET_COMPONENT r_dst, r_guard, Health_type`.
  The compiler knows the component exists, so the result is `Health` (not `Option<Health>`).
- `target[Health]` on a generic `Entity` reference, or on an entity type that does not declare the component →
  `GET_COMPONENT_OPT r_dst, r_target, Health_type`. The result is `Option<Health>`.

### 1.15.7.5 Construction Sequence

`new Guard { name: "Steve" }` compiles to the following IL:

```writ
LOAD_STRING   r1, "Steve"_idx
SPAWN_ENTITY  r0, Guard_type, 1, r1 // atomically install all script fields,
                                     // then have the host make the entity
INIT_ENTITY   r0                     // publish as alive and fire on_create
```

The full sequence:

1. Evaluate exactly one initializer for every script field in declaration order and place the values in consecutive
   registers.
2. **SPAWN_ENTITY** validates the type, exact field count, and initializer register range before any allocation,
   destination write, request-id change, or host notification. It then evaluates the initial component values and has
   the host make the entity with them. The entity is pending and has its complete script-field vector. It does not fire
   `on_create`.
3. **INIT_ENTITY** transitions the complete pending entity to alive, confirms host initialization, and fires
   `on_create`.

There is no construction-time `SET_FIELD` window. Construction may establish read-only fields; any later `SET_FIELD`
to one of those fields crashes the current task before the field changes.

---

