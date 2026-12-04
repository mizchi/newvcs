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
  // `act` and `obs` label a step and say nothing of the state: idealis is asked to keep them on
  // the edges and to store each state once, not once for each command that reaches it.
  // SAFETY: set before any thread is started, read by idealis in this thread.
  unsafe { std::env::set_var("IDEALIS_GRAPH_LABELS", "act,obs") };
  let graph = program.reachable_graph(bounds)?;
  let labelled = |slot: usize| graph.labelled.iter().position(|&v| v == slot);
  let (on_edge_act, on_edge_obs) = (labelled(action), labelled(observation));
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
  // What each state does next: the commands it takes, the state each leads to, what is shown.
  let mut edges: Vec<Vec<(usize, usize, usize)>> = vec![Vec::new(); states.len()];
  let mut actions: Vec<&idealis_core::Value> = Vec::new();
  let mut shown: Vec<&idealis_core::Value> = Vec::new();
  let mut action_ids: HashMap<&idealis_core::Value, usize> = HashMap::new();
  let mut shown_ids: HashMap<&idealis_core::Value, usize> = HashMap::new();
  let mut done = vec![false; states.len()];
  for (i, successors) in graph.successors.iter().enumerate() {
    let group = indices[i];
    if done[group] {
      continue;
    }
    done[group] = true;
    let mut signature = HashSet::new();
    for (j, &target) in successors.iter().enumerate() {
      let values = &graph.states[target];
      let act = on_edge_act.map_or(&values[action], |k| &graph.labels[i][j][k]);
      let obs = on_edge_obs.map_or(&values[observation], |k| &graph.labels[i][j][k]);
      let a = *action_ids.entry(act).or_insert_with(|| {
        actions.push(act);
        actions.len() - 1
      });
      let o = *shown_ids.entry(obs).or_insert_with(|| {
        shown.push(obs);
        shown.len() - 1
      });
      if signature.insert((a, indices[target], o)) {
        edges[group].push((a, indices[target], o));
      }
    }
  }
  // States that nothing observed tells apart are one: the coarsest partition in which every state
  // of a class takes the same commands to the same classes showing the same things (a bisimulation,
  // so the graph gives every run of commands the observations the model gives it, and no other).
  let mut class = vec![0usize; states.len()];
  let mut count = 1;
  loop {
    let mut ids: HashMap<(usize, Vec<(usize, usize, usize)>), usize> = HashMap::new();
    let next: Vec<usize> = (0..states.len())
      .map(|g| {
        let mut signature: Vec<(usize, usize, usize)> = edges[g].iter().map(|&(a, t, o)| (a, class[t], o)).collect();
        signature.sort_unstable();
        signature.dedup();
        let n = ids.len();
        *ids.entry((class[g], signature)).or_insert(n)
      })
      .collect();
    let now = ids.len();
    class = next;
    if now == count {
      break;
    }
    count = now;
  }
  let mut quotient: Vec<FiniteState> =
    (0..count).map(|c| FiniteState { key: c.to_string(), violations: vec![], transitions: vec![] }).collect();
  let mut filled = vec![false; count];
  for g in 0..states.len() {
    let c = class[g];
    if filled[c] {
      continue;
    }
    filled[c] = true;
    let mut seen = HashSet::new();
    for &(a, t, o) in &edges[g] {
      if seen.insert((a, class[t], o)) {
        quotient[c].transitions.push(Edge { action: actions[a].clone(), target: class[t].to_string(), observation: shown[o].clone() });
      }
    }
  }
  let mut seen_initial = HashSet::new();
  let mut initial = vec![];
  for (k, &i) in graph.initial.iter().enumerate() {
    let value = on_edge_obs.map_or(&graph.states[i][observation], |o| &graph.initial_labels[k][o]);
    if seen_initial.insert((class[indices[i]], value)) {
      initial.push(Initial { key: class[indices[i]].to_string(), observation: value.clone() });
    }
  }
  let states = quotient;
  FiniteModel { format: "modelt.finite-model".into(), version: 1, name: program.name, initial, states }.normalize()
}
