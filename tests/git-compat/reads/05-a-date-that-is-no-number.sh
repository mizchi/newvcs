# A commit whose date is not a number, which Git's own commands do not write and `hash-object
# --literally` does: Git reads it as the start of 1970, and nv read the text as the zone and
# stopped where it cut a letter in two (a review of mizchi/newvcs#44).
#@ git
git init -q -b main . && echo a > a.txt && git add a.txt
t=$(git write-tree)
c=$(printf 'tree %s\nauthor A <a@example.com> \303\251 +0100\ncommitter C <c@example.com> 1700000001 -0500\n\nno date\n' "$t" | git hash-object -t commit -w --stdin --literally)
git update-ref refs/heads/main "$c"
#@ read
git rev-parse HEAD
git log --format='%an|%ae|%cn|%ce|%ct|%s'
git log
