//! Compiles Writ through the whole pipeline and runs it.

use std::collections::VecDeque;

use writ_diagnostics::{FileId, Severity};
use writ_module::Module;
use writ_runtime::{
    GcStats, HostEntities, HostRequest, HostResponse, LogLevel, RequestId, Runtime, RuntimeBuilder,
    RuntimeHost, Shown, Value,
};

/// Compile the files of one program, with the places of the source. Every error of
/// any step is a line of the result.
#[allow(dead_code)] // not every test file needs every helper
pub fn compile(files: &[&str]) -> Result<Module, Vec<String>> {
    compile_with(files, &[])
}

/// Like `compile`, for a program that uses other modules.
pub fn compile_with(files: &[&str], libraries: &[&Module]) -> Result<Module, Vec<String>> {
    let mut asts = vec![];
    for (at, file) in files.iter().enumerate() {
        let file: &'static str = Box::leak(file.to_string().into_boxed_str());
        let (cst, errors) = writ_parser::parse(file);
        if !errors.is_empty() {
            return Err(errors.iter().map(|error| format!("{error:?}")).collect());
        }
        let (ast, errors) = writ_compiler::lower(cst.expect("a program without errors"));
        if !errors.is_empty() {
            return Err(errors.iter().map(|error| format!("{error:?}")).collect());
        }
        asts.push((FileId(at as u32), ast, file));
    }
    let trees: Vec<_> = asts.iter().map(|(id, ast, _)| (*id, ast)).collect();
    let sources: Vec<_> = asts.iter().map(|(id, _, file)| (*id, *file)).collect();
    let paths: Vec<_> = asts.iter().map(|(id, ..)| (*id, "main.writ")).collect();
    let errors = |found: Vec<writ_diagnostics::Diagnostic>| {
        let found = found
            .into_iter()
            .filter(|one| one.severity == Severity::Error);
        let found: Vec<_> = found.map(|one| one.message).collect();
        if found.is_empty() { Ok(()) } else { Err(found) }
    };

    let (resolved, found) = writ_compiler::resolve::resolve(&trees, &paths, libraries);
    errors(found)?;
    let (typed, interner, _, found) = writ_compiler::check::typecheck(resolved, &trees, libraries);
    errors(found)?;
    let conditions = Default::default();
    let bytes = writ_compiler::emit::emit_bodies_with_libraries(
        &typed,
        &interner,
        &trees,
        true,
        &sources,
        &conditions,
        libraries,
    )
    .map_err(|found| found.into_iter().map(|one| one.message).collect::<Vec<_>>())?;
    Ok(Module::from_bytes(&bytes).expect("a compiled module can be read"))
}

/// Confirms everything and keeps the numbers that the program gives to functions of the
/// host, and what is logged.
#[derive(Default)]
pub struct Host {
    pub numbers: Vec<i64>,
    pub said: Vec<String>,
    pub errors: Vec<String>,
    pub entities: HostEntities,
    /// What to select in the next choices. Without one, none is selected.
    pub select: VecDeque<Option<i64>>,
    /// The choices: the kind and its options.
    pub shown: Vec<(Shown, Vec<Shown>)>,
}

impl RuntimeHost for Host {
    fn on_request(&mut self, _: RequestId, request: &HostRequest) -> HostResponse {
        if let Some(answer) = self.entities.answer(request) {
            return answer;
        }
        match request {
            HostRequest::ExternCall { args, .. } => {
                let numbers = args.iter().filter_map(|value| match value {
                    Value::Int(number) => Some(*number),
                    _ => None,
                });
                self.numbers.extend(numbers);
                HostResponse::Value(Value::Void)
            }
            HostRequest::Choice { kind, options, .. } => {
                self.shown.push((kind.clone(), options.clone()));
                let selected = self.select.pop_front().flatten();
                HostResponse::Value(selected.map_or(Value::Void, Value::Int))
            }
            _ => HostResponse::Confirmed,
        }
    }

    fn on_log(&mut self, level: LogLevel, message: &str) {
        let into = match level {
            LogLevel::Error => &mut self.errors,
            _ => &mut self.said,
        };
        into.push(message.to_string());
    }

    fn held_values(&self) -> Vec<Value> {
        self.entities.held_values()
    }

    fn on_gc_complete(&mut self, _: &GcStats) {}
}

/// A runtime with this program loaded.
#[allow(dead_code)] // not every test file runs its programs
pub fn load(files: &[&str]) -> Runtime<Host> {
    let module = compile(files).expect("the program compiles");
    RuntimeBuilder::new(module)
        .with_host(Host::default())
        .build()
        .expect("the module loads")
}

/// What a function without parameters returns.
#[allow(dead_code)] // as above
pub fn run(files: &[&str], function: &str) -> Value {
    let mut runtime = load(files);
    let method = runtime
        .find_method(function)
        .expect("the function is there");
    runtime
        .call_sync(method, vec![])
        .unwrap_or_else(|crash| panic!("{function} crashed: {}", crash.format_stacktrace()))
}
