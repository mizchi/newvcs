#!/bin/sh
# tools/rename-tester.sh <nv> [first seed] [last seed]
#
# Random trees in which files move, are edited, copied and removed, built once under Git and
# once under nv: what `status`, `diff --cached` and `show` say of the renames has to be the same.
# Seeds from 1000 up make larger families of similar files. Prints the seeds that differ and
# keeps their directories; exits 1 if any did.
set -u
nv=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
first=${2:-1}; last=${3:-100}
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/nv-rename-tester.XXXXXX")
export GIT_AUTHOR_NAME=a GIT_AUTHOR_EMAIL=a@example.com GIT_COMMITTER_NAME=a GIT_COMMITTER_EMAIL=a@example.com
export GIT_AUTHOR_DATE='2020-01-01T00:00:00Z' GIT_COMMITTER_DATE='2020-01-01T00:00:00Z'
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null HOME="$work"
mkdir "$work/bin"
printf '#!/bin/sh\nexec %s git "$@"\n' "$nv" > "$work/bin/git"; chmod +x "$work/bin/git"
failed=0; seed=$first
while [ "$seed" -le "$last" ]; do
  at=$work/$seed; mkdir -p "$at/git" "$at/nv"
  python3 "$here/rename-tester.py" "$seed" > "$at/script.sh"
  (cd "$at/git" && sh ../script.sh > ../git.out 2> ../git.err)
  (cd "$at/nv" && PATH="$work/bin:$PATH" sh ../script.sh > ../nv.out 2> ../nv.err)
  if cmp -s "$at/git.out" "$at/nv.out"; then rm -rf "$at"; else failed=$((failed + 1)); echo "seed $seed differs: $at"; fi
  seed=$((seed + 1))
done
if [ "$failed" -eq 0 ]; then rm -rf "$work"; echo "no difference in $((last - first + 1)) seeds"; exit 0; fi
echo "$failed differ"; exit 1
