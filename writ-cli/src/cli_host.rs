/// CliHost: RuntimeHost implementation for developer-facing CLI use.
///
/// Annotates all host interactions with type-tagged prefixes:
/// - [say] for extern "say" calls
/// - [choice] for choices (auto-selects 0 in non-interactive mode)
/// - [entity:spawn] for entity spawn requests
/// - [entity:destroy] for entity destroy requests
/// - [extern] for all other extern calls
///
/// # String Arguments in say()
///
/// FIX-03: String arguments are now correctly displayed via `HostRequest::ExternCall::display_args`.
/// The runtime pre-resolves `Value::Ref` args through the GC heap before issuing the request,
/// so `display_args` always contains actual string content. CliHost uses `display_args` for
/// say() output instead of `format_value()`, which produced `<string>` placeholders for Ref args.
use writ_module::{Module, heap::read_string};
use writ_runtime::{
    GcStats, HostEntities, HostRequest, HostResponse, LogLevel, RequestId, RuntimeHost, Shown,
    Value,
};

/// A RuntimeHost implementation for CLI use with annotated output.
pub struct CliHost {
    /// Extern function names from the module's ExternDef table (0-indexed, parallel to extern_defs).
    extern_names: Vec<String>,
    /// Whether to prompt interactively for choices.
    interactive: bool,
    /// Whether to emit verbose diagnostics.
    verbose: bool,
    /// Count of on_request calls (approximate request volume tracking).
    request_count: u64,
    entities: HostEntities,
}

impl CliHost {
    /// Create a CliHost by extracting extern names from the module.
    ///
    /// The `module` reference is used only during construction to build the extern name table.
    pub fn new(module: &Module, interactive: bool, verbose: bool) -> Self {
        let extern_names = module
            .extern_defs
            .iter()
            .map(|ed| {
                read_string(&module.string_heap, ed.name)
                    .unwrap_or("?")
                    .to_string()
            })
            .collect();

        CliHost {
            extern_names,
            interactive,
            verbose,
            request_count: 0,
            entities: HostEntities::default(),
        }
    }

    /// Format a Value for display in say() output.
    ///
    /// Int, Float, Bool print their values directly.
    /// Ref prints a placeholder — see module-level doc comment for the known limitation.
    fn format_value(v: &Value) -> String {
        match v {
            Value::Int(i) => i.to_string(),
            Value::Float(f) => f.to_string(),
            Value::Bool(b) => b.to_string(),
            // Cannot dereference heap ref from host — print placeholder
            Value::Ref(_) => "<string>".to_string(),
            Value::Void => "void".to_string(),
            Value::Entity(e) => format!("<entity@{}>", e.index),
            Value::Component { entity, .. } => format!("<component of entity@{}>", entity.index),
            Value::Struct { type_idx, .. } => format!("<struct@{}>", type_idx),
        }
    }

    /// Resolve an extern_idx MetadataToken to a function name.
    ///
    /// The token layout is: bits 31-24 = table_id (16 for ExternDef), bits 23-0 = 1-based row.
    fn resolve_extern_name(&self, extern_idx: u32) -> &str {
        let row_1based = (extern_idx & 0x00FF_FFFF) as usize;
        if row_1based == 0 {
            return "?";
        }
        let idx = row_1based - 1; // convert to 0-based
        self.extern_names
            .get(idx)
            .map(|s| s.as_str())
            .unwrap_or("?")
    }

    /// Show the options of a basic choice and select one: the first, if nobody can answer.
    fn choose(&self, options: &[Shown]) -> HostResponse {
        for (at, option) in options.iter().enumerate() {
            let (_, text) = option.text("label").unwrap_or_default();
            println!("[choice] {at}: {text}");
        }
        if options.is_empty() {
            return HostResponse::Value(Value::Void);
        }
        let mut line = String::new();
        if self.interactive {
            eprint!("[choice] Enter selection: ");
            if std::io::stdin().read_line(&mut line).is_ok() {
                let selected = line.trim().parse().unwrap_or(0);
                return HostResponse::Value(Value::Int(selected));
            }
        }
        println!("[choice] auto-selecting 0");
        HostResponse::Value(Value::Int(0))
    }

    /// Print execution statistics to stderr (only when verbose).
    pub fn print_stats(&self) {
        if self.verbose {
            eprintln!("[stats] requests={}", self.request_count);
        }
    }
}

impl RuntimeHost for CliHost {
    fn on_request(&mut self, _id: RequestId, req: &HostRequest) -> HostResponse {
        self.request_count += 1;

        match req {
            HostRequest::EntitySpawn { entity_type, .. } => {
                let (module, row) = (entity_type.module_idx, entity_type.type_def_idx);
                println!("[entity:spawn] type={module}:{row}");
            }
            HostRequest::DestroyEntity { entity, .. } => println!(
                "[entity:destroy] entity={}:{}",
                entity.index, entity.generation
            ),
            _ => {}
        }
        if let Some(answer) = self.entities.answer(req) {
            return answer;
        }
        match req {
            HostRequest::ExternCall {
                extern_idx,
                args,
                display_args,
                ..
            } => {
                let name = self.resolve_extern_name(*extern_idx);

                match name {
                    "say" => {
                        // say(speaker, text) — spec §1.27.4
                        let speaker = display_args.first().cloned().unwrap_or_default();
                        let text = if display_args.len() > 1 {
                            display_args[1].clone()
                        } else {
                            args.get(1).map(Self::format_value).unwrap_or_default()
                        };
                        println!("[say] {speaker}: {text}");
                        HostResponse::Value(Value::Void)
                    }
                    "say_localized" => {
                        // say_localized(speaker, key, fallback) — spec §1.29.4
                        let speaker = display_args.first().cloned().unwrap_or_default();
                        let text = if display_args.len() > 2 {
                            display_args[2].clone()
                        } else {
                            args.get(2).map(Self::format_value).unwrap_or_default()
                        };
                        println!("[say] {speaker}: {text}");
                        HostResponse::Value(Value::Void)
                    }
                    // Leveled log:: namespace — compiler-injected ExternDef rows
                    "log::trace" => {
                        let msg = display_args.first().cloned().unwrap_or_default();
                        self.on_log(LogLevel::Trace, &msg);
                        HostResponse::Value(Value::Void)
                    }
                    "log::debug" => {
                        let msg = display_args.first().cloned().unwrap_or_default();
                        self.on_log(LogLevel::Debug, &msg);
                        HostResponse::Value(Value::Void)
                    }
                    "log::info" => {
                        let msg = display_args.first().cloned().unwrap_or_default();
                        self.on_log(LogLevel::Info, &msg);
                        HostResponse::Value(Value::Void)
                    }
                    "log::warn" => {
                        let msg = display_args.first().cloned().unwrap_or_default();
                        self.on_log(LogLevel::Warn, &msg);
                        HostResponse::Value(Value::Void)
                    }
                    "log::error" => {
                        let msg = display_args.first().cloned().unwrap_or_default();
                        self.on_log(LogLevel::Error, &msg);
                        HostResponse::Value(Value::Void)
                    }
                    other => {
                        println!("[extern] {other}()");
                        HostResponse::Value(Value::Void)
                    }
                }
            }

            HostRequest::Choice { kind, options, .. } => match kind.must_be_basic() {
                Ok(()) => self.choose(options),
                Err(error) => HostResponse::Error(error),
            },

            _ => HostResponse::Confirmed,
        }
    }

    fn on_log(&mut self, level: LogLevel, message: &str) {
        let prefix = match level {
            LogLevel::Trace => "TRACE",
            LogLevel::Debug => "DEBUG",
            LogLevel::Info => "INFO",
            LogLevel::Warn => "WARN",
            LogLevel::Error => "ERROR",
        };
        eprintln!("[{prefix}] {message}");
    }

    fn held_values(&self) -> Vec<Value> {
        self.entities.held_values()
    }

    fn on_gc_complete(&mut self, stats: &GcStats) {
        if self.verbose {
            eprintln!(
                "[gc] freed={} traced={} heap_before={} heap_after={}",
                stats.objects_freed, stats.objects_traced, stats.heap_before, stats.heap_after,
            );
        }
    }
}

// ─── Unit tests ────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use writ_module::{Module, heap::intern_string};
    use writ_runtime::{HostRequest, RequestId, TaskId, Value};

    /// Build a minimal Module containing one extern def named `name`.
    fn module_with_extern(name: &str) -> Module {
        let mut m = Module::new();
        // Intern the extern name into the string heap
        let name_offset = intern_string(&mut m.string_heap, name);
        m.extern_defs.push(writ_module::tables::ExternDefRow {
            name: name_offset,
            signature: 0,
            import_name: 0,
            flags: 0,
        });
        m
    }

    #[test]
    fn test_cli_host_extern_call_say_returns_void() {
        let module = module_with_extern("say");
        let mut host = CliHost::new(&module, false, false);
        // ExternDef table_id=16, row=1 => token 0x10000001
        let extern_tok: u32 = (16u32 << 24) | 1;
        // say(speaker, text) — spec §1.27.4
        let req = HostRequest::ExternCall {
            task_id: TaskId::new(0, 0),
            extern_idx: extern_tok,
            args: vec![Value::Int(0), Value::Int(42)],
            display_args: vec!["0".to_string(), "42".to_string()],
        };
        match host.on_request(RequestId(0), &req) {
            HostResponse::Value(Value::Void) => {}
            other => panic!("expected Value(Void), got {:?}", other),
        }
    }

    #[test]
    fn test_cli_host_choice_auto_returns_zero() {
        let module = Module::new();
        let mut host = CliHost::new(&module, false, false);
        let mut choose = |type_name: &str, count: usize| {
            let shown = |type_name: &str| Shown {
                type_name: type_name.to_string(),
                type_args: Some(Vec::new()),
                fields: vec![],
            };
            let request = HostRequest::Choice {
                task_id: TaskId::new(0, 0),
                kind: shown(type_name),
                options: vec![shown("writ::ChoiceOpt"); count],
            };
            host.on_request(RequestId(0), &request)
        };
        for (type_name, count, expected) in [
            ("writ::Choice", 2, Some(Value::Int(0))),
            ("writ::Choice", 0, Some(Value::Void)),
            ("WithReasons", 2, None),
        ] {
            match (choose(type_name, count), expected) {
                (HostResponse::Value(value), Some(expected)) => assert_eq!(value, expected),
                (HostResponse::Error(_), None) => {}
                (other, _) => panic!("{type_name} with {count}: {other:?}"),
            }
        }
    }

    #[test]
    fn test_cli_host_entity_spawn_returns_a_handle() {
        let module = Module::new();
        let mut host = CliHost::new(&module, false, false);
        let req = HostRequest::EntitySpawn {
            task_id: TaskId::new(0, 0),
            entity_type: writ_runtime::EntityType::new(1, 4),
            fields: vec![],
            components: vec![],
        };
        match host.on_request(RequestId(0), &req) {
            HostResponse::EntityHandle(_) => {}
            other => panic!("expected EntityHandle, got {:?}", other),
        }
    }

    #[test]
    fn test_cli_host_unknown_extern_returns_void() {
        let module = module_with_extern("some_extern");
        let mut host = CliHost::new(&module, false, false);
        let extern_tok: u32 = (16u32 << 24) | 1;
        let req = HostRequest::ExternCall {
            task_id: TaskId::new(0, 0),
            extern_idx: extern_tok,
            args: vec![],
            display_args: vec![],
        };
        match host.on_request(RequestId(0), &req) {
            HostResponse::Value(Value::Void) => {}
            other => panic!("expected Value(Void), got {:?}", other),
        }
    }

    #[test]
    fn test_resolve_extern_name_first_entry() {
        let module = module_with_extern("greet");
        let host = CliHost::new(&module, false, false);
        let extern_tok: u32 = (16u32 << 24) | 1;
        assert_eq!(host.resolve_extern_name(extern_tok), "greet");
    }

    #[test]
    fn test_resolve_extern_name_out_of_range() {
        let module = Module::new(); // no extern defs
        let host = CliHost::new(&module, false, false);
        let extern_tok: u32 = (16u32 << 24) | 99;
        assert_eq!(host.resolve_extern_name(extern_tok), "?");
    }

    #[test]
    fn test_on_log_uppercase_format_arms_compile() {
        // Verify that the log::level match arms compile and call on_log with the correct variant.
        // We test via on_request with log::* extern names registered in the module.
        let make_host = |name: &str| -> CliHost {
            let module = module_with_extern(name);
            CliHost::new(&module, false, false)
        };

        let extern_tok: u32 = (16u32 << 24) | 1;
        let make_req = |tok: u32| HostRequest::ExternCall {
            task_id: TaskId::new(0, 0),
            extern_idx: tok,
            args: vec![],
            display_args: vec!["test message".to_string()],
        };

        // Each log level extern name must return Value(Void)
        for level_name in &[
            "log::trace",
            "log::debug",
            "log::info",
            "log::warn",
            "log::error",
        ] {
            let mut host = make_host(level_name);
            let req = make_req(extern_tok);
            match host.on_request(RequestId(0), &req) {
                HostResponse::Value(Value::Void) => {}
                other => panic!("expected Value(Void) for {}, got {:?}", level_name, other),
            }
        }
    }
}
