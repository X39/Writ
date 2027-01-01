//! `writ run` goes on until the script is done, or says why it is not.

mod common;

use std::process::{Command, Output};

/// Compile a program and run it with the command.
fn run(name: &str, source: &str) -> Output {
    let module = common::compile(&[source]).unwrap_or_else(|errors| panic!("{errors:?}"));
    let file = std::env::temp_dir().join(format!("writ-run-{}-{name}.writc", std::process::id()));
    std::fs::write(&file, module.to_bytes().unwrap()).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_writ"));
    let output = command.arg("run").arg(&file).output().unwrap();
    std::fs::remove_file(&file).unwrap();
    output
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn a_script_runs_to_its_end() {
    let output = run(
        "end",
        "fn said(text: string) { log::info(text); }
         fn rest(rounds: int) -> int {
             if rounds == 0 { return 0; }
             let next = spawn rest(rounds - 1);
             return 1 + join next;
         }
         pub fn main() {
             let all = spawn rest(20);
             said(\"before\");
             let number = join all;
             said($\"after {number}\");
         }",
    );
    let told = text(&output.stdout) + &text(&output.stderr);
    for expected in ["before", "after 20"] {
        assert!(told.contains(expected), "{expected}: {told}");
    }
    assert!(output.status.success(), "{}", text(&output.stderr));
}

#[test]
fn a_crash_is_an_error_of_the_command() {
    let output = run(
        "crash",
        "pub fn main() { let none: int? = null; let number = none!; }",
    );
    assert_eq!(output.status.code(), Some(1));
    let errors = text(&output.stderr);
    assert!(errors.contains("`main` did not finish"), "{errors}");
}
