# Where several shortest diffs exist, the lines Git shows and blames (mizchi/newvcs#60): its
# indentation heuristic, which looks at the whole of both files, and for `blame`, which writes no
# context, what it leaves out before it compares (the common tail, in blocks of 1,024 bytes).
git init -q -b main repo && cd repo
# A test added before another: the run that starts with `#[test]`, not with `fn`.
printf 'fn a() {\n  x();\n}\n\n#[test]\nfn b() {\n  y();\n}\n' > t.rs
git add t.rs && git commit -q -m one
printf 'fn a() {\n  x();\n}\n\n#[test]\nfn n() {\n  z();\n}\n\n#[test]\nfn b() {\n  y();\n}\n' > t.rs
git commit -q -am added
echo '== show'; git show --format= HEAD
echo '== blame'; git blame t.rs
# A run that could slide past what both files start with.
printf '}\n\n' > u.rs; for i in 1 2 3 4 5 6; do printf 'fn f%s() {\n  a();\n}\n\n' $i >> u.rs; done
git add u.rs && git commit -q -m u
{ printf '}\n\n'; for i in 1 2 3; do printf 'fn f%s() {\n  a();\n}\n\n' $i; done
  printf 'fn g() {\n  b();\n}\n\n'
  for i in 4 5 6; do printf 'fn f%s() {\n  a();\n}\n\n' $i; done; } > u.rs
git commit -q -am u2
echo '== show u'; git show --format= HEAD
# One line added to a long run of equal lines that goes on past 1,024 bytes of a common tail:
# the diff of `show` puts it at the end of the run, the one of `blame` where its look stops.
{ echo a; for i in $(seq 1 1500); do echo x; done; echo end; } > v.txt
git add v.txt && git commit -q -m v
{ echo a; for i in $(seq 1 1501); do echo x; done; echo end; } > v.txt
git commit -q -am v2
echo '== show v'; git show --format= HEAD
echo '== blame v'; git blame v.txt | cut -c1-8 | uniq -c
