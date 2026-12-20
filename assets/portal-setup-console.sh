#!/bin/sh
set -eu
test -x /usr/bin/foot
mkdir -p /var/lib/localdesktop
printf 'console\n' > /var/lib/localdesktop/desktop-shell
