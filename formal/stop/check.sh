#!/bin/sh
# Check the model of stopping, completing and undoing with idealis (https://github.com/mizchi/idealis).
#
#   formal/stop/check.sh [config [choice ...]]   (Core and every choice when none is named)
#
# The configuration is run with the design as it is, where nothing may be broken; then once with
# each choice of the design left out, where an invariant has to be broken, so that each choice is
# seen to be needed and the invariants to see what it is for. Run as formal/sync/check.sh is (a
# local idealis that reads its bounds and IR from the environment).
set -u
here="$(cd "$(dirname "$0")" && pwd)"
cd "$here" || exit 1
scratch="$(mktemp -d "${TMPDIR:-/tmp}/nv-stop-model.XXXXXX")"
trap 'rm -rf "$scratch"' EXIT
tlc() {
  (cd "$2" && RUST_MIN_STACK=536870912 IDEALIS_IR=2 IDEALIS_MAX_STATES=4000000000 IDEALIS_MAX_WORK=1000000000000 \
    idealis tlc -workers auto -config "$1" MC.tla)
}
name="${1:-Core}"
[ $# -gt 0 ] && shift
choices="${*:-arrive-note undo-note keep-edits keep-unstaged staged-refuse head-first index-ahead}"
cp MC.tla Stop.tla StopCore.tla "$scratch/"
failed=0
out="$(tlc "$here/$name.cfg" "$scratch" 2>&1)"
case "$out" in
  *"Model checking completed. No error has been found."*) echo "ok       $name: $(printf '%s\n' "$out" | tail -1)" ;;
  *) echo "FAILED   $name: $(printf '%s\n' "$out" | head -1) ($(printf '%s\n' "$out" | tail -1))"; failed=$((failed + 1)) ;;
esac
for choice in $choices; do
  sed "s/\"$choice\", //; s/, \"$choice\"//" "$name.cfg" > "$scratch/without-$choice.cfg"
  out="$(tlc "$scratch/without-$choice.cfg" "$scratch" 2>&1)"
  case "$out" in
    *"is violated"*) echo "         without $choice: $(printf '%s\n' "$out" | head -1) ($(printf '%s\n' "$out" | grep -c '^State') steps)" ;;
    *) echo "FAILED   without $choice nothing was broken: $(printf '%s\n' "$out" | tail -1)"; failed=$((failed + 1)) ;;
  esac
done
exit "$failed"
