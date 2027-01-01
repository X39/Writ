//! A struct is a value: whoever stores one has a copy of its own (spec 1.8.2 and 2.9).

mod common;

use common::{compile, compile_with, run};
use writ_runtime::Value;

const TYPES: &str = "
    pub struct Spot { pub mut x: int, pub mut y: int }
    pub struct Box { pub mut at: Spot, pub name: string }
    pub class Pin { pub mut at: Spot }
    pub class Holder<T> { pub mut item: T }
    impl<T> Holder<T> {
        pub fn get(self) -> T { self.item }
        pub fn put(mut self, item: T) { self.item = item; }
    }
    pub fn spot(x: int) -> Spot { new Spot { x: x, y: 0 } }
    pub fn same(at: Spot) -> Spot { at }
    impl Spot {
        pub fn moved(self, by: int) -> Spot { let mut it = self; it.x += by; it }
        pub fn move_by(mut self, by: int) { self.x += by; }
        pub fn step(mut self) -> Spot { self.move_by(1); self }
        pub fn add(mut self, by: Spot) { self.x += by.x; self.y += by.x; }
        pub fn sum(self) -> int { self.x + self.y }
    }
";

/// Run the statements of a function. Its last value is a number.
fn value(code: &str) -> Value {
    run(
        &[TYPES, &format!("pub fn main() -> int {{ {code} }}")],
        "main",
    )
}

fn assert_values(cases: &[(&str, i64)]) {
    for (code, wanted) in cases {
        assert_eq!(value(code), Value::Int(*wanted), "{code}");
    }
}

#[test]
fn an_assignment_copies() {
    assert_values(&[
        ("let mut a = spot(1); let b = a; a.x = 5; b.x", 1),
        ("let a = spot(1); let mut b = a; b.x = 5; a.x", 1),
        (
            "let mut a = spot(1); let mut b = spot(2); b = a; b.x = 5; a.x * 10 + b.x",
            15,
        ),
        ("let mut a = spot(1); a = same(a); a.x += 1; a = a; a.x", 2),
        (
            "let mut a = spot(1); let b = if a.x == 1 { a } else { spot(9) }; a.x = 5; b.x",
            1,
        ),
        (
            "let mut a = spot(1); let b = match a.x { 1 => { a } _ => { spot(9) } }; a.x = 5; b.x",
            1,
        ),
        (
            "let mut a = spot(1); let b = { let c = a; c }; a.x = 5; b.x",
            1,
        ),
        (
            "let mut a = spot(1); let mut n = 0; while n < 6 { let old = a; a.x += 1; n += old.x; } n",
            6,
        ),
    ]);
}

#[test]
fn a_struct_in_a_struct_is_copied_too() {
    assert_values(&[
        (
            "let mut a = new Box { at: spot(1), name: \"a\" }; let b = a; a.at.x = 5; b.at.x",
            1,
        ),
        (
            "let mut s = spot(1); let a = new Box { at: s, name: \"a\" }; s.x = 5; a.at.x",
            1,
        ),
        (
            "let a = new Box { at: spot(1), name: \"a\" }; let mut s = a.at; s.x = 5; a.at.x",
            1,
        ),
        (
            "let mut a = new Box { at: spot(1), name: \"a\" }; let s = a.at; a.at.x = 5; s.x",
            1,
        ),
    ]);
}

#[test]
fn a_field_of_a_class_has_its_own() {
    assert_values(&[
        (
            "let mut s = spot(1); let pin = new Pin { at: s }; s.x = 5; pin.at.x",
            1,
        ),
        (
            "let mut s = spot(1); let mut pin = new Pin { at: spot(0) }; pin.at = s; s.x = 5; pin.at.x",
            1,
        ),
        (
            "let mut pin = new Pin { at: spot(1) }; let s = pin.at; pin.at.x = 5; s.x * 10 + pin.at.x",
            15,
        ),
        (
            "let a = new Pin { at: spot(1) }; let mut b = a; b.at.x = 5; a.at.x",
            5,
        ),
    ]);
}

#[test]
fn an_element_of_an_array_has_its_own() {
    assert_values(&[
        (
            "let mut s = spot(1); let all = [s, s]; s.x = 5; all[0].x + all[1].x",
            2,
        ),
        (
            "let mut all = [spot(1), spot(2)]; all[1] = all[0]; all[0].x = 5; all[1].x",
            1,
        ),
        (
            "let mut all = [spot(1)]; let s = all[0]; all[0].x = 5; s.x",
            1,
        ),
        (
            "let mut all = [spot(1)]; let part = all.slice(0, 1); all[0].x = 5; part[0].x",
            1,
        ),
        (
            "let mut all = [spot(1), spot(2)]; all.copy_from(all, 0, 1, 1); all[0].x = 5; all[1].x",
            1,
        ),
        (
            "let mut all = [spot(1)]; let same = all; all[0].x = 5; same[0].x",
            5,
        ),
        (
            "let mut all = [spot(1), spot(2)]; let mut n = 0;
          for s in all { all[0].x = 5; all[1].x = 5; n += s.x; } n",
            6,
        ),
        (
            "let all = [spot(1), spot(2)]; let mut n = 0; for s in all { n += s.x; } n",
            3,
        ),
        (
            "let all = [spot(1), spot(2)]; let mut last = spot(0);
          for s in all { last = s; } last.x = 7; all[1].x",
            2,
        ),
    ]);
}

#[test]
fn an_argument_is_a_copy() {
    let source = "
        pub class World { pub mut pin: Pin, pub mut kept: Spot }
        impl World {
            pub fn push(mut self, at: Spot) -> int { self.pin.at.x = 9; at.x }
            pub fn keep(mut self, at: Spot) { self.kept = at; }
            pub fn start(mut self) -> int { self.push(self.pin.at) }
        }
        pub fn world() -> World { new World { pin: new Pin { at: spot(1) }, kept: spot(0) } }
        pub fn add(at: Spot, more: int) -> int { at.x * 10 + more }
        pub fn grow(pin: Pin) -> int { let mut own = pin; own.at.x += 1; own.at.x }
        pub fn main() -> int {
            let mut world = world();
            let started = world.start();
            let mut mine = spot(3);
            world.keep(mine);
            mine.x = 4;
            let pin = new Pin { at: spot(1) };
            started * 1000 + world.kept.x * 100 + add(pin.at, grow(pin))
        }
    ";
    assert_eq!(run(&[TYPES, source], "main"), Value::Int(1312));
}

#[test]
fn a_return_gives_a_copy() {
    assert_values(&[
        ("let mut a = spot(1); let b = same(a); a.x = 5; b.x", 1),
        ("let mut a = spot(1); let mut b = same(a); b.x = 5; a.x", 1),
        (
            "let a = spot(1); let mut b = a.moved(3); b.x += 1; a.x * 10 + b.x",
            15,
        ),
    ]);
    let global = "
        global mut home: Spot = new Spot { x: 1, y: 0 };
        pub fn read() -> Spot { home }
        pub fn read_it() -> Spot { return home; }
        pub fn main() -> int {
            home = spot(1);
            let mut a = read(); a.x = 5; let mut b = read_it(); b.x = 6;
            let old = home; home.x = 2; home = old; home.x * 10 + old.x
        }
    ";
    assert_eq!(run(&[TYPES, global], "main"), Value::Int(11));
}

#[test]
fn an_option_and_an_enum_hold_their_own() {
    let source = "
        pub enum Shape { Dot(at: Spot), Nothing }
        pub fn main() -> int {
            let mut s = spot(1);
            let some: Spot? = Some(s);
            let dot = Shape::Dot(s);
            s.x = 5;
            let mut out = some!;
            out.x += 1;
            let mut inner = match dot { Shape::Dot(at) => { at } Shape::Nothing => { spot(0) } };
            inner.x += 2;
            let again = match dot { Shape::Dot(at) => { at.x } Shape::Nothing => { 0 } };
            some!.x * 1000 + out.x * 100 + inner.x * 10 + again
        }
    ";
    assert_eq!(run(&[TYPES, source], "main"), Value::Int(1231));
}

#[test]
fn a_lambda_captures_a_copy() {
    let source = "
        pub fn reader(at: Spot) -> fn() -> int { fn() -> int { at.x } }
        pub fn giver(at: Spot) -> fn() -> Spot { fn() -> Spot { at } }
        pub fn main() -> int {
            let mut a = spot(1);
            let read = reader(a);
            let give = giver(a);
            a.x = 5;
            let mut given = give();
            given.x = 7;
            read() * 100 + give().x * 10 + a.x
        }
    ";
    assert_eq!(run(&[TYPES, source], "main"), Value::Int(115));
}

#[test]
fn a_method_with_mut_self_changes_the_place() {
    assert_values(&[
        ("let mut a = spot(1); a.move_by(2); a.x", 3),
        ("let mut a = spot(2); a.add(a); a.sum()", 6),
        (
            "let mut pin = new Pin { at: spot(1) }; pin.at.move_by(2); pin.at.x",
            3,
        ),
        ("let mut all = [spot(1)]; all[0].move_by(2); all[0].x", 3),
        ("let mut a = spot(1); let b = a; a.move_by(2); b.sum()", 1),
        // A path of fields and elements, also through things that a call gives.
        (
            "let mut boxes = [new Box { at: spot(1), name: \"\" }];
             boxes[0].at.move_by(2); boxes[0].at.step(); boxes[0].at.x",
            4,
        ),
        (
            "let mut pins = [new Pin { at: spot(1) }]; let first = pins[0];
             pins[0].at.step(); first.at.x",
            2,
        ),
        (
            "let holder = new Holder<Pin> { item: new Pin { at: spot(1) } };
             let mut pin = holder.get(); pin.at.step(); holder.get().at.x",
            2,
        ),
        // One method calls the next on the same instance, but what it gives is a copy.
        (
            "let mut a = spot(1); let mut b = a.step(); b.step(); a.x * 10 + b.x",
            23,
        ),
    ]);
    let source = "
        pub contract Movable { fn go(mut self); fn at(self) -> int; }
        impl Movable for Spot { fn go(mut self) { self.x += 1; } fn at(self) -> int { self.x } }
        pub fn main() -> int {
            let start = spot(1);
            let mut it: Movable = start;
            it.go();
            start.x * 10 + it.at()
        }
    ";
    assert_eq!(run(&[TYPES, source], "main"), Value::Int(12));
}

#[test]
fn generic_code_copies_structs() {
    let source = "
        pub fn twice<T>(value: T) -> T[] { [value, value] }
        pub fn main() -> int {
            let mut s = spot(1);
            let mut holder = new Holder<Spot> { item: s };
            s.x = 2;
            let first = holder.get();
            holder.put(s);
            s.x = 3;
            let mut out = holder.get();
            out.x = 4;
            let mut two = twice(s);
            two[0].x = 8;
            let pins = twice(new Pin { at: s });
            let mut pin = pins[0];
            pin.at.x = 6;
            first.x * 10000 + holder.get().x * 1000 + two[1].x * 100 + pins[1].at.x * 10 + s.x
        }
    ";
    assert_eq!(run(&[TYPES, source], "main"), Value::Int(12363));
}

#[test]
fn structs_of_a_library_are_copied() {
    let library = compile(&[TYPES]).unwrap();
    let source = "pub fn main() -> int {
        let mut a = spot(1); let b = a; let mut holder = new Holder<Spot> { item: a };
        a.x = 5; let mut c = holder.get(); c.x = 6; holder.item.move_by(1);
        b.x * 100 + holder.item.x * 10 + a.x
    }";
    let module = compile_with(&[source], &[&library]).unwrap();
    assert_eq!(load_and_run(module, library), Value::Int(125));
}

fn load_and_run(module: writ_module::Module, library: writ_module::Module) -> Value {
    let mut runtime = writ_runtime::RuntimeBuilder::new(module)
        .with_library(library)
        .with_host(common::Host::default())
        .build()
        .unwrap();
    let main = runtime.find_method("main").unwrap();
    runtime.call_sync(main, vec![]).unwrap()
}

#[test]
fn nothing_is_copied_that_nobody_could_notice() {
    let copies = |code: &str| {
        let types = "
            pub struct Spot { pub mut x: int }
            pub struct Fixed { pub x: int }
            pub fn spot(x: int) -> Spot { new Spot { x: x } }
            pub fn fixed(x: int) -> Fixed { new Fixed { x: x } }
            pub fn read(at: Spot, more: int) -> int { at.x + more }
        ";
        let module = compile(&[types, code]).unwrap();
        let body = module.method_bodies.last().unwrap();
        let mut code = std::io::Cursor::new(&body.code);
        let mut found = 0;
        while (code.position() as usize) < body.code.len() {
            let instruction = writ_module::Instruction::decode(&mut code).unwrap();
            if let writ_module::Instruction::Mov { r_dst, .. } = instruction {
                let ty = body.register_types[r_dst as usize];
                let ty = writ_module::heap::read_blob(&module.blob_heap, ty).unwrap();
                found += usize::from(ty.len() == 5 && ty[0] == 0x10);
            }
        }
        found
    };
    for (code, wanted) in [
        (
            "pub fn f() -> int { let a = spot(1); let b = a; read(b, 1) }",
            0,
        ),
        (
            "pub fn f() -> int { let mut a = spot(1); a.x = 2; read(a, a.x) }",
            0,
        ),
        ("pub fn f() -> Spot { let mut a = spot(1); a.x = 2; a }", 0),
        (
            "pub fn f() -> Spot { let mut a = spot(1); a = spot(2); a = new Spot { x: 3 }; a }",
            0,
        ),
        ("pub fn f(a: Spot) -> int { let b = a; read(b, b.x) }", 0),
        ("pub fn f(a: Spot) -> Spot { a }", 1),
        (
            "pub fn f(all: Spot[]) -> int { let mut n = 0; for a in all { n += a.x; } n }",
            0,
        ),
        (
            "pub fn f(all: Spot[]) -> int { let mut n = 0; for a in all { n += read(a, 1); } n }",
            1,
        ),
        ("pub fn f(all: Spot[]) -> int { all[0].x + all[1].x }", 0),
        ("pub fn f(all: Spot[]) -> int { read(all[0], 1) }", 1),
    ] {
        assert_eq!(copies(code), wanted, "{code}");
    }
}
