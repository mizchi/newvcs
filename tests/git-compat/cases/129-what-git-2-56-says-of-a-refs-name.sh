# needs Git 2.56
# Where Git 2.56 says other than Git 2.43 of a name a branch or a tag may not have, nv says
# what 2.56 does (macOS CI's Git: case 128 had Git 2.43's).
git init -q -b main names && cd names
echo a > a; git add a; git commit -qm one
# A branch's name refused says where the rules are, unless the hint is turned off; a tag's
# does not.
git branch a..b 2>&1; echo "branch: $?"
git tag a..b 2>&1; echo "tag: $?"
git config advice.refSyntax false
git branch a..b 2>&1; echo "branch: $?"
git config --unset advice.refSyntax
# `HEAD` is no tag's name, as it is no branch's (Git 2.43 made the tag).
git tag HEAD 2>/dev/null; echo "tag: $?"
git tag
git branch HEAD 2>&1; echo "branch: $?"
git branch
