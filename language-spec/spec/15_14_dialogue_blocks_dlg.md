# 1.14 Dialogue Blocks (dlg)

Dialogue blocks are the primary authoring construct for game dialogue. They provide a specialized syntax where plain
text lines are the default and code requires explicit escaping. All `dlg` blocks lower to `fn` calls at compile time.

## 1.14.1 Basic Syntax

```writ
dlg greetPlayer(playerName: string) {
    @Narrator Hey there, {playerName}.
    @Narrator
    How are you today?
    I hope you're doing well.
}
```

The parameter list is optional for `dlg` declarations. Both `dlg name { ... }` and `dlg name() { ... }` are valid when
there are no parameters. This is unique to `dlg` — functions (`fn`) always require parentheses.

```writ
dlg worldIntro {              // no parens — valid
    @Narrator The world awaits.
}

dlg worldIntro() {            // empty parens — also valid
    @Narrator The world awaits.
}
```

## 1.14.2 Speaker Attribution

The `@` sigil controls speaker attribution. It has two forms:

- `@speaker text` — Inline form. Attributes a single line to the speaker.
- `@speaker` (on its own line) — Sets the active speaker for all subsequent lines until the next `@` or end of block.

Speaker resolution for `@` in dialogue:

1. Check local variables and parameters → use that instance directly.
2. Check `[Singleton]` entities with a `Speaker` component → resolve via `Entity.getOrCreate<T>()`.
3. Otherwise → compile error: unknown speaker.

```writ
dlg shopScene(customer: Entity, guard: Guard) {
    @Narrator You enter the shop.        // singleton, auto-resolved
    @OldTim Welcome, traveler!            // singleton, auto-resolved
    @guard Halt!                          // parameter, direct reference
    @customer Who, me?                    // parameter, direct reference
}
```

## 1.14.3 The $ Sigil in Dialogue

The `$` sigil is the escape from dialogue into code. It has four forms, disambiguated by the token following `$`:

| Form                 | Syntax             | Behavior                                       |
|----------------------|--------------------|------------------------------------------------|
| Single statement     | `$ statement;`     | Execute one code statement                     |
| Code block           | `$ { ... }`        | Execute a code block (all code inside)         |
| Dialogue conditional | `$ if` / `$ match` | Condition is code, branches are dialogue       |
| Dialogue choice      | `$ choice`         | Present player choices (branches are dialogue) |

```writ
dlg example {
    @Narrator
    Let me check your reputation.
    $ let rep = getReputation();         // single statement
    $ {                                  // code block
        let mut rep = rep * modifier;
        if rep > 100 {
            unlockAchievement("famous");
        }
    }
    Your reputation is {rep}.
}
```

## 1.14.4 Choices

`$ choice` presents options to the player. Each option is a quoted string followed by a block. The blocks inside are
dialogue context — text lines, speaker attributions, and further `$` escapes all work. Choice labels require quotes
because they are not speaker-attributed and need a clear boundary before the block.

```writ
dlg shopkeeper {
    @OldTim
    What would you like?
    $ choice {
        "Buy something" {
            Let me show you my wares.
            $ openShopUI();
        }
        "Just looking" {
            Take your time.
        }
        "Goodbye" {
            Farewell, traveler.
        }
    }
}
```

### 1.14.4.1 Kinds of Choices

A choice is a value that is made from its options. `$ choice<Kind> { ... }` makes a value of the type `Kind` and runs
it. Another kind of choice is another type, with its own type of option. What stands in parentheses becomes fields of
these two types.

| In the dialogue                   | Means                                                            |
|-----------------------------------|------------------------------------------------------------------|
| `$ choice<Kind>(a: 1) {`          | `new Kind { a: 1, options: [`                                    |
| `"Text" #key (b: 2) { ... }`      | `new Opt { label: "Text" with its key, b: 2, body: ... },`       |
| `}`                               | `] }`, and then its method `run` is called                       |

`$ choice { ... }` is the short form of `$ choice<Choice> { ... }`. `Choice` is the only kind that the language brings
along; every other one is an ordinary type of a script or a library:

```writ
struct LockedOpt {
    label: Text,
    body: fn() -> Option<fn()>,
    when: bool = true,
    reason: Text = new Text { key: "", text: "" },
}

struct WithReasons { options: LockedOpt[] }

impl ChoiceKind for WithReasons {
    fn run(mut self) -> Option<fn()> {
        let at = choice(self);
        if at == null {
            return null;
        }
        let body = self.options[at!].body;
        body()
    }
}

dlg door {
    $ choice<WithReasons> {
        "Open it." #open (when: has_key(), reason: "You need a key." #open_locked) {
            It swings open.
        }
        "Leave it." #leave { }
    }
}
```

The host gets the value with the names of its types and all their fields (IL spec §2.14.2). It knows the kinds of its
own game; here it can show the option in grey while `when` is `false`.

### 1.14.4.2 What a Kind Needs

A kind is a struct or a class that

1. implements the contract `ChoiceKind`, and
2. has a field `options`. Its type is an array of a struct or a class, the type of the option, which has the fields
   `label: Text` and `body: fn() -> Option<fn()>`.

The compiler checks both where the kind is used, because a contract can ask for methods but not for fields.

```writ
// Runs the choice and says where the dialogue goes next: null goes on after the choice,
// otherwise it is the dialogue behind a "->".
contract ChoiceKind {
    fn run(mut self) -> Option<fn()>;
}

// A text for the player with its localization key.
struct Text { key: string, text: string }

// The basic choice.
struct ChoiceOpt { label: Text, body: fn() -> Option<fn()> }
struct Choice { options: ChoiceOpt[] }

impl ChoiceKind for Choice {
    fn run(mut self) -> Option<fn()> {
        let at = choice(self);
        if at == null {
            return null;
        }
        let body = self.options[at!].body;
        body()
    }
}
```

The compiler fills `options`, `label` and `body`. Naming one of them in parentheses is a compile error. For all other
fields the rules of `new` hold: a name has to be a field, it can be given only once, its value has to fit, and a field
without a default has to be given.

A quoted text for a field of type `Text` is a text for the player. It becomes a `Text` with a localization key, like a
label, and may be followed by `#key`. For a field of any other type, `#key` is a compile error.

All values in parentheses are evaluated once, as with `new`, before the choice is run. A kind that shows its options
several times and wants to look again takes a function, such as `(when: fn() { has_key() })`.

`run` calls `choice(self)` to show the choice. It may do so several times, or never. A block of an option gives back the
dialogue behind its `->`, or `null` if it came to its end (see [Section 1.14.6](#1146-dialogue-transitions)). A kind
hands this on by returning it.

## 1.14.5 Conditional Dialogue

`$ if` and `$ match` create dialogue-level conditionals. The condition or expression is code, but the branches remain in
dialogue context — unquoted text, `@speaker`, `$ choice`, and `->` all work inside the branches.

```writ
dlg greet(reputation: int) {
    @Narrator
    $ if reputation > 50 {
        You're quite famous around here.
    } else {
        I don't think I know you.
    }
    Either way, I have a task for you.
}
```

```writ
dlg questUpdate(status: QuestStatus) {
    @Narrator
    $ match status {
        QuestStatus::NotStarted => {
            I have a task for you, adventurer.
        }
        QuestStatus::InProgress => {
            How's that task coming along?
        }
        QuestStatus::Completed => {
            Well done! Here's your reward.
            $ giveReward();
        }
    }
}
```

Nesting is allowed — dialogue conditionals may contain `$ choice`, and choice branches may contain `$ if`:

```writ
dlg merchant(gold: int) {
    @OldTim Welcome!
    $ choice {
        "Show me your wares" {
            $ if gold < 10 {
                @OldTim You seem a bit short on coin.
            } else {
                @OldTim Here's what I have.
                $ openShopUI();
            }
        }
        "Goodbye" {
            Farewell, traveler.
        }
    }
}
```

## 1.14.6 Dialogue Transitions

The `->` operator performs a terminal transition to another dialogue. It is a tail call — execution does not return. It
must be the last statement in its block.

Transitions have two forms:

- `-> name` — No-argument transition. The target dialogue must have no required parameters.
- `-> name(args)` — Transition with arguments passed to the target dialogue.

```writ
dlg questIntro {
    @Narrator A great evil threatens the land.
    $ choice {
        "Tell me more" {
            -> questDetails               // no-arg transition
        }
        "Not interested" {
            @Narrator Very well. Perhaps another time.
            -> townSquare                 // no-arg transition
        }
    }
}

dlg shopEntry(player: Entity) {
    @Narrator You enter the shop.
    -> shopDialog(player)                 // transition with argument
}
```

In the block of an option, `->` ends the whole dialogue, too: the block gives the next dialogue back, `run` of the kind
returns it, and the dialogue goes there instead of continuing after the choice. The arguments are evaluated when it goes
there. A block without `->` that comes to its end gives `null` back, and the dialogue continues after the choice.

> **Note:** `->` is always terminal. For non-terminal dialogue invocation, call the lowered function directly via
`$ questDetails();`

## 1.14.7 Localization Keys

Dialogue lines are automatically assigned localization keys based on content hashing (
see [Section 1.26.2](#1262-string-extraction--the-localization-key)). To assign a **stable manual key**, append `#key` at
the end of the line:

```writ
dlg greet(name: string) {
    @Narrator Hello, {name}. Welcome back. #greet_welcome
    @Narrator The world needs you. #greet_call_to_action
}
```

Manual keys override the auto-generated content hash. This prevents translation breakage when the default-locale text is
edited. Keys must be unique within a `dlg` block — duplicate `#key` values are a compile error.

Lines without `#key` continue to use the auto-generated FNV-1a hash as before. Choice labels, and texts for a field of
type `Text` ([Section 1.14.4.2](#11442-what-a-kind-needs)), also support `#key`:

```writ
$ choice {
    "Buy something" #shop_buy {
        ...
    }
    "Goodbye" #shop_goodbye {
        Farewell.
    }
}
```

## 1.14.8 Text Styling

Dialogue text may contain inline styling markup using BBCode-style tags: `[tag]...[/tag]`. The compiler treats these as
literal text — they pass through to the runtime's `say()` function, which interprets them.

**Recommended tag set:**

| Tag                    | Meaning                                                   |
|------------------------|-----------------------------------------------------------|
| `[b]...[/b]`           | Bold                                                      |
| `[i]...[/i]`           | Italic                                                    |
| `[color=X]...[/color]` | Text color (X is runtime-defined, e.g., `red`, `#FF0000`) |
| `[size=X]...[/size]`   | Text size (X is runtime-defined)                          |
| `[pause=N]`            | Pause for N milliseconds (self-closing)                   |

```writ
dlg warning {
    @Narrator This is [b]very important[/b].
    @Narrator The [color=red]dragon[/color] approaches!
    @Narrator ...[pause=1000] Run!
}
```

Runtimes may support additional tags (e.g., `[shake]`, `[wave]`, `[speed=slow]`) beyond the recommended set. Tags
unrecognized by a runtime should be stripped and the inner text displayed normally.

> **Note:** Styling tags are a runtime convention, not a compiler-enforced syntax. The compiler does not validate tag
> names or nesting — it simply passes the text through. Localization tools should preserve tags in translations.

## 1.14.9 Dialogue Suspension

Dialogue operations are **transition points** — the runtime suspends execution and yields control to the host engine.
The core dialogue functions are root-namespace inbuilt calls (§1.27.4) provided by the runtime:

- `say(speaker, text)` — Display a line of dialogue. Suspends until the host signals the player has advanced.
- `say_localized(speaker, key, fallback)` — Localized variant. Same suspension semantics.
- `choice(kind)` — Present a choice to the player. Suspends until the host signals which option was selected, or that none
  was. `run` of a kind calls it.

The compiler lowers dialogue syntax (`@Speaker text`, `$ choice { ... }`) into calls to these functions and to `run`
automatically — user code in `dlg` blocks does not call them directly. In `fn` bodies, `log` may be
called freely without qualification. See §1.30.5 for the full lowering and §1.27.4 for the inbuilt call contract.

The host is responsible for presenting the dialogue UI, advancing text, and returning choice selections. The runtime
does not prescribe how the host implements these — only that the runtime suspends until the host responds. This follows
the suspend-and-confirm model (see IL spec §1.14.2).

Dialogue suspension uses the same cooperative task model described in [Concurrency](concurrency.md).

## 1.14.10 Dialogue Line Semantics

Dialogue text lines (unquoted text after a speaker, or continuation lines) are **implicitly formattable**. Interpolation
with `{expr}` is always available without a `$` prefix — the `dlg` context provides this automatically.

```writ
dlg greet(playerName: string) {
    @Narrator Hello, {playerName}. You have {getGold()} gold.
}
```

To include a literal `{` or `}` in dialogue text, double it:

```writ
dlg explain {
    @Narrator Use $"{{expression}}" for interpolation in code.
}
```

The escape sequences from basic strings (Section 4.4.1) are also recognized in dialogue text. Line continuation with `\`
at EOL joins lines with a single space, trimming leading whitespace on the continued line.

---

