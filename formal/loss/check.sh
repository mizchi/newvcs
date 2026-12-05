#!/bin/sh
# Check the model of going back with idealis (https://github.com/mizchi/idealis).
#
#   formal/loss/check.sh [config [choice ...]]   (each configuration and every choice when none is named)
#
# Each configuration is run with the design as it is, where nothing may break; then once with each
# fix nv has left out of `Design`, where an invariant has to break, so that each fix is seen to be
# needed and the invariants to see what it is for. Run as formal/sync/check.sh is (a local idealis
# that reads its bounds and IR from the environment).
set -u
here="$(cd "$(dirname "$0")" && pwd)"
cd "$here" || exit 1
scratch="$(mktemp -d "${TMPDIR:-/tmp}/nv-loss-model.XXXXXX")"
trap 'rm -rf "$scratch"' EXIT
tlc() {
  (cd "$2" && RUST_MIN_STACK=536870912 IDEALIS_IR=2 IDEALIS_MAX_STATES=4000000000 IDEALIS_MAX_WORK=1000000000000 \
    idealis tlc -workers auto -config "$1" MC.tla)
}
configs="${1:-Made Cloned Imported}"
[ $# -gt 0 ] && shift
cp MC.tla Loss.tla "$scratch/"
failed=0
for name in $configs; do
  choices="$*"
  [ -n "$choices" ] || choices="$(sed -n 's/^ *Design = {\(.*\)}/\1/p' "$name.cfg" | tr -d '",')"
  out="$(tlc "$here/$name.cfg" "$scratch" 2>&1)"
  case "$out" in
    *"Model checking completed. No error has been found."*) echo "ok       $name: $(printf '%s\n' "$out" | tail -1)" ;;
    *) echo "FAILED   $name: $(printf '%s\n' "$out" | head -1) ($(printf '%s\n' "$out" | tail -1))"; failed=$((failed + 1)) ;;
  esac
  for choice in $choices; do
    sed "s/\"$choice\", //; s/, \"$choice\"//; s/{\"$choice\"}/{}/" "$name.cfg" > "$scratch/$name-without-$choice.cfg"
    out="$(tlc "$scratch/$name-without-$choice.cfg" "$scratch" 2>&1)"
    case "$out" in
      *"is violated"*) echo "         $name without $choice: $(printf '%s\n' "$out" | head -1) ($(( $(printf '%s\n' "$out" | grep -o '"action"' | wc -l) - 1 )) steps)" ;;
      *) echo "         $name without $choice: nothing broken ($(printf '%s\n' "$out" | tail -1))" ;;
    esac
  done
done
exit "$failed"
