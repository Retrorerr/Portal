#!/bin/bash
# The Hyprland that last worked, for when an update brings one that doesn't.
#
# Portal draws through its own Aquamarine library, built against one Hyprland.
# A distribution update can install a newer one before Portal has a library for
# it, which on its own would leave no desktop to start. So a copy of what last
# drew a desktop is kept beside the packages, which stay updated, and is used
# until the installed one works again.
#
# Sourced by the session launchers for hyprland_choose. Run by the session
# supervisor:  --save    this desktop works: keep a copy of it
#              --failed  this desktop closed while starting; succeeds when
#                        another start would use the kept copy

kept_portal=${portal:-/usr/local/lib/portal}
kept_dir=${XDG_STATE_HOME:-$HOME/.local/state}/portal/hyprland
# Set while a session runs from the copy.
kept_in_use=${XDG_RUNTIME_DIR:-/run/user/$(id -u)}/portal-hyprland-kept
kept_compositor=${compositor:-/usr/bin/Hyprland}
kept_system_lib=${system_aquamarine:-/usr/lib/libaquamarine.so.15}
# The C and C++ runtimes keep old programs working, and a driver may need them new.
kept_base='^(ld-linux.*|lib(c|m|dl|pthread|rt|resolv|util|stdc\+\+|gcc_s))\.so'

# What decides whether the installed one works: it, and the libraries it draws with.
kept_stamp() {
    cksum < "$kept_compositor" || return 1
    cksum "$kept_system_lib" "$kept_portal/anland/libaquamarine.so.15" 2>/dev/null | cut -d' ' -f1,2
}

kept_ldd_ok() {
    local out
    out=$(LD_LIBRARY_PATH="$1" ldd -r "$kept_dir/copy/Hyprland" 2>&1) &&
        ! grep -Eq 'not found|undefined symbol' <<< "$out"
}

# Whether the copy can run on today's system. Sets kept_path, the libraries to
# add: those the system no longer has, or all of them if that isn't enough.
kept_usable() {
    local driver=$1 use=$kept_dir/use lib name every
    [ -x "$kept_dir/copy/Hyprland" ] && [ -n "${ANLAND_SOCKET:-}" ] || return 1
    for every in '' 1; do
        rm -rf "$use"
        mkdir -p "$use" || return 1
        for lib in "$kept_dir"/copy/lib/*; do
            name=${lib##*/}
            [ -e "$lib" ] || continue
            [ -z "$every" ] && [ -e "/usr/lib/$name" ] || ln -s "$lib" "$use/$name"
        done
        kept_path=$kept_dir/copy/anland:$use${driver:+:$driver}
        kept_ldd_ok "$kept_path" && return 0
    done
    return 1
}

# What a check depends on: Hyprland, both Aquamarines, the graphics driver, and
# the package database, which any installation or update touches. Prints
# nothing, which never counts as checked, while a new driver waits to be used.
kept_inputs() {
    [ -n "${ANLAND_SOCKET:-}" ] && [ ! -L "${1%/current/usr/lib}/next" ] || return 0
    stat -Lc '%n %i %s %Y' "$kept_compositor" /usr/bin/start-hyprland "$kept_system_lib" \
        "$kept_portal"/anland/* ${1:+"$1"} /var/lib/pacman/local /etc/ld.so.cache 2>/dev/null
}

# hyprland_choose <check function> [graphics driver directory]
# Runs the check of the installed Hyprland, and settles which one to start:
# sets compositor and anland_dir (a library path), and PATH for the copy's own
# tools. Fails, after what the check printed, when neither can run.
hyprland_choose() {
    local check=$1 driver=${2:-} works=1 inputs
    # The check takes half a second, and a start asks twice.
    inputs=$(kept_inputs "$driver")
    if [ -z "$inputs" ] || [ "$inputs" != "$(cat "$kept_dir/checked" 2>/dev/null)" ]; then
        rm -f "$kept_dir/checked"
        if "$check"; then
            # Taking a new driver may have changed it.
            mkdir -p "$kept_dir" && kept_inputs "$driver" > "$kept_dir/checked"
        else
            works=''
        fi
    fi
    if [ -n "$works" ] && ! { [ -s "$kept_dir/broken" ] && [ "$(kept_stamp)" = "$(cat "$kept_dir/broken")" ]; }; then
        return 0
    fi
    if kept_usable "$driver"; then
        echo "hyprland-kept: starting the last Hyprland that worked" >&2
        compositor=$kept_dir/copy/Hyprland
        anland_dir=$kept_path
        PATH=$kept_dir/copy/bin:$PATH
        hyprland_kept=1
        return 0
    fi
    [ -n "$works" ]
}

# The session is about to start: record which one it is, and say so once it is up.
hyprland_kept_note() {
    rm -f "$kept_in_use"
    [ -n "${hyprland_kept:-}" ] || return 0
    : > "$kept_in_use"
    command -v notify-send >/dev/null || return 0
    (
        sleep 12
        notify-send -a Portal "Using the previous Hyprland" \
            "The updated one doesn't work with this version of Portal yet. Your updates are kept, and Portal goes back to it once it works."
    ) >/dev/null 2>&1 &
}

kept_save() {
    local new=$kept_dir/copy.new stamp lib real
    [ ! -e "$kept_in_use" ] || return 0
    rm -f "$kept_dir/broken"
    stamp=$(kept_stamp) || return 1
    [ "$stamp" != "$(cat "$kept_dir/copy/stamp" 2>/dev/null)" ] || return 0
    # About 130 MB. Never what fills the storage up.
    [ "$(df -Pk "$HOME" | awk 'NR == 2 { print $4 }')" -gt 1048576 ] || return 1
    rm -rf "$new"
    mkdir -p "$new/lib" "$new/bin" "$new/anland" || return 1
    cp "$kept_compositor" "$new/Hyprland" &&
        cp /usr/bin/start-hyprland /usr/bin/hyprctl "$new/bin/" &&
        cp -L "$kept_portal"/anland/*.so* "$new/anland/" || return 1
    while read -r lib real; do
        case $real in "$kept_portal"/*) continue ;; esac
        lib=${lib##*/}
        [[ $lib =~ $kept_base ]] || cp -L "$real" "$new/lib/$lib" || return 1
    done < <(LD_LIBRARY_PATH="$kept_portal/anland" ldd "$kept_compositor" | awk '$2 == "=>" && $3 ~ /^\// { print $1, $3 }')
    # An update during the copy would leave a mix.
    [ "$stamp" = "$(kept_stamp)" ] || { rm -rf "$new"; return 1; }
    printf '%s\n' "$stamp" > "$new/stamp"
    rm -rf "$kept_dir/copy.old"
    [ ! -d "$kept_dir/copy" ] || mv "$kept_dir/copy" "$kept_dir/copy.old"
    mv "$new" "$kept_dir/copy" && rm -rf "$kept_dir/copy.old"
}

kept_failed() {
    rm -f "$kept_dir/checked"
    if [ -e "$kept_in_use" ]; then
        # The copy fails as well, so the cause is elsewhere: next time, try the
        # installed one again.
        rm -f "$kept_in_use" "$kept_dir/broken"
        return 1
    fi
    [ -x "$kept_dir/copy/Hyprland" ] || return 1
    local stamp
    stamp=$(kept_stamp) || return 1
    # The very one that worked before: a copy of it would fail the same way.
    [ "$stamp" != "$(cat "$kept_dir/copy/stamp" 2>/dev/null)" ] || return 1
    printf '%s\n' "$stamp" > "$kept_dir/broken"
}

if [ "${BASH_SOURCE[0]}" = "$0" ]; then
    set -u
    case "${1:-}" in
        --save) kept_save ;;
        --failed) kept_failed ;;
        *) exit 2 ;;
    esac
fi
