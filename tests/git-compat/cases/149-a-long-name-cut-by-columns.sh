# needs Git 2.56
# A name too long for a stat's column loses its start, as many columns of it as it must, and then
# what comes before its next slash. Git 2.43 took off as many bytes as columns were too many, so
# that a name of wide characters kept more than fits; 2.56 counts columns. Thirtieth round, with
# case 148.
git init -q -b main repo && cd repo
mkdir -p 長い名前の/ディレクトリ && printf 'u\n' > 長い名前の/ディレクトリ/ファイル.txt
long=$(printf 'long/e\314\201e\314\201e\314\201e\314\201e\314\201e\314\201e\314\201')
mkdir -p "$long" && printf 'u\n' > "$long/x.txt"
git add -A && git commit -q -m long
for columns in 25 30 34 40; do
  COLUMNS=$columns GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=core.quotePath GIT_CONFIG_VALUE_0=false git show --stat --format=
done
