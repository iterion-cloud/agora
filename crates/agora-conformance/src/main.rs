//! `agora-conformance <file>`: checks the relay that the file names.

use agora_conformance::{
    bench::Tokens,
    checks::{NOT_CHECKED, run},
    wire::Http,
};
use serde::Deserialize;
use std::{env, fs, process::ExitCode};

/// The file: where the relay is, and who asks.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Target {
    address: String,
    tokens: Tokens,
}

fn check(path: &str) -> Result<bool, String> {
    let file = fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    // The place alone: the message could repeat a token.
    let target: Target = serde_json::from_slice(&file).map_err(|e| {
        let (line, column) = (e.line(), e.column());
        format!("{path}: not the file of docs/conformance.md, at line {line}, column {column}")
    })?;
    let relay = Http::new(&target.address)?;
    let results = run(&relay, &target.tokens)?;
    let failed = results.iter().filter(|(_, result)| result.is_err()).count();
    for (name, result) in &results {
        match result {
            Ok(()) => println!("ok      {name}"),
            Err(why) => println!("FAILED  {name}\n        {why}"),
        }
    }
    println!("\nNot checked here:");
    NOT_CHECKED.iter().for_each(|what| println!("- {what}"));
    if target.tokens.off.is_none() {
        println!("- an organisation where Agora is off: the file has no token for it");
    }
    println!("\n{} of {} checks pass", results.len() - failed, results.len());
    Ok(failed == 0)
}

fn main() -> ExitCode {
    let args: Vec<_> = env::args().skip(1).collect();
    let [path] = &args[..] else {
        eprintln!("usage: agora-conformance <file>, see docs/conformance.md");
        return ExitCode::from(2);
    };
    match check(path) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(why) => {
            eprintln!("agora-conformance: {why}");
            ExitCode::from(2)
        }
    }
}
