#!/bin/sh
# Plasma runs shutdown scripts after apps have accepted logout, before
# asking ksmserver and KWin to quit. A crash before this point stays a crash.
state=/var/lib/localdesktop/session
[ -n "$LOCALDESKTOP_ATTEMPT_ID" ] && [ ! -e "$state/kwin-crash" ] || exit 0
printf '%s\n' "$LOCALDESKTOP_ATTEMPT_ID" > "$state/plasma-logout"
