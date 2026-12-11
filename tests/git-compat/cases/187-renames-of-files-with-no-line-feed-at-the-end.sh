# needs Git 2.56
# What follows the last line feed counts towards a rename's score in Git 2.56, as nv counts it
# (forty-third round: a tester running Git 2.43, which does not count it, found nv pairing files
# 2.43 leaves as a removal and an addition).
git init -q -b main repo && cd repo
printf 'delta\neta' > old && printf 'eta\ntheta\neta\nzeta\nalpha\neps\niota' > f && git add . && git commit -q -m one
git mv old new && printf 'zeta\ndelta\neta' > new
git mv f g && printf 'zeta\ntheta\nzeta\nkappa\ntheta\nalpha\niota' > g && git add -A
git status --short
git diff --cached --name-status
git commit -q -m two && git show --stat --format=%s
