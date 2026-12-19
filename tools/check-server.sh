#!/usr/bin/env bash
# Checks a running server, deployed or local, from outside: who may read and write, what a
# writer who means harm can send, where contents go, and a round trip through `nv` with keys of a
# repository rather than the server's own.
#
#   NV_SERVER=https://nv.example.com NV_TOKEN=<the deployment's NV_ADMIN> tools/check-server.sh
#
# NV_TOKEN is the server's own key: it makes the keys the checks use. It is read from the
# environment only, and goes nowhere but NV_SERVER. Every check works in repositories of its own
# under the owner `t`, named with the time, and leaves them there: the server removes no
# repository.
set -euo pipefail

say() { printf '%s\n' "$*" >&2; }
fail() { say "check-server: $*"; exit 1; }

[[ -n "${NV_SERVER:-}" ]] || fail "NV_SERVER is not set: the address of the server to check"
[[ -n "${NV_TOKEN:-}" ]] || fail "NV_TOKEN is not set: the server's own key (NV_ADMIN of the deployment)"
server="${NV_SERVER%/}"
case "$server" in
  https://*) ;;
  http://localhost | http://localhost:* | http://127.0.0.1 | http://127.0.0.1:* | 'http://[::1]' | 'http://[::1]:'*) ;;
  *) fail "$server: the server's own key goes over https, or to this machine" ;;
esac

top="$(cd "$(dirname "$0")/.." && pwd)"
nv="${NV:-$top/target/release/nv}"
[[ -x "$nv" ]] || fail "$nv is not there: cargo build --release, or NV=<path of nv>"
admin="$NV_TOKEN"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
# The commits made here are the check's, not the user's: none of their Git configuration (a
# signing key, hooks) applies to them, and no repository the caller is in is the one Git works on.
unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_OBJECT_DIRECTORY GIT_COMMON_DIR GIT_CONFIG GIT_CONFIG_COUNT GIT_CONFIG_PARAMETERS
printf '[user]\n\tname = check-server\n\temail = check-server@example.com\n' > "$work/gitconfig"
export GIT_CONFIG_GLOBAL="$work/gitconfig" GIT_CONFIG_NOSYSTEM=1

# ------------------------------------------------------------ the server's own scripted checks
for check in ${CHECKS-keys hostile tiers packed links}; do
  say "== $check"
  (cd "$top/server" && NV_SERVER="$server" NV_TOKEN="$admin" node "test/$check.ts") || fail "$check failed"
done

# ------------------------------------------------------------ nv, with keys of a repository
say "== nv"
# Two runs against one server, from different machines, must not share a repository.
url="$server/t/check-$(date +%s)-$(od -An -N6 -tx1 /dev/urandom | tr -d " \n")"
# Each person keeps their keys in a file of their own, as `nv key` would in ~/.config/nv/keys.
as() {
  local who="$1"
  shift
  env -u NV_TOKEN NV_KEYS="$work/keys-$who" "$nv" "$@"
}
# A push that has to be refused: by the server, for the reason given. A push that fails any other
# way (the server out of reach, a workspace in a bad state) is a failed check, not a refusal.
refused() {
  local who="$1" dir="$2" why="$3" what="$4" said
  if said="$(as "$who" push "$dir" 2>&1 > /dev/null)"; then fail "$what pushed"; fi
  [[ "$said" == *"the server refused the key"*"$why"* ]] || fail "$what was to be refused for its key, and its push failed otherwise: $said"
}
printf '%s\n' "$admin" | as owner key "$server" > /dev/null
as owner grant "$url" writer write > "$work/writer.key"
as owner grant "$url" reader read > "$work/reader.key"
as writer key "$url" < "$work/writer.key" > /dev/null
as reader key "$url" < "$work/reader.key" > /dev/null

# The writer starts the ref.
env -u NV_TOKEN "$nv" git init -q -b main "$work/w" > /dev/null
printf 'first\n' > "$work/w/a.txt"
as writer commit "$work/w" "first" > /dev/null
as writer remote "$work/w" "$url" main > /dev/null
as writer push "$work/w" > /dev/null || fail "a writer's first push was refused"

# The reader clones it and has the file; the reader's push is refused, and nothing of it lands.
as reader clone "$url" main "$work/r" > /dev/null || fail "a reader could not clone"
cmp -s "$work/w/a.txt" "$work/r/a.txt" || fail "the reader's clone does not have the writer's file"
printf 'from the reader\n' > "$work/r/a.txt"
as reader commit "$work/r" "not allowed" > /dev/null
refused reader "$work/r" "may read" "a key that only reads"

# The writer's second commit lands, and a later clone has it.
printf 'second\n' > "$work/w/b.txt"
as writer commit "$work/w" "second" > /dev/null
as writer push "$work/w" > /dev/null || fail "a writer's second push was refused"
as owner clone "$url" main "$work/o" > /dev/null || fail "a clone with the server's key failed"
cmp -s "$work/w/b.txt" "$work/o/b.txt" || fail "a later clone does not have the second commit"

# A key taken back is refused by the next request.
as owner revoke "$url" writer > /dev/null
printf 'third\n' > "$work/w/c.txt"
as writer commit "$work/w" "after revoke" > /dev/null
refused writer "$work/w" "opens nothing" "a key taken back"

say "check-server: $server passed"
