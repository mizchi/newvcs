# A file the index has and the directory does not: Git will not move it, and removes it without
# asking, since there is nothing in the file to lose.
git init -q -b main repo && cd repo
mkdir d d/s && echo 1 > d/a && echo 2 > d/b && echo 3 > d/s/c && echo t > top
git add . && git commit -q -m one

# Added, then gone.
mkdir n && echo x > n/x && echo y > n/y && git add n && rm n/y
git status --porcelain
git mv n e 2>/dev/null; echo "mv of a directory with an added file that is gone: $?"
git status --porcelain; ls
git rm -q n/y 2>/dev/null; echo "rm of a file added and gone: $?"
git status --porcelain
git mv n e 2>/dev/null; echo "mv of the directory once the index has only what is there: $?"
git status --porcelain; ls

# Committed, then gone.
rm d/b d/s/c
git mv d f 2>/dev/null; echo "mv of a directory with a committed file that is gone: $?"
rm top; git mv top t2 2>/dev/null; echo "mv of a file that is gone: $?"
git mv d/b d/z 2>/dev/null; echo "mv of a file that is gone, in a directory: $?"
(cd d && git mv s ../q 2>/dev/null; echo "mv of a directory below, from inside: $?")
git status --porcelain; ls
git rm d/b 2>/dev/null; echo "rm of a committed file that is gone: $?"
git status --porcelain

# Staged, then gone: nothing staged is in the file to lose, and the index forgets it.
echo m > m && git add m && echo mm > m
git rm --cached m 2>/dev/null; echo "rm --cached of a file added and edited: $?"
rm m
git rm --cached m 2>/dev/null; echo "rm --cached of a file added and gone: $?"
echo more >> d/a && git add d/a && rm d/a
git status --porcelain
git rm --cached d/a 2>/dev/null; echo "rm --cached of a file staged and gone: $?"
git status --porcelain
echo k > k && git add k && rm k
git rm -r . 2>/dev/null; echo "rm of everything, one of them added and gone: $?"
git status --porcelain
