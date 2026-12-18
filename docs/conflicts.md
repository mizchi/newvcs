# Conflicts kept in the store

Status: design, being built. Parts marked *built* are in the code; the rest
is what is meant, and [limitations](limitations.md) says what is not done.

## What changes

Before this, a sync that met the same lines changed on both sides wrote
both versions into the file between markers, left the file out of the
commit it put on the ref's tip, and from then on nothing moved: no sync and
no push until the file was settled and committed, or the sync undone. The
versions the file was merged from were nowhere but in the markers.

Now the three versions a file was merged from (what the two sides had in
common, this workspace's, the ref's) are kept in the store as a *conflict*,
and the workspace notes which conflict each file left with both versions
stands for. With that:

- **A sync goes on over a conflict nobody has touched.** The ref moved
  again: the file is merged again from the versions kept, against what the
  ref has now. If that merges cleanly the file holds the merge and is
  settled, as if a person had settled it; if not, it holds the new markers,
  and the conflict kept is the new one. Where the ref did not change the
  file again it stays as it is.
- **What was merged is not lost with the markers.** A person who settles
  the file wrongly, or a restore that puts the markers back, can be given
  the versions again from the store.
- **Nothing in conflict leaves the workspace.** A push is refused while a
  file holds both versions, as before; a conflict is never in a tree, a
  commit, Git or a server.

## Why not in the tree

jj writes a conflict into the commit. nv could have given a tree entry a
mode of its own for it, but every tree is one Git can read (a tree's Git id
is derived from it, and a commit's from its tree), and a mode Git does not
know would make a tree that is nv's alone, which every walk, every
checkout and every derivation of Git ids would have to know about. The
server already refuses a commit with such a mode, so it would stay local
in any case. Kept beside the tree, the conflict is local by construction,
and nothing that reads trees changes.

What it costs: a conflict is not part of what a commit says. The commit a
sync puts on the tip lacks the file, as before, and the conflict is the
workspace's note of what goes there.

## The conflict object

Stored as a blob of the form

```
nv conflict
markers 7
written <id of the bytes the sync wrote>
base 100644 <id>
ours 100644 <id>
theirs 100644 <id>
```

`base` is absent where the file did not exist where the sides parted. The
blob is never in a tree; its id names the conflict. *Built.*

`.nv/conflicts-sides` notes, for each file listed in `.nv/conflicts`, the
id of its conflict. It is written before the list and pruned after it,
like the lengths of the markers, so that a kill anywhere leaves every
listed file with its conflict, or with none (and then it behaves as it did
before: refused until settled). *Built.*

## Which files a sync may go over

A file listed as left with both versions is untouched when its bytes are
those the sync wrote (`written`). A sync goes on when every listed file is
untouched or settled and committed. It is refused, as before, while:

- a file holds markers and was edited since: what the edit means against a
  newer version of the ref's is the person's to say;
- a file was settled and is not yet in the commit the sync held it out of
  (`nv commit <dir>` with no message puts it there).

## A sync over a conflict

For each untouched conflict whose path the ref changed again, the file is
merged from `base`, `ours` and the ref's new version. The workspace's
commit put on the new tip still lacks the file (it held it out before), and
the note of the commit a settling goes into names the new commit.

`before-sync` after such a sync goes back to the state before it: the
markers of the earlier conflict, and its note.

## Going back

A state that holds a file a sync wrote with both versions is one the
conflict can be found for again by those bytes, while the conflict is
noted. Restoring such a state lists the file again, with its conflict.
