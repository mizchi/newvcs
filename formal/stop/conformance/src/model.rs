//! The oracle's graph: `idealis_connect::tla::finite_model`, compiled to idealis's second IR,
//! which the model needs (it nests deeper than the first takes).
use idealis_core::{CompileOptions, CoreError, Edge, FiniteModel, FiniteState, Initial, IrVersion, SafetyBounds};
use std::collections::{HashMap, HashSet};

pub fn finite_model(source: &str, config: &str, bounds: SafetyBounds) -> Result<FiniteModel, CoreError> {
  let program = idealis_core::compile_tla_with_options(source, config, CompileOptions { irVersion: IrVersion::V2 })?;
  let slot = |name: &str| {
    program.variables.iter().position(|v| v == name).ok_or_else(|| CoreError::protocol(&format!("Missing connect variable: {name}")))
  };
  let (action, observation) = (slot("act")?, slot("obs")?);
  let graph = program.reachable_graph(bounds)?;
  // States that differ only in what they show and how they were reached are one state.
  let mut groups = HashMap::new();
  let mut states = Vec::new();
  let mut indices = Vec::with_capacity(graph.states.len());
  for values in &graph.states {
    let key: Vec<_> = values.iter().enumerate().filter(|(i, _)| *i != action && *i != observation).map(|(_, v)| v).collect();
    let next = groups.len();
    let group = *groups.entry(key).or_insert(next);
    if group == states.len() {
      states.push(FiniteState { key: group.to_string(), violations: vec![], transitions: vec![] });
    }
    indices.push(group);
  }
  let mut seen_initial = HashSet::new();
  let mut initial = vec![];
  for i in graph.initial {
    let value = &graph.states[i][observation];
    if seen_initial.insert((indices[i], value)) {
      initial.push(Initial { key: states[indices[i]].key.clone(), observation: value.clone() });
    }
  }
  let mut done = vec![false; states.len()];
  for (i, successors) in graph.successors.iter().enumerate() {
    let group = indices[i];
    if done[group] {
      continue;
    }
    done[group] = true;
    let mut signature = HashSet::new();
    for &target in successors {
      let values = &graph.states[target];
      if signature.insert((&values[action], indices[target], &values[observation])) {
        let key = states[indices[target]].key.clone();
        states[group].transitions.push(Edge { action: values[action].clone(), target: key, observation: values[observation].clone() });
      }
    }
  }
  FiniteModel { format: "modelt.finite-model".into(), version: 1, name: program.name, initial, states }.normalize()
}
