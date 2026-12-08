#!/bin/sh
# Run each case against the binary NV names: formal/colocated/conformance/run.sh [case ...]
# Each case is a counterexample of the model (Full, or Round19, with the choice it is named after
# left out), run as Git and nv commands; it says whether nv does what the design says there.
here="$(cd "$(dirname "$0")" && pwd)"
: "${NV:?NV names the nv binary}"
cases="${*:-held-up staged-locked repair-held knows-commit follow-line wait-git-alive step-lock-handed log-anew log-held anew-message}"
broken=0
for c in $cases; do
  out="$(sh "$here/$c.sh" 2>&1)"; status=$?
  printf '%-16s %s\n' "$c" "$(printf '%s\n' "$out" | tail -1)"
  [ $status -eq 0 ] || broken=$((broken + 1))
done
exit "$broken"
