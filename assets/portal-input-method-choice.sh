# Sourced by the KWin wrapper and the IBus starter. Portal's input method (the
# Android keyboard bridge) is the default, and System Settings > Virtual
# Keyboard lets the user pick another one that is installed, such as Fcitx 5
# or IBus for typing Chinese on a physical keyboard. KWin drives only one.

# Print the desktop file of the user's own choice. Nothing is printed while
# Portal's is selected, no choice was saved, or the choice is not installed.
portal_input_method_choice() {
    local file="${XDG_CONFIG_HOME:-$HOME/.config}/kwinrc" line group='' choice=''
    [ -r "$file" ] || return 0
    while IFS= read -r line || [ -n "$line" ]; do
        case "$line" in
            '['*) group="$line" ;;
            'InputMethod='* | 'InputMethod[$e]='*)
                [ "$group" = '[Wayland]' ] && choice="${line#*=}"
                ;;
        esac
    done < "$file"
    # KConfig saves a path below the home directory as $HOME/...
    case "$choice" in
        '$HOME/'*) choice="$HOME/${choice#*/}" ;;
    esac
    case "$choice" in
        */portal-ime.desktop) return 0 ;;
        /*.desktop) ;;
        *) return 0 ;;
    esac
    grep -q '^Exec=.' "$choice" 2>/dev/null || return 0
    printf '%s\n' "$choice"
}

# Print the pids of the running processes that serve IBus clients. Fcitx 5 is
# one of them: it serves X11 apps that way.
portal_ibus_pids() {
    local file line
    for file in "${XDG_CONFIG_HOME:-$HOME/.config}"/ibus/bus/*; do
        [ -r "$file" ] || continue
        while IFS= read -r line; do
            case "$line" in
                IBUS_DAEMON_PID=[1-9]*)
                    kill -0 "${line#*=}" 2>/dev/null && printf '%s\n' "${line#*=}"
                    ;;
            esac
        done < "$file"
    done
}

# Stop the IBus daemon Portal started once the user has picked another input
# method, before that one starts. Fcitx 5 otherwise replaces the daemon with
# `ibus exit`, which on KDE also deletes the choice just saved in kwinrc.
portal_release_ibus() {
    local pid name
    [ -n "$(portal_input_method_choice)" ] || return 0
    for pid in $(portal_ibus_pids | sort -u); do
        name=''
        { read -r name < "/proc/$pid/comm"; } 2>/dev/null
        [ "$name" = ibus-daemon ] || continue
        kill "$pid" 2>/dev/null
        for _ in 1 2 3 4 5 6 7 8 9 10; do
            kill -0 "$pid" 2>/dev/null || break
            sleep 0.1
        done
        kill -9 "$pid" 2>/dev/null
    done
    return 0
}
