#!/bin/bash
# Omarchy's user-space packages for Arch Linux ARM. Keep the OS repositories,
# boot loader, kernel, system services and compositor integration under Portal.
set -euo pipefail
state=/var/lib/localdesktop
dest=/opt/portal-omarchy-4.6.1
cache=/var/cache/portal-omarchy
lock=/usr/local/lib/portal/omarchy-packages.sha256
user=$(cat "$state/desktop-user" 2>/dev/null || echo desktop)
[[ $user =~ ^[a-z_][a-z0-9_-]*$ && $user != root ]]
for tool in Hyprland start-hyprland hyprctl bsdtar curl foot quickshell jq socat xdg-terminal-exec; do
    command -v "$tool" >/dev/null || { echo "Missing $tool" >&2; exit 1; }
done
if [[ ! -e /usr/lib/libaquamarine.so.15 ]]; then
    echo "This Hyprland version needs a newer Portal display backend." >&2
    exit 1
fi

fetch() {
    local digest=$1 file=$2
    if [[ -f $file ]] && echo "$digest  $file" | sha256sum --status -c -; then
        return
    fi
    curl -fsSL --proto '=https' --connect-timeout 20 --max-time 360 --retry 2 \
        "https://pkgs.omarchy.org/stable/aarch64/$file" -o "$file.part"
    echo "$digest  $file.part" | sha256sum -c -
    mv -T "$file.part" "$file"
}
export -f fetch
if [[ ! -f $dest/.desktop-v2 || ! -x $dest/usr/bin/quickshell || ! -f $dest/usr/share/omarchy/shell/shell.qml ]]; then
    mkdir -p /opt "$cache"
    cd "$cache"
    staging=$(mktemp -d /opt/.portal-omarchy.XXXXXXXX)
    trap 'rm -rf -- "$staging"' EXIT
    # Resolve distribution-specific package suffixes from the pinned base
    # package list. A prefix must identify exactly one entry in that release.
    read -r digest core < "$lock"
    fetch "$digest" "$core"
    bsdtar -xf "$core" -C "$staging" usr/share/omarchy usr/bin
    base="$staging/usr/share/omarchy/install/omarchy-base.packages"
    manifest="$staging/sha256sums"
    while read -r digest file; do
        if [[ $file =~ ^@([a-z0-9]+)@(-.*)$ ]]; then
            prefix=${BASH_REMATCH[1]}
            suffix=${BASH_REMATCH[2]}
            mapfile -t matches < <(grep -E "^${prefix}-[a-z0-9-]+$" "$base")
            if (( ${#matches[@]} != 1 )); then
                echo "Expected a unique Omarchy package for $prefix" >&2
                exit 1
            fi
            file="${matches[0]}$suffix"
        fi
        printf '%s  %s\n' "$digest" "$file"
    done < "$lock" > "$manifest"
    # Cache only verified packages across retries, including interrupted installs.
    xargs -r -n2 -P4 bash -ec 'fetch "$1" "$2"' _ < "$manifest"
    sha256sum --quiet -c "$manifest"
    apps=()
    while read -r digest file; do
        case $file in
            "$core") continue ;;
            omarchy-settings-*)
                bsdtar -xf "$file" -C "$staging" usr/share/omarchy usr/share/fonts usr/share/icons \
                    usr/share/applications usr/share/xdg-terminal-exec etc/skel/.config etc/skel/.local/share/applications ;;
            quickshell-*) bsdtar -xf "$file" -C "$staging" usr/bin usr/lib ;;
            omarchy-themes-*) bsdtar -xf "$file" -C "$staging" usr/share/omarchy/themes ;;
            *) apps+=("$file") ;;
        esac
    done < "$manifest"

    # Pacman resolves dependencies from Portal's Arch repositories. Only add
    # missing packages, so upgrading an existing workspace never downgrades it.
    mapfile -t names < <(pacman -Qqp "${apps[@]}" 2>/dev/null || true)
    declare -A installed=()
    while read -r pkg; do installed[$pkg]=1; done < <(pacman -Qq)
    (( ${#names[@]} == ${#apps[@]} ))
    needed=()
    for i in "${!apps[@]}"; do
        [[ ${installed[${names[i]}]:-} ]] || needed+=("${apps[i]}")
    done
    if (( ${#needed[@]} )); then
        pacman -U --noconfirm --needed "${needed[@]}"
    fi

    # Session-only application entries, terminal preferences, icons and MIME
    # defaults. No duplicate web shortcuts in other desktops on this workspace.
    cp -a "$staging/etc/skel/.local/share/applications/." "$staging/usr/share/applications/"
    update-desktop-database "$staging/usr/share/applications"
    rm -r "$staging/usr/share/omarchy/bin"
    ln -s ../../bin "$staging/usr/share/omarchy/bin"
    ln -sfn quickshell "$staging/usr/bin/qs"
    ln -s /usr/local/lib/portal/portal-uwsm-app "$staging/usr/bin/uwsm-app"

    # Only run user-session theme hooks. A full installation also retints
    # machine-wide policy and boot assets through privileged /usr/bin writers.
    # Do not grant sudo privileges or prompt on every theme change.
    (
        cd "$staging/usr/bin"
        for writer in $(grep -l '^PACKAGED_PATH=/usr/bin/' omarchy-theme-set-*); do
            for hook in $(grep -l -E "^(exec )?$writer " omarchy-theme-set-*); do
                sed -i "/^  $hook$/d" omarchy-theme-set
            done
        done
    )
    chmod 755 "$staging"
    touch "$staging/.complete" "$staging/.desktop-v2"
    if [[ -e $dest ]]; then
        backup=$(mktemp -d /opt/.portal-omarchy-incomplete.XXXXXXXX)
        mv -T "$dest" "$backup"
    fi
    mv -T "$staging" "$dest" || {
        if [[ -n ${backup:-} ]]; then mv -T "$backup" "$dest"; fi
        exit 1
    }
    trap - EXIT
    # The managed package cache is needed only for resuming interrupted installs.
    while read -r digest file; do rm -f -- "$file"; done < "$dest/sha256sums"
fi

# Some packaged defaults load shared data from the upstream absolute path.
if [[ ! -e /usr/share/omarchy && ! -L /usr/share/omarchy ]]; then
    ln -s "$dest/usr/share/omarchy" /usr/share/omarchy
fi
runuser -u "$user" -- env HOME="/home/$user" OMARCHY_PATH="$dest/usr/share/omarchy" \
    PATH="$dest/usr/bin:/usr/local/bin:/usr/bin" bash -eu <<'USER'
cd "$HOME"
mkdir -p .config/omarchy/themes .config/btop/themes .local/state/omarchy/current
profile=.local/state/omarchy/portal-profile-v2
if [[ ! -e $profile ]]; then
    # Use the actual Omarchy skeleton, skipping machine/session ownership.
    skel="$OMARCHY_PATH/../../../etc/skel/.config"
    for entry in "$skel"/*; do
        case ${entry##*/} in autostart|wireplumber|fcitx5|git|hypr|omarchy) continue ;; esac
        cp -r --update=none "$entry" .config/
    done
    mkdir -p .config/hypr
    cp --update=none "$skel/hypr/"{bindings,input,looknfeel,autostart}.lua .config/hypr/
    defaults="$skel/omarchy/shell.json"
    settings=.config/omarchy/shell.json
    if [[ ! -e $settings ]]; then
        jq '.idle = {screensaver:0,lock:0}' "$defaults" > "$settings.tmp"
        mv "$settings.tmp" "$settings"
    elif [[ ! -L $settings ]]; then
        # Migrate the original empty dock once, keeping personal pins and order.
        jq --slurpfile stock "$defaults" '
            .dock.pinned |= reduce $stock[0].dock.pinned[] as $pin
                (. // []; if index($pin) then . else . + [$pin] end)' "$settings" > "$settings.tmp"
        mv "$settings.tmp" "$settings"
    fi
    cp -r --update=none "$skel/omarchy/." .config/omarchy/
    if [[ ! -e .bashrc && ! -L .bashrc ]]; then
        echo 'if [[ $XDG_CURRENT_DESKTOP == Hyprland && -n $OMARCHY_PATH ]]; then source "$OMARCHY_PATH/default/bash/rc"; fi' > .bashrc
    fi
    if [[ ! -e .config/btop/themes/current.theme && ! -L .config/btop/themes/current.theme ]]; then
        ln -s "$HOME/.local/state/omarchy/current/theme/btop.theme" .config/btop/themes/current.theme
    fi
    if [[ ! -e .config/hyprland-xdg-terminals.list ]]; then
        cp "$OMARCHY_PATH/../xdg-terminal-exec/hyprland-xdg-terminals.list" .config/
    fi
    current=.local/state/omarchy/current
    theme=$(cat "$current/theme.name" 2>/dev/null || omarchy-theme-default)
    OMARCHY_THEME_HEADLESS=1 omarchy-theme-set "$theme"
    omarchy-theme-set-qt
    touch "$profile"
fi
# The preview profile removed bar plugins, including panels used by the
# dock. Restore only sections still identical to those preview defaults.
bar_profile=.local/state/omarchy/portal-bar-v2
settings=.config/omarchy/shell.json
if [[ ! -e $bar_profile && -f $settings && ! -L $settings ]]; then
    jq --slurpfile stock "$OMARCHY_PATH/config/omarchy/shell.json" '
        .bar.layout |= (
            if .right == [{"id":"omarchy.tray"},{"id":"omarchy.audio"},{"id":"omarchy.monitor"},{"id":"omarchy.power"}]
            then .right = $stock[0].bar.layout.right
                | if .centerEnd == [] then .centerEnd = $stock[0].bar.layout.centerEnd else . end
            else . end
        )' "$settings" > "$settings.tmp"
    mv "$settings.tmp" "$settings"
    touch "$bar_profile"
fi
USER
printf 'omarchy\n' > "$state/desktop-shell.tmp"
mv "$state/desktop-shell.tmp" "$state/desktop-shell"
