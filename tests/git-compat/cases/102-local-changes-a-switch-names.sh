# What a switch says of the changes it carries is named from the top of the tree, as Git names it
# there, and a file that is now a link, or a link now a file, is a change of type; and the changes
# a reset leaves call a file that is now a directory a change of type too (sixteenth round: named
# from where the command ran, with no `T`; `D` after the reset).
git init -q -b main repo && cd repo
mkdir d && echo a > d/f && echo b > t && ln -s d l && git add -A && git commit -q -m one
git branch side
echo x >> d/f && rm t && ln -s d t && rm l && echo now-a-file > l
cd d
git switch side; echo "switch: $?"
git checkout main; echo "checkout: $?"
git add ../t && git switch side; echo "switch: $?"
cd ..
git reset -q --hard
echo a > b && git add b && git commit -q -m b && rm b && mkdir b && echo x > b/x
git reset
