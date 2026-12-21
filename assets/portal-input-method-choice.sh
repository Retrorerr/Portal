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

# Whether a running process serves IBus clients. Fcitx 5 does so under its own
# pid, for X11 apps.
portal_ibus_is_served() {
    local file line
    for file in "${XDG_CONFIG_HOME:-$HOME/.config}"/ibus/bus/*; do
        [ -r "$file" ] || continue
        while IFS= read -r line; do
            case "$line" in
                IBUS_DAEMON_PID=[1-9]*) kill -0 "${line#*=}" 2>/dev/null && return 0 ;;
            esac
        done < "$file"
    done
    return 1
}
