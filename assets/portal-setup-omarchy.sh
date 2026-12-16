#!/bin/bash
# Install only the upstream desktop payload. Android owns boot, hardware and
# power management. Keep Portal's pacman repositories and Qt plugins intact.
set -euo pipefail
state=/var/lib/localdesktop
dest=/opt/portal-omarchy-4.6.1
user=$(cat "$state/desktop-user" 2>/dev/null || echo desktop)
[[ $user =~ ^[a-z_][a-z0-9_-]*$ && $user != root ]]
for tool in Hyprland start-hyprland hyprctl bsdtar curl foot quickshell jq socat xdg-terminal-exec; do
    command -v "$tool" >/dev/null || { echo "Missing $tool" >&2; exit 1; }
done
if [[ ! -e /usr/lib/libaquamarine.so.15 ]]; then
    echo "This Hyprland version needs a newer Portal display backend." >&2
    exit 1
fi

if [[ ! -f $dest/.complete || ! -x $dest/usr/bin/quickshell || ! -f $dest/usr/share/omarchy/shell/shell.qml ]]; then
    mkdir -p /opt
    staging=$(mktemp -d /opt/.portal-omarchy.XXXXXXXX)
    trap 'rm -rf -- "$staging"' EXIT
    fetch() {
        local file=$1.pkg.tar.zst digest=$2
        shift 2
        curl -fsSL --proto '=https' --connect-timeout 20 --max-time 360 --retry 2 \
            "https://pkgs.omarchy.org/stable/aarch64/$file" -o "$staging/package"
        echo "$digest  $staging/package" | sha256sum -c -
        bsdtar -xf "$staging/package" -C "$staging" "$@"
    }
    fetch omarchy-4.6.1-1-aarch64 af962aa484c8a491ce8070c7d9694248001b160ada563bfe784d82fe79abec59 usr/share/omarchy usr/bin
    fetch omarchy-settings-4.6.1-1-aarch64 5a15101d8e90bf5352b99ff2d4145124331a76a0d8ee68240b41fd2e6786d0f0 usr/share/omarchy usr/share/fonts
    fetch quickshell-0.3.2.r7.g2b4501a-15-aarch64 bd2937fea9d85852b4b4c8d15ac726381f5f54a9d4ce299c332e089a66535e55 usr/bin usr/lib
    fetch omarchy-themes-backgrounds-2026.12.01-1-any 3e13538737a8f27b29a99a5c2c9144b24dced74118f5954d99c256115844ef21 usr/share/omarchy/themes
    rm "$staging/package"
    # Package symlinks assume /usr. Keep the entire tree session-local.
    rm -r "$staging/usr/share/omarchy/bin"
    ln -s ../../bin "$staging/usr/share/omarchy/bin"
    ln -sfn quickshell "$staging/usr/bin/qs"
    ln -s /usr/local/lib/portal/portal-uwsm-app "$staging/usr/bin/uwsm-app"
    chmod 755 "$staging"
    touch "$staging/.complete"
    if [[ -e $dest ]]; then
        # Retain a damaged installation until the replacement is ready.
        backup=$(mktemp -d /opt/.portal-omarchy-incomplete.XXXXXXXX)
        mv -T "$dest" "$backup"
    fi
    mv -T "$staging" "$dest" || {
        if [[ -n ${backup:-} ]]; then mv -T "$backup" "$dest"; fi
        exit 1
    }
    trap - EXIT
fi

# Seed only missing user files. Switching back must preserve customizations.
runuser -u "$user" -- env HOME="/home/$user" OMARCHY_PATH="$dest/usr/share/omarchy" \
    PATH="$dest/usr/bin:/usr/local/bin:/usr/bin" bash -eu <<'USER'
cd "$HOME"
mkdir -p .config/omarchy .config/foot .local/state/omarchy/current
if [[ ! -e .config/omarchy/shell.json ]]; then
    jq '.idle = {screensaver:0,lock:0} | .dock.pinned = [] |
        .bar.layout.right |= map(select(.id | IN("omarchy.tray","omarchy.audio","omarchy.monitor","omarchy.power"))) |
        .bar.layout.centerEnd = []' "$OMARCHY_PATH/config/omarchy/shell.json" > .config/omarchy/shell.json.tmp
    mv .config/omarchy/shell.json.tmp .config/omarchy/shell.json
fi
if [[ ! -e .config/foot/foot.ini ]]; then
    cp "$OMARCHY_PATH/config/foot/foot.ini" .config/foot/
fi
if [[ ! -e .config/hyprland-xdg-terminals.list ]]; then
    echo foot.desktop > .config/hyprland-xdg-terminals.list
fi
cd .local/state/omarchy/current
if [[ ! -f theme/colors.toml ]]; then
    mkdir -p next-theme
    cp "$OMARCHY_PATH/themes/tokyo-night/colors.toml" next-theme/
    omarchy-theme-set-templates
    mv -T next-theme theme
    echo tokyo-night > theme.name
fi
if [[ ! -e background ]]; then
    ln -sfn "$OMARCHY_PATH/themes/tokyo-night/backgrounds/0-liftoff.webp" background
fi
USER
printf 'omarchy\n' > "$state/desktop-shell.tmp"
mv "$state/desktop-shell.tmp" "$state/desktop-shell"
