#!/bin/bash
# One fullscreen Wayland terminal on Portal's socket, with no guest compositor.
set -eu
plan=/var/lib/localdesktop/initial-setup-plan-v2
config="$HOME/.config/portal/console.ini"
if [[ ! -f $config ]]; then
    mkdir -p "${config%/*}"
    scale=$(awk -F= '$1=="scale" && $2 > 0 && $2 <= 5 {print $2}' "$plan" 2>/dev/null || :)
    size=$(awk -v scale="${scale:-2}" 'BEGIN {printf "%d", 14 * scale}')
    {
        echo "font=monospace:pixelsize=$size"
        echo 'pad=16x16'
        if grep -qs '^appearance=light$' "$plan"; then
            printf '[colors-dark]\nbackground=f8f9fc\nforeground=19232d\n'
        fi
    } > "$config"
fi
echo "$$" > "$XDG_RUNTIME_DIR/portal-console.pid"
trap 'kill -TERM "$child" 2>/dev/null || true; wait "$child" || true; exit 0' TERM
/usr/bin/foot -c "$config" -F -T "Portal Console" -o locked-title=yes -L &
child=$!
/usr/local/bin/localdesktop-apply-initial-appearance &
wait "$child"
