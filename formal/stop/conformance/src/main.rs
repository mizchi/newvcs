//! The design of `formal/stop/StopConnect.tla` as the oracle for nv: idealis-connect walks the
//! model's graph, hands each command to `Nv`, which runs it with the nv binary against a local
//! server, and compares what nv then shows with what the model says it is to show.
//!
//!   NV=target/release/nv NV_SERVER=http://localhost:8799 [CONFIG=StopConnectWide] [SEED=n] cargo run --release --manifest-path formal/stop/conformance/Cargo.toml [cases]
mod model;
mod nv;

use idealis_connect::{Generator, Plan, TestStatus, tla::SafetyBounds};

fn main() -> Result<(), Box<dyn std::error::Error>> {
  let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
  let read = |name: &str| std::fs::read_to_string(dir.join(name));
  let source = flattened(&read("StopCore.tla")?, &read("StopConnect.tla")?);
  let bounds = SafetyBounds { max_states: 5_000_000, max_depth: 400, max_work: 200_000_000_000, max_temporal_nodes: None };
  // The configuration, by name: `StopConnect` when none is given.
  let name = std::env::var("CONFIG").unwrap_or_else(|_| "StopConnect".into());
  let config = read(&format!("{name}.cfg"))?;
  // The graph takes minutes to build: kept beside the build, under a hash of what it is built of.
  let mut hash = std::collections::hash_map::DefaultHasher::new();
  // And of how it is built: the graph is the model's with states nothing observed tells apart as one.
  std::hash::Hash::hash(&(&source, &config, "bisimulation-1, labels on edges"), &mut hash);
  let cached = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("target/oracle-{:x}.json", std::hash::Hasher::finish(&hash)));
  let model: idealis_core::FiniteModel = match std::fs::read(&cached) {
    Ok(bytes) => serde_json::from_slice(&bytes)?,
    Err(_) => {
      let model = model::finite_model(&source, &config, bounds)?;
      std::fs::write(&cached, serde_json::to_vec(&model)?)?;
      model
    }
  };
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
  if let Some(reason) = &report.result.reason {
    println!("  why: {reason}");
  }
  if report.result.status != TestStatus::Passed {
    if let Some(found) = &report.counterexample {
      println!("{:?} after {} steps", found.status, found.checked_steps);
      println!("  nv:    {}", short(&found.actual));
      for expected in &found.expected {
        println!("  model: {}", short(expected));
      }
    }
    for (i, action) in report.counterexample_actions.iter().flatten().enumerate() {
      println!("  step {}: {}", i + 1, short(action));
    }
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

/// A value as one line: `a1` for a content, `<a1|b1>` for a line with both versions.
fn short(value: &idealis_core::Value) -> String {
  use idealis_core::Value as V;
  match value {
    V::List(items) => match &items[..] {
      [V::String(who), V::Int(n)] => format!("{who}{n}"),
      [V::String(m), o, t] if m == "M" => format!("<{}|{}>", short(o), short(t)),
      _ => format!("[{}]", items.iter().map(short).collect::<Vec<_>>().join(" ")),
    },
    V::Record(fields) => fields.iter().map(|(k, v)| format!("{k}={}", short(v))).collect::<Vec<_>>().join(" "),
    V::String(s) => s.clone(),
    V::Int(n) => n.clone(),
    V::Bool(b) => b.to_string(),
    other => format!("{other:?}"),
  }
}
