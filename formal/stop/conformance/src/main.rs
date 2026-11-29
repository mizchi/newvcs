//! For now: the size of the oracle's graph.
mod model;
use idealis_connect::tla::SafetyBounds;

fn main() -> Result<(), Box<dyn std::error::Error>> {
  let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
  let read = |name: &str| std::fs::read_to_string(dir.join(name));
  let source = flattened(&read("StopCore.tla")?, &read("StopConnect.tla")?);
  let bounds = SafetyBounds { max_states: 5_000_000, max_depth: 400, max_work: 200_000_000_000, max_temporal_nodes: None };
  let model = model::finite_model(&source, &read("StopConnect.cfg")?, bounds)?;
  let edges: usize = model.states.iter().map(|s| s.transitions.len()).sum();
  println!("{} states, {edges} transitions", model.states.len());
  Ok(())
}

/// idealis-connect compiles one module: StopConnect with what it extends of StopCore written in.
fn flattened(core: &str, connect: &str) -> String {
  let body = core.split_once("CONSTANTS P").map(|(_, rest)| rest).unwrap_or(core);
  let body = body.rsplit_once("=====").map(|(defs, _)| defs).unwrap_or(body);
  let body = body.trim_end_matches('=');
  connect.replacen("EXTENDS StopCore", &format!("EXTENDS Naturals, Sequences, FiniteSets\n\nCONSTANTS P\n{body}"), 1)
}
