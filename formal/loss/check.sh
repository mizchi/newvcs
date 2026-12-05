#!/bin/sh
# Check the model of going back with idealis (https://github.com/mizchi/idealis).
#
#   formal/loss/check.sh [config [choice ...]]   (each configuration and every choice when none is named)
#
# Each configuration is run with the design as it is, where nothing may break; then once with each
# fix nv has left out of `Design`, where an invariant has to break, so that each fix is seen to be
# needed and the invariants to see what it is for. A fix that cannot matter in a configuration
# (another fix guards the same step there, or the history it is for cannot happen in it) is named
# on a line `\* Unexposed: <choice> ...` of that configuration, with the reason above it; another
# configuration should show it is needed (README.md names the one none does). Anything else counts against the run: a
# configuration that breaks, an omission that breaks nothing or breaks where it was said not to,
# and a run idealis did not finish (an error, a bound reached). The exit status is how many.
# Run as formal/sync/check.sh is (a local idealis that reads its bounds and IR from the
# environment).
set -u
here="$(cd "$(dirname "$0")" && pwd)"
cd "$here" || exit 1
scratch="$(mktemp -d "${TMPDIR:-/tmp}/nv-loss-model.XXXXXX")"
trap 'rm -rf "$scratch"' EXIT
tlc() {
  (cd "$2" && RUST_MIN_STACK=536870912 IDEALIS_IR=2 IDEALIS_MAX_STATES=4000000000 IDEALIS_MAX_WORK=1000000000000 \
    idealis tlc -workers auto -config "$1" MC.tla)
}
# How many steps a counterexample has: idealis prints one as JSON, each step with its action.
steps() { printf '%s\n' "$1" | grep -o '"action"' | wc -l | awk '{ print ($1 > 0 ? $1 - 1 : 0) }'; }
configs="${1:-Made Cloned Imported}"
[ $# -gt 0 ] && shift
cp MC.tla Loss.tla "$scratch/"
failed=0
for name in $configs; do
  choices="$*"
  [ -n "$choices" ] || choices="$(sed -n 's/^ *Design = {\(.*\)}/\1/p' "$name.cfg" | tr -d '",')"
  unexposed=" $(sed -n 's/^\\\* Unexposed: //p' "$name.cfg" | tr '\n' ' ') "
  out="$(tlc "$here/$name.cfg" "$scratch" 2>&1)"
  case "$out" in
    *"Model checking completed. No error has been found."*) echo "ok       $name: $(printf '%s\n' "$out" | tail -1)" ;;
    *) echo "FAILED   $name: $(printf '%s\n' "$out" | head -1) ($(printf '%s\n' "$out" | tail -1))"; failed=$((failed + 1)) ;;
  esac
  for choice in $choices; do
    sed "s/\"$choice\", //; s/, \"$choice\"//; s/{\"$choice\"}/{}/" "$name.cfg" > "$scratch/$name-without-$choice.cfg"
    out="$(tlc "$scratch/$name-without-$choice.cfg" "$scratch" 2>&1)"
    case "$unexposed" in *" $choice "*) said=yes ;; *) said=no ;; esac
    case "$out" in
      *"is violated"*)
        if [ "$said" = yes ]; then
          echo "FAILED   $name without $choice: $(printf '%s\n' "$out" | head -1), where it was said to break nothing"; failed=$((failed + 1))
        else
          echo "         $name without $choice: $(printf '%s\n' "$out" | head -1) ($(steps "$out") steps)"
        fi ;;
      *"Model checking completed. No error has been found."*)
        if [ "$said" = yes ]; then
          echo "         $name without $choice: nothing broken, as said ($(printf '%s\n' "$out" | tail -1))"
        else
          echo "FAILED   $name without $choice: nothing broken ($(printf '%s\n' "$out" | tail -1))"; failed=$((failed + 1))
        fi ;;
      *) echo "FAILED   $name without $choice: not finished: $(printf '%s\n' "$out" | head -1) ($(printf '%s\n' "$out" | tail -1))"; failed=$((failed + 1)) ;;
    esac
  done
done
exit "$failed"
