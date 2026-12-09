# `status.displayCommentPrefix` has the long status say each line as a comment (`# `, or `#`
# before a tab and alone for an empty line), as in the message an editor is given, but for what
# it says last of what there is to commit; `commit` says it so too where it has nothing to commit.
# The thirtieth round's twin tester found nv passed it over. Settings of listings that leave them
# as they are change nothing: `tag.sort` and `branch.sort` by name, `column.*` never.
git init -q -b main repo && cd repo
p() { GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=status.displayCommentPrefix GIT_CONFIG_VALUE_0=true git "$@"; echo "$*: $?"; }
p status
echo one > f && git add f && p status
git commit -q -m one && p status
echo two >> f && echo new > g && echo s > s && git add s && p status
p status --short
git commit -q -m two && p status
git rm -q --cached f && p status
git commit -q -m three && p commit -m four
GIT_CONFIG_COUNT=2 GIT_CONFIG_KEY_0=status.displayCommentPrefix GIT_CONFIG_VALUE_0=1 GIT_CONFIG_KEY_1=core.commentChar GIT_CONFIG_VALUE_1=';' git status
git branch b && git tag t1 && git tag t2
GIT_CONFIG_COUNT=3 GIT_CONFIG_KEY_0=tag.sort GIT_CONFIG_VALUE_0=refname GIT_CONFIG_KEY_1=column.ui GIT_CONFIG_VALUE_1=never GIT_CONFIG_KEY_2=column.tag GIT_CONFIG_VALUE_2='never,dense' git tag
GIT_CONFIG_COUNT=2 GIT_CONFIG_KEY_0=branch.sort GIT_CONFIG_VALUE_0=refname GIT_CONFIG_KEY_1=column.branch GIT_CONFIG_VALUE_1=never git branch
GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=column.status GIT_CONFIG_VALUE_0=never git status
