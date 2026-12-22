# shellcheck shell=bash
# Sourced by the Hyprland sessions, which have no systemd user manager to read
# environment.d. Those files are not shell scripts: values may hold spaces,
# and a variable nobody has set expands to nothing. No line in one may keep
# the desktop from starting.

# Expand $NAME, ${NAME}, ${NAME:-default}, ${NAME:+alternative} and $$ in $1.
# The result is left in _pe_expanded.
_portal_env_expand() {
    local _pe_in=$1 _pe_done='' _pe_text _pe_ref _pe_op _pe_word
    local _pe_name='([A-Za-z_][A-Za-z0-9_]*)'
    local _pe_braced='^\$\{'$_pe_name'(:([-+])(([^{}]|\{[^{}]*\})*))?\}'
    local _pe_plain='^\$'$_pe_name
    while [[ $_pe_in == *'$'* ]]; do
        _pe_text=${_pe_in%%'$'*}
        _pe_done+=$_pe_text
        _pe_in=${_pe_in:${#_pe_text}}
        if [[ $_pe_in == '$$'* ]]; then
            _pe_done+='$'
            _pe_in=${_pe_in:2}
        elif [[ $_pe_in =~ $_pe_braced ]]; then
            _pe_ref=${BASH_REMATCH[1]} _pe_op=${BASH_REMATCH[3]} _pe_word=${BASH_REMATCH[4]}
            _pe_in=${_pe_in:${#BASH_REMATCH[0]}}
            _pe_ref=${!_pe_ref-}
            if [[ $_pe_op == - && -z $_pe_ref || $_pe_op == + && -n $_pe_ref ]]; then
                _portal_env_expand "$_pe_word"
                _pe_done+=$_pe_expanded
            elif [[ $_pe_op != + ]]; then
                _pe_done+=$_pe_ref
            fi
        elif [[ $_pe_in =~ $_pe_plain ]]; then
            _pe_ref=${BASH_REMATCH[1]}
            _pe_in=${_pe_in:${#BASH_REMATCH[0]}}
            _pe_done+=${!_pe_ref-}
        else
            _pe_done+='$'
            _pe_in=${_pe_in:1}
        fi
    done
    _pe_expanded=$_pe_done$_pe_in
}

# Remove quotes and backslashes from $1. The result is left in _pe_unquoted.
_portal_env_unquote() {
    local _pe_in=$1 _pe_done='' _pe_part _pe_quoted
    _pe_quoted='^"(([^"\\]|\\.)*)"'
    while [[ -n $_pe_in ]]; do
        if [[ $_pe_in =~ ^\'([^\']*)\' ]]; then
            _pe_done+=${BASH_REMATCH[1]}
        elif [[ $_pe_in =~ $_pe_quoted ]]; then
            _pe_part=${BASH_REMATCH[1]}
            _pe_in=${_pe_in:${#BASH_REMATCH[0]}}
            while [[ $_pe_part =~ ^([^\\]*)\\(.)(.*)$ ]]; do
                _pe_done+=${BASH_REMATCH[1]}
                [[ ${BASH_REMATCH[2]} == [\"\\\`\$] ]] || _pe_done+=\\
                _pe_done+=${BASH_REMATCH[2]}
                _pe_part=${BASH_REMATCH[3]}
            done
            _pe_done+=$_pe_part
            continue
        elif [[ $_pe_in =~ ^\\(.) ]]; then
            _pe_done+=${BASH_REMATCH[1]}
        elif [[ $_pe_in =~ ^[^\'\"\\]+ ]]; then
            _pe_done+=${BASH_REMATCH[0]}
        else
            # An unpaired quote is an ordinary character.
            _pe_done+=${_pe_in:0:1}
            _pe_in=${_pe_in:1}
            continue
        fi
        _pe_in=${_pe_in:${#BASH_REMATCH[0]}}
    done
    _pe_unquoted=$_pe_done
}

# Export what the *.conf files in the given directories set, in the order of
# their names. A file replaces one of the same name in an earlier directory.
portal_environment_d() {
    local _pe_dir _pe_file _pe_conf _pe_line _pe_more _pe_key _pe_value
    local _pe_expanded _pe_unquoted
    local _pe_assignment='^[[:space:]]*(export[[:space:]]+)?([A-Za-z_][A-Za-z0-9_]*)=(.*)$'
    local -A _pe_files=()
    for _pe_dir; do
        for _pe_file in "$_pe_dir"/*.conf; do
            if [[ -e $_pe_file ]]; then
                _pe_files[${_pe_file##*/}]=$_pe_file
            fi
        done
    done
    ((${#_pe_files[@]})) || return 0
    while IFS= read -r _pe_conf; do
        _pe_file=${_pe_files[$_pe_conf]-}
        [[ -f $_pe_file && -r $_pe_file ]] || continue
        while IFS= read -r _pe_line || [[ -n $_pe_line ]]; do
            while [[ $_pe_line == *\\ ]] && IFS= read -r _pe_more; do
                _pe_line=${_pe_line%\\}$_pe_more
            done
            [[ ${_pe_line%$'\r'} =~ $_pe_assignment ]] || continue
            _pe_key=${BASH_REMATCH[2]} _pe_value=${BASH_REMATCH[3]}
            _pe_value=${_pe_value#"${_pe_value%%[![:space:]]*}"}
            _pe_value=${_pe_value%"${_pe_value##*[![:space:]]}"}
            _portal_env_unquote "$_pe_value"
            _portal_env_expand "$_pe_unquoted"
            declare -gx -- "$_pe_key=$_pe_expanded" 2>/dev/null
        done < "$_pe_file"
    done < <(printf '%s\n' "${!_pe_files[@]}" | LC_ALL=C sort)
    return 0
}

# Export what shell files such as uwsm's set. They may read unset variables.
portal_environment_scripts() {
    local _pe_file _pe_nounset=${-//[^u]/}
    for _pe_file; do
        [[ -f $_pe_file && -r $_pe_file ]] || continue
        set -a +u
        # shellcheck disable=SC1090
        . "$_pe_file"
        set +a
    done
    [[ -z $_pe_nounset ]] || set -u
}
