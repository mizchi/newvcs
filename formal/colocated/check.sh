#!/bin/sh
# Check the model of committing beside Git with idealis (https://github.com/mizchi/idealis).
#
#   formal/colocated/check.sh [config [choice ...]]   (Full, Round19, Code and probes when none is named)
#
# `probes` runs Full with each probe of MC.tla as its only invariant, where it has to break: what the
# invariants speak of is reached.
# A configuration is run as it is: it has to hold, or, where it says `\* Expect: violated`, to
# break. Then, for one that holds, once with each choice of its `Design` left out (or each choice
# named), where an invariant has to break, so that each choice is seen to be needed and the
# invariants to see what it is for; a choice the configuration cannot show needed is named on a line
# `\* Unexposed: <choice> ...` of it, with the reason, and has to break nothing. Anything else counts
# against the run: the exit status is how many. A counterexample prints as a story with trace.py. Run as formal/sync/check.sh is (a local
# idealis that reads its bounds and IR from the environment).
set -u
here="$(cd "$(dirname "$0")" && pwd)"
cd "$here" || exit 1
scratch="$(mktemp -d "${TMPDIR:-/tmp}/nv-colocated-model.XXXXXX")"
trap 'rm -rf "$scratch"' EXIT
tlc() {
  (cd "$2" && RUST_MIN_STACK=536870912 IDEALIS_IR=2 IDEALIS_MAX_STATES=4000000000 IDEALIS_MAX_WORK=1000000000000 \
    idealis tlc -workers auto -config "$1" MC.tla)
}
steps() { printf '%s\n' "$1" | grep -o '"action"' | wc -l | awk '{ print ($1 > 0 ? $1 - 1 : 0) }'; }
configs="${1:-Full Round19 Code probes}"
[ $# -gt 0 ] && shift
cp MC.tla Colocated.tla "$scratch/"
failed=0
for name in $configs; do
  if [ "$name" = probes ]; then
    for probe in $(sed -n 's/^\([A-Za-z]*\) == .*/\1/p' MC.tla | grep -v '^Commit'); do
      sed "s/^INVARIANTS .*/INVARIANTS $probe/" Full.cfg > "$scratch/probe-$probe.cfg"
      out="$(tlc "$scratch/probe-$probe.cfg" "$scratch" 2>&1)"
      case "$out" in
        *"is violated"*) echo "ok       reached: $probe ($(steps "$out") steps)" ;;
        *) echo "FAILED   not reached: $probe ($(printf '%s\n' "$out" | tail -1))"; failed=$((failed + 1)) ;;
      esac
    done
    continue
  fi
  out="$(tlc "$here/$name.cfg" "$scratch" 2>&1)"
  expect=holds
  grep -q '^\\\* Expect: violated' "$name.cfg" && expect=violated
  case "$expect:$out" in
    holds:*"Model checking completed. No error has been found."*) echo "ok       $name: $(printf '%s\n' "$out" | tail -1)" ;;
    violated:*"is violated"*) echo "ok       $name breaks, as said: $(printf '%s\n' "$out" | head -1) ($(steps "$out") steps)"; continue ;;
    *) echo "FAILED   $name: $(printf '%s\n' "$out" | head -1) ($(printf '%s\n' "$out" | tail -1))"; failed=$((failed + 1)); continue ;;
  esac
  choices="$*"
  [ -n "$choices" ] || choices="$(sed -n 's/^ *Design = {\(.*\)}/\1/p' "$name.cfg" | tr -d '",')"
  unexposed=" $(sed -n 's/^\\\* Unexposed: //p' "$name.cfg" | tr '\n' ' ') "
  for choice in $choices; do
    case "$unexposed" in *" $choice "*) said=yes ;; *) said=no ;; esac
    sed "s/\"$choice\", //; s/, \"$choice\"//; s/{\"$choice\"}/{}/" "$name.cfg" > "$scratch/$name-without-$choice.cfg"
    out="$(tlc "$scratch/$name-without-$choice.cfg" "$scratch" 2>&1)"
    case "$said:$out" in
      no:*"is violated"*) echo "         $name without $choice: $(printf '%s\n' "$out" | head -1) ($(steps "$out") steps)" ;;
      yes:*"Model checking completed. No error has been found."*)
        echo "         $name without $choice: nothing broken, as said ($(printf '%s\n' "$out" | tail -1))" ;;
      yes:*"is violated"*)
        echo "FAILED   $name without $choice: $(printf '%s\n' "$out" | head -1), where it was said to break nothing"; failed=$((failed + 1)) ;;
      no:*"Model checking completed. No error has been found."*)
        echo "FAILED   $name without $choice: nothing broken ($(printf '%s\n' "$out" | tail -1))"; failed=$((failed + 1)) ;;
      *) echo "FAILED   $name without $choice: not finished: $(printf '%s\n' "$out" | head -1)"; failed=$((failed + 1)) ;;
    esac
  done
done
exit "$failed"
