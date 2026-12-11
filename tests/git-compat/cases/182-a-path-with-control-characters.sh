# A path with control characters is quoted as Git quotes it: `\a \b \t \n \v \f \r` by name, the
# rest in octal (forty-third round: nv wrote `\007` where Git writes `\a`).
git init -q -b main repo && cd repo
printf x > "$(printf 'b\ac\bd\ve\ff\rg')" && printf y > "$(printf 'h\001i\033j')"
git status --short
git add -A && git status --short && git commit -q -m one
git show --stat --format=%s HEAD
git diff --name-only HEAD~0 HEAD
git ls-tree -r --name-only HEAD
