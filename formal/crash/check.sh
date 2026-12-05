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
rm -f "$cfg"
echo "== $1 {$2}"
echo "$out" | python3 trace.py
echo "$out" | grep -E "distinct|incomplete"
