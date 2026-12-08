#!/bin/sh
# Git, slow at one moment, as on a loaded machine (`NV_REAL_GIT` points nv at it): SLOW_AT=repair
# waits 3 s before the first Git command `bring_index_up` runs; SLOW_AT=stepgit before the step's
# `git commit` starts.
case "$SLOW_AT:$*" in
  repair:*rev-parse*HEAD^*) sleep 3 ;;
  stepgit:*" commit "*) [ -n "${GIT_INDEX_FILE:-}" ] && sleep 3 ;;
esac
exec git "$@"
