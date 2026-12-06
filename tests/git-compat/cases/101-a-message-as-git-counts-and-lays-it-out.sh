# A message of nothing but sign-off lines and blank ones is empty to Git, and no commit is made of
# it; and the default layout of `log` and `show` puts a message's tabs out to every eighth column
# (sixteenth round: nv committed the sign-off, and printed the tabs as they were).
git init -q -b main repo && cd repo
echo a > f && git add f
git commit -q -m "Signed-off-by: A U Thor <author@example.com>"; echo "commit: $?"
git commit -q -m "Signed-off-by: A U Thor <author@example.com>" -m "Signed-off-by: C O Mitter <committer@example.com>"; echo "commit: $?"
git commit -q -m "$(printf 'Signed-off-by: A\n\n  \nSigned-off-by: B')"; echo "commit: $?"
git commit -q -m "$(printf 'Signed-off-by:x')"; echo "commit: $?"
git log --format=%s
echo b > f
git commit -q -a -m "$(printf 'subject\twith a tab\n\n\tindented\tby tabs\nab\tc\tdefghij\tk\n12345678\tx')"
git log | sed -n '5,$p'
git show | sed -n '5,9p'
git log --format=%B -1
