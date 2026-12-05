# Git takes a commit with two spaces before a date, or a tab, though it never writes one (the
# thirteenth round's third pass: nv refused it); whoever is asked reads it, and its id stays.
#@ git
git init -q -b main . && echo a > a.txt && git add a.txt
t=$(git write-tree)
c=$(printf 'tree %s\nauthor A U Thor <a@example.com>  1700000000 +0100\ncommitter C <c@example.com> \t1700000001 -0500\n\nspaced\n' "$t" | git hash-object -t commit -w --stdin)
git update-ref refs/heads/main "$c"
#@ read
git rev-parse HEAD
git log --format='%an|%ae|%at|%cn|%ce|%ct|%s'
git log
git cat-file -p HEAD | tail -n +2
