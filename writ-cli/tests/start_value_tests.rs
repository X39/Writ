//! Constants and global variables start with their values (spec 1.7.3, 1.23.1, 2.16.5).

mod common;

use common::{Host, compile, compile_with, run};
use writ_runtime::{
    HostRequest, HostResponse, LogLevel, NullHost, RequestId, Runtime, RuntimeBuilder,
    RuntimeError, RuntimeHost, Value,
};

fn build(files: &[&str]) -> Result<Runtime<Host>, RuntimeError> {
    let module = compile(files).unwrap_or_else(|errors| panic!("{errors:?}"));
    let builder = RuntimeBuilder::new(module).with_host(Host::default());
    builder.with_gc().build()
}

fn refused(source: &str) -> String {
    match build(&[source]) {
        Err(RuntimeError::LoadError(message)) => message,
        Err(other) => panic!("{other:?}"),
        Ok(_) => panic!("it loads: {source}"),
    }
}

#[test]
fn constants_have_their_values() {
    let source = "
        // Constants may be written in any order.
        const TWICE: int = BASE * 2;
        const BASE: int = 20 + 1;
        const NAME: string = \"wolf\";
        const SPEED: float = -1.5;
        const OPEN: bool = !false;
        const NOBODY: int? = null;
        const SOMEBODY: int? = Option::Some(7);
        struct Spot { mut x: int, y: int }
        const HOME: Spot = new Spot { x: BASE, y: 2 };
        enum Mood { Calm, Angry(by: int) }
        const MOOD: Mood = Mood::Angry(3);
        pub fn main() -> int {
            if NAME != \"wolf\" || SPEED != -1.5 || !OPEN { return 1; }
            if NOBODY != null || SOMEBODY! != 7 { return 2; }
            let mut spot = HOME;
            spot.x = 5;
            if HOME.x != 21 || HOME.y != 2 { return 3; }
            let anger = match MOOD { Mood::Angry(by) => { by } _ => { 0 } };
            return TWICE * 10 + anger;
        }
    ";
    assert_eq!(run(&[source], "main"), Value::Int(423));
}

#[test]
fn a_variable_starts_with_any_expression() {
    let source = "
        extern fn tell(number: int);
        class Log { mut lines: int[] = [], on create { self.lines.resize(self.lines.len() + 1); self.lines[self.lines.len() - 1] = made; made += 1; } }
        entity Shop { mut stock: int = 4, on create { tell(self.stock); } }
        struct Spot { mut x: int }
        fn squares(to: int) -> int[] {
            let mut all: int[] = [];
            for n in 0..to { all.resize(all.len() + 1); all[all.len() - 1] = n * n; }
            return all;
        }
        fn slow() -> int { let task = spawn half(); return join task; }
        fn half() -> int { return 21; }
        global mut made: int = 3;
        global mut log: Log = new Log {};
        global mut numbers: int[] = squares(LENGTH);
        global mut last: int = numbers[LENGTH - 1];
        global mut shop: Entity = new Shop {};
        global mut next: fn() -> int = fn() -> int { later };
        global mut later: int = slow();
        global mut maybe: int? = Option::Some(last);
        global mut nothing: int? = null;
        global mut spot: Spot = new Spot { x: last };
        global mut name: string = \"a\" + \"b\";
        const LENGTH: int = 5;
        pub fn main() -> int {
            if made != 4 || log.lines[0] != 3 || numbers.len() != 5 || last != 16 { return 1; }
            if !Entity.isAlive(shop) || next() != 21 || maybe! != 16 || nothing != null { return 2; }
            spot.x += 1;
            last = 1;
            if spot.x != 17 || name != \"ab\" || last != 1 { return 3; }
            return 100;
        }
    ";
    let mut runtime = build(&[source]).unwrap();
    // Everything has happened before anybody calls the program.
    assert_eq!(runtime.host().numbers, [4]);
    assert_eq!(runtime.task_count(), 0);
    runtime.collect_garbage();
    let main = runtime.find_method("main").unwrap();
    for _ in 0..2 {
        let result = runtime.call_sync(main, vec![]);
        // The second time, the program has changed its variables.
        let wanted = if runtime.task_count() == 1 { 100 } else { 1 };
        assert_eq!(
            result.map_err(|crash| crash.message),
            Ok(Value::Int(wanted))
        );
    }
}

/// The modules start after those that they use, and each with its own variables.
#[test]
fn a_library_starts_first() {
    let library = "
        global mut count: int = 40;
        pub fn take() -> int { count += 1; return count; }
    ";
    let library = compile(&[library]).unwrap();
    let main = "
        global mut first: int = take();
        global mut second: int = take();
        pub fn main() -> int { return first * 1000 + second * 10 + take() - 40; }
    ";
    let module = compile_with(&[main], &[&library]).unwrap_or_else(|errors| panic!("{errors:?}"));
    let builder = RuntimeBuilder::new(module).with_library(library);
    let mut runtime = builder.build().unwrap();
    let main = runtime.find_method("main").unwrap();
    let result = runtime.call_sync(main, vec![]);
    assert_eq!(result.map_err(|crash| crash.message), Ok(Value::Int(41423)));
}

#[test]
fn a_start_value_that_cannot_be_worked_out_is_an_error() {
    let known = "the value of a constant must be known while compiling";
    for (code, expected) in [
        ("fn f() -> int { 1 } const A: int = f();", known),
        ("global mut b: int = 1; const A: int = b;", known),
        ("class C {} const A: C = new C {};", known),
        ("const A: int = B; const B: int = A + 1;", known),
        ("const A: int = A;", known),
        ("const ZERO: int = 0; const A: int = 1 / 0;", known),
        ("const A: int = \"a\";", "mismatch"),
        ("global mut a: int = \"a\";", "mismatch"),
        (
            "global mut a: int = b; global mut b: int = 1;",
            "`b` has no value yet",
        ),
        ("global mut a: int = a + 1;", "`a` has no value yet"),
    ] {
        let errors = compile(&[code]).expect_err(code);
        assert_eq!(errors.len(), 1, "{code}: {errors:?}");
        assert!(errors[0].contains(expected), "{code}: {errors:?}");
    }
}

#[test]
fn a_module_whose_start_values_fail_does_not_load() {
    let early = "
        fn read() -> int { return b; }
        global mut a: int = read();
        global mut b: int = 1;
    ";
    let message = refused(early);
    assert!(message.contains("global `a`"), "{message}");
    assert!(
        message.contains("`b` is used before it has its start value"),
        "{message}"
    );

    let write = "
        fn write() -> int { b = 2; return 1; }
        global mut a: int = write();
        global mut b: int = 1;
    ";
    assert!(refused(write).contains("`b` is used before"));

    let crash = "
        fn read(all: int[]) -> int { return all[3]; }
        const ALL: int[] = [1];
        global mut a: int = read(ALL);
    ";
    let message = refused(crash);
    assert!(
        message.contains("global `a`") && message.contains("read"),
        "{message}"
    );
}

/// A host that answers later.
struct Slow;

impl RuntimeHost for Slow {
    fn on_request(&mut self, _: RequestId, _: &HostRequest) -> HostResponse {
        HostResponse::Suspend
    }

    fn on_log(&mut self, _: LogLevel, _: &str) {}

    fn debug_enabled(&self) -> bool {
        true
    }
}

#[test]
fn a_start_value_cannot_wait_for_the_host() {
    let source = "
        extern fn ask() -> int;
        global mut a: int = 1;
        global mut b: int = ask();
    ";
    let module = compile(&[source]).unwrap();
    let builder = RuntimeBuilder::new(module).with_host(Slow);
    match builder.build() {
        Err(RuntimeError::LoadError(message)) => {
            assert!(message.contains("global `b`"), "{message}");
            assert!(message.contains("waits"), "{message}");
        }
        other => panic!("{:?}", other.map(|_| ())),
    }
}

#[test]
fn a_listing_keeps_the_start_values() {
    let source = "
        const A: int = 4;
        global mut b: int = A + 1;
        pub fn main() -> int { return A * 10 + b; }
    ";
    let module = compile(&[source]).unwrap();
    // The places in the source are comments, which the assembler does not read.
    let listing = writ_assembler::disassemble(&module);
    let lines = listing
        .lines()
        .map(|line| line.split("  ;").next().unwrap());
    let listing = lines.collect::<Vec<_>>().join("\n");
    let module = writ_assembler::assemble(&listing).unwrap_or_else(|errors| panic!("{errors:?}"));
    let mut runtime: Runtime<NullHost> = RuntimeBuilder::new(module).build().unwrap();
    let main = runtime.find_method("main").unwrap();
    let result = runtime.call_sync(main, vec![]);
    assert_eq!(result.map_err(|crash| crash.message), Ok(Value::Int(45)));
}

/// Load a program that may use so many instructions for its start values.
fn build_within(source: &str, instructions: u64) -> Result<Runtime<Host>, String> {
    let module = compile(&[source]).unwrap_or_else(|errors| panic!("{errors:?}"));
    let builder = RuntimeBuilder::new(module).with_host(Host::default());
    let built = builder.with_gc().with_start_limit(instructions).build();
    built.map_err(|error| error.to_string())
}

#[test]
fn a_start_value_that_never_ends_is_stopped() {
    let loops = [
        "fn never() -> int { while true { } 1 }",
        "fn never() -> int { never() + 1 }",
        "fn never() -> int { let mut n = 0; while true { n = one(); } n }",
        "fn never() -> int { let mut n = 0; atomic { while true { n += 1; } } n }",
        "fn never() -> int { defer { while true { } } 1 }",
        "fn never() -> int { let list = [1]; defer { while true { } } list[4] }",
        "fn wait() { while true { } } fn never() -> int { let task = spawn wait(); join task; 1 }",
        "extern fn greet(who: Entity);
         entity Guard { number: int = 1 }
         impl Speaker for Guard { fn speaker_name(self) -> string { while true { } \"a\" } }
         fn never() -> int { greet(new Guard {}); 1 }",
    ];
    for never in loops {
        let source = format!(
            "{never} fn one() -> int {{ 1 }}
             global mut first: int = one(); global mut second: int = never();"
        );
        let error = build_within(&source, 20_000).err().expect(never);
        assert!(
            error.contains("`second`") && error.contains("more instructions"),
            "{never}: {error}"
        );
    }
}

#[test]
fn the_limit_is_for_all_start_values_and_not_for_the_program() {
    let source = "
        extern fn tell(number: int);
        fn sum(to: int) -> int { let mut sum = 0; for n in 0..to { sum += n; } sum }
        global mut first: int = sum(20);
        global mut second: int = sum(20);
        pub fn main() -> int { sum(1000) + first + second }
    ";
    // As many as it needs, and one less.
    let enough = (1..5000).find(|&limit| build_within(source, limit).is_ok());
    let enough = enough.expect("it ends");
    let error = build_within(source, enough - 1).err().unwrap();
    assert!(error.contains("`second`"), "{error}");
    let first = (1..enough).find(|&limit| {
        let error = build_within(source, limit).err().unwrap();
        error.contains("`second`")
    });
    assert!(first.unwrap() * 2 <= enough + 2, "{first:?} of {enough}");

    let mut runtime = build_within(source, enough).unwrap();
    let main = runtime.find_method("main").unwrap();
    let value = runtime.call_sync(main, vec![]).unwrap();
    assert_eq!(value, Value::Int(499_500 + 190 * 2));
}
