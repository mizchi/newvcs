#!/bin/sh
# Check the crash model: each file system, with the fsyncs of `Design`. Usage: check.sh FS 'DESIGN'
# e.g. check.sh weak '"sync-seg","sync-note"'. A trace is printed by trace.py.
cd "$(dirname "$0")"
cfg=$(mktemp ./_XXXX.cfg)
cat > "$cfg" <<CFG
SPECIFICATION Spec
CONSTANTS
  FS = "$1"
  Design = {$2}
  MaxObjs = ${MAXOBJS:-4}
  MaxEdits = ${MAXEDITS:-2}
  MaxRestores = ${MAXRESTORES:-2}
  MaxCrashes = 1
INVARIANTS NothingNamedIsMissing NoEditLost NoHalfRestoreUnnoted NoOwnWriteLost NoPushForgotten
CHECK_DEADLOCK FALSE
CFG
out=$(RUST_MIN_STACK=536870912 IDEALIS_IR=2 IDEALIS_MAX_STATES=4000000000 IDEALIS_MAX_WORK=1000000000000 timeout ${T:-3000} idealis tlc -workers auto -config "$cfg" MC.tla 2>&1)
status=$?
rm -f "$cfg"
echo "== $1 {$2}"
# The exit status is the checker's: 0 only for a run that finished and found nothing. A trace is
# printed for an invariant broken; anything else (not finished, no checker) is printed as it came.
case "$out" in
  *"Model checking completed. No error has been found."*) [ "$status" -eq 0 ] && { echo "$out" | tail -1; exit 0; } ;;
  *"is violated"*) echo "$out" | python3 trace.py; echo "$out" | tail -1; exit 1 ;;
esac
echo "not finished (status $status):"
printf '%s\n' "$out" | cut -c1-300 | tail -20
exit 2
