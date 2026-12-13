#!/bin/sh
if [ ! -x /usr/bin/bwrap ] || [ -e /run/portal-bwrap-failed ]; then
    echo "Portal: bubblewrap unavailable in this workspace. Command refused." >&2
    exit 126
fi
exec /usr/bin/bwrap "$@"
