//! The design of `formal/stop/StopConnect.tla` as the oracle for nv: idealis-connect walks the
//! model's graph, hands each command to `Nv`, which runs it with the nv binary against a local
//! server, and compares what nv then shows with what the model says it is to show.
//!
//!   NV=target/release/nv NV_SERVER=http://localhost:8799 cargo run --release --manifest-path formal/stop/conformance/Cargo.toml [cases]
mod model;
mod nv;

use idealis_connect::{Generator, Plan, TestStatus, tla::SafetyBounds};

fn main() -> Result<(), Box<dyn std::error::Error>> {
  let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
  let read = |name: &str| std::fs::read_to_string(dir.join(name));
  let source = flattened(&read("StopCore.tla")?, &read("StopConnect.tla")?);
  let bounds = SafetyBounds { max_states: 5_000_000, max_depth: 400, max_work: 200_000_000_000, max_temporal_nodes: None };
  let model = model::finite_model(&source, &read("StopConnect.cfg")?, bounds)?;
  let edges: usize = model.states.iter().map(|s| s.transitions.len()).sum();
  println!("{} states, {edges} transitions", model.states.len());
  let cases = std::env::args().nth(1).and_then(|n| n.parse().ok()).unwrap_or(32);
  let plan = Plan {
    generator: Generator::from_finite_model(&model, "1", 1, 12)?,
    seed: std::env::var("SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(1),
    cases,
    max_attempts: cases * 4,
    max_shrink_checks: 64,
    max_work: 10_000_000,
  };
  let mut driver = nv::Nv::new()?;
  let report = idealis_connect::tla::check(&model, plan, &mut driver)?;
  println!("{} cases: {:?}", report.result.cases, report.result.status);
  if report.result.status != TestStatus::Passed {
    println!("{:#?}", report.counterexample);
    println!("actions: {:?}", report.counterexample_actions);
    std::process::exit(1);
  }
  Ok(())
}

/// idealis-connect compiles one module: StopConnect with what it extends of StopCore written in.
fn flattened(core: &str, connect: &str) -> String {
  let body = core.split_once("CONSTANTS P").map(|(_, rest)| rest).unwrap_or(core);
  let body = body.rsplit_once("=====").map(|(defs, _)| defs).unwrap_or(body);
  let body = body.trim_end_matches('=');
  connect.replacen("EXTENDS StopCore", &format!("EXTENDS Naturals, Sequences, FiniteSets\n\nCONSTANTS P\n{body}"), 1)
}
