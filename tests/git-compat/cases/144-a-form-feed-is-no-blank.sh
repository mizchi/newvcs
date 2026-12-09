# To Git a blank is a space, a tab, a line feed or a carriage return (`isspace` in its own
# `sane_ctype`), not a form feed or a vertical tab: a message of a form feed is a message, and a
# line of one does not end a subject. The thirtieth round's twin tester found nv took the first
# for empty, and aborted the commit.
git init -q -b main repo && cd repo
git commit -q --allow-empty -m "$(printf '\f')"; echo "commit: $?"
git commit -q --allow-empty -m "$(printf 'one\n\f\ntwo\n\v\n\nbody')"; echo "commit: $?"
git commit -q --allow-empty -m "$(printf ' \t\n\r\n')"; echo "commit: $?"
git log --format='[%s] [%b]' | od -c
git log --oneline | od -c
git log --format=%H
