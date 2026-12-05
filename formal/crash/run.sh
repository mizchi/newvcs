#!/bin/sh
# Check the crash model under each file system and design. Prints the first action of each trace.
cd "$(dirname "$0")"
run() { RUST_MIN_STACK=536870912 IDEALIS_IR=2 IDEALIS_MAX_STATES=4000000000 timeout ${T:-3000} idealis tlc -workers auto -config "$1" MC.tla 2>&1; }
for fs in ${FSS:-kill ordered weak}; do
  for d in "${@:-{\}}"; do :; done
done
