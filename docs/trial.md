# Trying nv: the safe range

nv is reviewed in rounds by people and testers that did not write it ([what they
found](review-history.md)). Some of what it does has gone round after round with nothing
lost; some of it is newer, and the reviews still find ways to lose work there. The safe
range is the first part. Turned on, nv refuses the rest before it writes anything, so a
trial stays where losing work has not been seen.

## Turning it on

```bash
nv safe on
```

That is for this user, in every workspace: it leaves a file `nv/safe` in the user's
configuration directory (`$XDG_CONFIG_HOME`, or `~/.config`). `nv safe off` takes it away,
and `nv safe` says how it stands. `NV_SAFE=1` or `NV_SAFE=0` says it for one command, or for
a shell, whatever the file says; give it to the agents of a trial in their environment.

A command refused is refused with exit 2, "is outside the safe range", and nothing done.

## What is in it

- A whole checkout or clone, and `nv adopt` of a Git repository's directory.
- Recording and going back: `snapshot`, the hook and the watcher, `mark`, `since`,
  `restore`, `before-sync`.
- Committing and publishing: `commit`, `rebuild` and `publish` of the workspace's own commits,
  `nv git` and Git itself beside nv.
- Writers at once: `push`, `sync` and `fetch` against one server, many workspaces on one store,
  and `fork` of a workspace whose commits are all pushed.
- Looking at anything, links included (`nv links` without `--update`).

## What is outside it, and why

| Refused | Why |
| --- | --- |
| A clone or checkout of some directories of the tree (a view), and `commit`, `sync`, `push`, `publish`, `rebuild`, `restore` in a view made before | the forty-third and forty-fourth rounds lost work there: a line of `nv.links` dropped at a sync |
| `nv link`, `nv unlink`, `nv links --update` | the same rounds: a directory left on the ref with its line gone, a link's commit forgotten |
| `nv restore` (`before-sync` and `pushed` included) where line endings are converted: `core.autocrlf` or `core.eol=crlf` set, or a `text`, `eol` or `crlf` rule in the `.gitattributes` at the top or in `.git/info/attributes` | the forty-fourth and forty-fifth rounds found states that gave back other line endings than the disk had (CRLF made LF). Recording and committing there are in the range; going back is Git's (`git restore`, `git stash`) |
| `nv fork` of a workspace with commits not pushed | the fork and its parent then share commits that either can make again (`rebuild`); a removal the other made on top of them was lost (forty-fourth round). Push first, then fork |

What those rounds found is fixed, each with a test. The range stays where it is until the
reviews have gone over it again with nothing found.

What is not refused, and is outside the range all the same: `nv git` in a view made before
the range was turned on, and a restore where only a `.gitattributes` below the top converts
line endings.

## How far it has been tried

Rounds 39 to 42 found no lost work. The forty-third found a sync that dropped work on
commits made again; the forty-fourth found views and links losing lines of `nv.links`, a fork
losing a removal, and a restore that kept a file's line endings in name only. All of it is
fixed. The forty-fifth, the first kept to the range, found one more state that gave back LF
for CRLF, beside Git with `core.autocrlf=true`; it is fixed, and going back where line endings
are converted is now outside the range. The count of rounds in a row with nothing lost starts
again from the forty-sixth.

Inside the range, the last random testers ran, among others:

- beside Git, against plain Git in a twin directory: 800 seeds, 71,401 steps, 1,582 kills of
  nv and 207 of Git; the one loss, of line endings, is the fix above;
- writers on one server, with views, links and forks: 582 seeds, 142,833 commands and 6,436
  kills, and 14 runs of five writers at once, which all ended as the model said.

## Keep Git as where the work lives

A trial is safest beside a Git repository that stays the one people push to: `nv adopt` it,
let the agents record and commit with nv, and push with Git. Git's history is Git's own;
what nv adds is recorded in `.nv` and can be taken out again with `nv adopt <dir> --undo`.
The server in `server/` is a part of the trial, not a place to keep the only copy.

What a trial finds is worth most as a script that does it again: [review history](review-history.md)
shows the form.
