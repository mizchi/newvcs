# Documentation

The [README](../README.md) says what nv is, and [CONTRIBUTING](../CONTRIBUTING.md) how to build and test it. The rest is here:

| Document | What is in it |
| --- | --- |
| [Getting started](getting-started.md) | a walk through for a newcomer: build, import or adopt, edit and commit, push and sync from two workspaces, a clash, going back |
| [Trying nv: the safe range](trial.md) | what has gone round after round of review with nothing lost, how to keep a trial to it (`nv safe on`), and what is outside it |
| [Git](git.md) | what `nv git` speaks, and sharing a directory with a Git repository (`nv adopt`) |
| [Writers that change files all day](agents.md) | recording as an agent writes: the hook, the watcher, checkpoints |
| [Architecture](architecture.md) | diagrams of the parts and the code; the model (commits as changes, trees per directory, the store, workspaces); recording, pushing and catching up; one namespace and linked directories; why these choices |
| [Performance](performance.md) | what was measured against Git and Jujutsu, on which machines, and the tuning on Linux |
| [nv and Jujutsu](jj.md) | following changes without being told, many writers, conflicts and sharing a directory with Git, side by side |
| [The server](server.md) | pushing at once, who may read and write, where contents are kept |
| [Issues and pull requests (`comm`)](comm.md) | issues and pull requests as files on a ref of their own, every write a new file; `nv issue`, `nv pr`, Git clones and `gh` speaking to the server |
| [Git through Cloudflare Artifacts](artifacts.md) | the design, its push client, mirror, read tokens, pack reader and tree diff built, turned on nowhere yet: the nv server mirrors its refs into an Artifacts repository for Git, and follows what Git pushes there |
| [Kills, crashes and waits](safety.md) | how long nv waits, what a machine that goes down keeps, the models checked against nv |
| [Not done](limitations.md) | what is missing or known to differ |
| [What reviewers found](review-history.md) | every round of independent review, and what was fixed |

What must hold, and the costs nv must keep, are in [`AGENTS.md`](../AGENTS.md); what was found and is not fixed yet is in [`TODO.md`](../TODO.md). The models are in [`formal/`](../formal), each with its own README.
