//! Which files removed and which added are one file that moved, as Git pairs them
//! (`diffcore-rename.c`): for `nv git diff` and the rest, and, compiled into the Worker's
//! `server/merger`, for the diff and the patches the server gives of a pull request.

/// A file that is gone, or one that came: one side of what may be a file that moved.
pub struct Moved<'a> {
  pub path: &'a [u8],
  pub mode: u32,
  /// What names its content: the same for two files of the same bytes.
  pub content: &'a [u8],
  pub bytes: &'a [u8],
  /// The attributes say it is not diffed: its content is scored as bytes, not lines.
  pub binary: bool,
}

/// Which removed things and added things are one thing that moved: the pairs Git makes
/// (`diffcore-rename`), each side used once, as `(removed, added, score)`. In Git's order:
///
/// 1. The same bytes. For each added file in the order of paths, the first removed one of its
///    content, one of its name before any other. A link or a submodule moves this way alone,
///    and only as what it is.
/// 2. The same name, where one removed file and one added file bear it and three quarters of
///    the one is in the other (half way between a rename and the same).
/// 3. The most alike: for each added file the four removed ones most like it are kept, and
///    the pairs are made from the most alike down, the same name first among equals. An
///    added file whose four are all taken goes without, as in Git.
///
/// More than a million pairs to score are not scored, as with Git's `diff.renameLimit` of 1,000.
pub fn rename_pairs(removed: &[Moved], added: &[Moved]) -> Vec<(usize, usize, u32)> {
  const KEPT: usize = 4;
  const LIMIT: usize = 1000 * 1000;
  let regular = |mode: u32| mode & 0o170000 == 0o100000;
  let base = |path: &[u8]| path.rsplit(|&b| b == b'/').next().unwrap_or(path).to_vec();
  let by_path = |all: &[Moved]| {
    let mut order: Vec<usize> = (0..all.len()).collect();
    order.sort_by_key(|&i| all[i].path);
    order
  };
  let (sources, dests) = (by_path(removed), by_path(added));
  let (mut used, mut done, mut pairs) = (vec![false; removed.len()], vec![false; added.len()], Vec::new());

  let mut of_content: std::collections::HashMap<&[u8], Vec<usize>> = std::collections::HashMap::new();
  for &i in &sources {
    of_content.entry(removed[i].content).or_default().push(i);
  }
  for &j in &dests {
    let (mut best, mut looked) = (None, 0);
    for &i in of_content.get(added[j].content).map_or(&[][..], |same| same) {
      if used[i] || ((!regular(removed[i].mode) || !regular(added[j].mode)) && removed[i].mode != added[j].mode) {
        continue;
      }
      if base(removed[i].path) == base(added[j].path) {
        best = Some(i);
        break;
      }
      best = best.or(Some(i));
      // Among very many of the same bytes Git stops looking.
      looked += 1;
      if looked == 100 {
        break;
      }
    }
    if let Some(i) = best {
      (used[i], done[j]) = (true, true);
      pairs.push((i, j, crate::textdiff::SAME));
    }
  }

  // A file is cut into spans once, when it is first compared.
  type Spans = Vec<Option<Vec<(u32, u32)>>>;
  let (mut gone, mut came): (Spans, Spans) = (vec![None; removed.len()], vec![None; added.len()]);
  let mut alike = |i: usize, j: usize, least: u32| -> u32 {
    let (from, to) = (&removed[i], &added[j]);
    if !regular(from.mode) || !regular(to.mode) || !crate::textdiff::sizes_allow(from.bytes.len(), to.bytes.len(), least) {
      return 0;
    }
    let before = gone[i].get_or_insert_with(|| crate::textdiff::spans(from.bytes, from.binary));
    let after = came[j].get_or_insert_with(|| crate::textdiff::spans(to.bytes, to.binary));
    crate::textdiff::score(before, after, from.bytes.len(), to.bytes.len())
  };

  // A name is gone by only where one file each side bears it.
  let named = |all: &[Moved], order: &[usize], taken: &[bool]| {
    let mut names: std::collections::HashMap<Vec<u8>, Option<usize>> = std::collections::HashMap::new();
    for &i in order.iter().filter(|&&i| !taken[i]) {
      names.entry(base(all[i].path)).and_modify(|one| *one = None).or_insert(Some(i));
    }
    names
  };
  let (source_names, dest_names) = (named(removed, &sources, &used), named(added, &dests, &done));
  let by_name = crate::textdiff::RENAME + (crate::textdiff::SAME - crate::textdiff::RENAME) / 2;
  for &i in &sources {
    let name = base(removed[i].path);
    let (Some(Some(_)), Some(Some(j))) = (source_names.get(&name), dest_names.get(&name).copied()) else { continue };
    if used[i] || done[j] {
      continue;
    }
    let score = alike(i, j, by_name);
    if score >= by_name {
      (used[i], done[j]) = (true, true);
      pairs.push((i, j, score));
    }
  }

  let left: Vec<usize> = sources.iter().copied().filter(|&i| !used[i]).collect();
  let open: Vec<usize> = dests.iter().copied().filter(|&j| !done[j]).collect();
  if left.is_empty() || open.is_empty() || left.len().saturating_mul(open.len()) > LIMIT {
    return pairs;
  }
  // `(score, the same name, removed, added)`, the better the earlier.
  type Scored = (u32, bool, usize, usize);
  let better = |a: &Scored, b: &Scored| (a.0, a.1) > (b.0, b.1);
  let mut table: Vec<Scored> = Vec::new();
  for &j in &open {
    let mut kept: Vec<Scored> = Vec::with_capacity(KEPT);
    for &i in &left {
      let scored = (alike(i, j, crate::textdiff::RENAME), base(removed[i].path) == base(added[j].path), i, j);
      if kept.len() < KEPT {
        kept.push(scored);
        continue;
      }
      // The worst of the four makes way, the first of them where several are as bad.
      let mut worst = 0;
      for at in 1..KEPT {
        if better(&kept[worst], &kept[at]) {
          worst = at;
        }
      }
      if better(&scored, &kept[worst]) {
        kept[worst] = scored;
      }
    }
    table.extend(kept);
  }
  // Stable, as Git's sort here is: among equals the order of the table stands.
  table.sort_by_key(|scored| std::cmp::Reverse((scored.0, scored.1)));
  for (score, _, i, j) in table {
    if score < crate::textdiff::RENAME {
      break;
    }
    if !used[i] && !done[j] {
      (used[i], done[j]) = (true, true);
      pairs.push((i, j, score));
    }
  }
  pairs
}
