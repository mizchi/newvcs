# Sourced by each case: a Git repository of one commit, adopted by nv, in a directory of its own.
# NV names the binary. A case ends with `held` (exit 0) where what the model's design says must hold
# held, and with `BROKEN: ...` (exit 1) where it did not.
: "${NV:?NV names the nv binary}"
here="$(cd "$(dirname "$0")" && pwd)"
top="${TMPDIR:-/tmp}/nv-colocated-conformance"
fresh() {
  d="$top/$1"
  rm -rf "$d"; mkdir -p "$d"; cd "$d" || exit 2
  git init -q -b main . && git config user.email dev@example.com && git config user.name dev
  printf 'one\n' > a.txt; echo s0 > s; git add -A; git commit -qm base
  "$NV" adopt . >/dev/null || exit 2
}
verdict() { if [ "$1" = ok ]; then echo "held"; exit 0; else echo "BROKEN: $2"; exit 1; fi; }
# Wait for a process whose command line matches, at most 5 s.
await() { i=0; while ! pgrep -f "$1" >/dev/null && [ $i -lt 500 ]; do i=$((i+1)); sleep 0.01; done; }
