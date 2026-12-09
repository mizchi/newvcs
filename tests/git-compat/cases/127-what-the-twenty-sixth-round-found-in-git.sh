# The twenty-sixth round (a twin directory under real Git, random histories and command lines).
# A file taken out of the index (`rm --cached`) and added again is stored by its rules of line
# endings: nv read it as it is on disk, staged its CRLF, and committed another blob.
git init -q -b main again && cd again
printf '* text=auto\n' > .gitattributes
printf 'a\r\nb\r\n' > k.log
git add -A 2>/dev/null; git commit -q -m one
git rm --cached -q -- k.log
git add -A 2>/dev/null
git status --porcelain
git commit -qm two; echo "commit: $?"
git ls-tree HEAD k.log
cd ..

# A file staged as new under `text`, then left out by `.gitignore`: still the file staged, by its
# rules (nv read it again without them, listed it `AM`, and `commit -a` stored its CRLF).
git init -q -b main ignored && cd ignored
printf '*.txt text\n' > .gitattributes
printf 'a\r\nb\r\n' > f.txt
git add -A 2>/dev/null
printf 'f.txt\n' > .gitignore
git status --porcelain
git commit -q -a -m one 2>/dev/null
git rev-parse HEAD
git ls-tree HEAD f.txt
cd ..

# Staged under `text`, then left out by a rule for its directory: the same.
git init -q -b main ignored-dir && cd ignored-dir
printf '*.txt text\n' > .gitattributes
mkdir node && printf 'a\r\nb\r\n' > node/f.txt
git add -A 2>/dev/null
printf 'node/\n' > .gitignore
git status --porcelain
git commit -q -a -m one 2>/dev/null
git ls-tree -r HEAD
cd ..

# A switch writes a file by the attributes of the index it leaves, and by the disk's only where
# the index has none: nv wrote by an edit of `.gitattributes` not committed, or staged one way
# and edited another.
git init -q -b main switch && cd switch
printf 'x\n' > .gitattributes
git add .; git commit -qm base
git branch topic
git switch -q topic
printf 'a\nb\n' > k.c
git add k.c; git commit -qm 'add k.c on topic'
git switch -q main
printf '*.c text eol=crlf\n' > .gitattributes
git switch topic
od -c k.c
git status --porcelain
git switch -q main
printf '*.c -text\n' > .gitattributes; git add .gitattributes
printf '*.c text eol=crlf\n' > .gitattributes
git checkout topic
od -c k.c
cd ..

# The other way: the attributes committed say `eol=crlf`, the disk's `text=auto`.
git init -q -b main switch-crlf && cd switch-crlf
printf '*.c text eol=crlf\n' > .gitattributes
git add .; git commit -qm base
git switch -q -c topic
printf 'a\nb\n' > k.c
git add -A; git commit -qm 'add k.c on topic'
git switch -q main
printf '* text=auto\n' > .gitattributes
git switch topic
od -c k.c
cd ..

# A tracked file the branch gone to does not have, made a directory, its removal not staged:
# changed, to Git, when the directory is empty or holds only what the rules leave out (nv
# switched over it), and a directory that would lose untracked files when it holds them.
for what in ignored empty untracked; do
  git init -q -b main "dir-$what" && cd "dir-$what"
  git commit -q --allow-empty -m base
  git switch -q -c b2
  echo tracked > node; git add node; git commit -qm 'node on b2'
  rm node; mkdir node
  case $what in ignored) echo new > node/inner.o; echo '*.o' > .gitignore ;; untracked) echo new > node/inner.txt ;; esac
  git checkout main; echo "$what: $?"
  git branch --show-current
  git status --porcelain
  cd ..
done

# A directory removed with its `.gitattributes`: what it said is read from the index, and a file
# it called `binary` is shown as binary (nv showed its lines).
git init -q -b main gone-dir && cd gone-dir
mkdir dir; printf 'eta\ntheta\n' > dir/e.bin
printf '*.bin binary\n' > dir/.gitattributes
git add -A; git commit -qm one
rm -rf dir
git diff -- dir/e.bin
git diff --stat
cd ..
