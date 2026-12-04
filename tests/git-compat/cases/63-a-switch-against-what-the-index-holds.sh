# `switch` and `checkout` where the index, the files and the commit gone to do not agree
# (thirteenth round, fourth pass). Each file is named by what HEAD, the index, the disk and the
# target have of it: a letter for a content, `_` for none. Git goes by the index: where it has
# what the target has, nothing is written and the file stays as it is; where it has what HEAD
# has, the target's is written unless the file on disk was changed (a file that is gone was not).
set_up() { # <name>: a repository of its own for each, so that one refusal does not hide another
  rm -rf "$1" && git init -q -b main "$1" && cd "$1" || exit 1
  for f in aaab aa_b ab_b abbb abcb abab aa_a aaaa abbc aacb; do echo A > $f; done
  git add -A && git commit -q -m one
  git checkout -q -b target
  for f in aaab aa_b ab_b abbb abcb abab aacb _aaa _aba _ab_b; do echo B > $f; done
  echo A > _aaa; echo A > _aba; echo C > abbc
  git add -A && git commit -q -m target && git checkout -q main
}
go() { # <name> <command...>: the state is made, then the branch gone to both ways
  name=$1; shift
  for verb in switch checkout; do
    set_up "$name-$verb"; "$@"
    git $verb target; echo "$name by $verb: $?"
    git status --porcelain -b; for f in *; do printf '%s=%s ' "$f" "$(cat "$f")"; done; echo
    cd ..
  done
}
s_aaa() { echo A > _aaa; git add _aaa; };                 go _AAA s_aaa
s_aba() { echo A > _aba; git add _aba; echo B > _aba; };  go _ABA s_aba
s_abb() { echo B > _ab_b; git add _ab_b; rm _ab_b; };     go _AB_B s_abb
aa_b()  { rm aa_b; };                                     go AA_B aa_b
ab_b()  { echo B > ab_b; git add ab_b; rm ab_b; };        go AB_B ab_b
abbb()  { echo B > abbb; git add abbb; };                 go ABBB abbb
abcb()  { echo B > abcb; git add abcb; echo C > abcb; };  go ABCB abcb
abab()  { echo B > abab; git add abab; echo A > abab; };  go ABAB abab
aa_a()  { rm aa_a; };                                     go AA_A aa_a
# And what Git does refuse: the index has neither what HEAD has nor what the target has; the
# index is as HEAD and the file was changed.
abbc()  { echo B > abbc; git add abbc; };                 go ABBC abbc
aacb()  { echo C > aacb; };                               go AACB aacb
# A removal staged, the file still there, of a file the target has as HEAD has it and as it has not.
rm_kept() { git rm -q --cached aaaa; };                   go A_AA rm_kept
