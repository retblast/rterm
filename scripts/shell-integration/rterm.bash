# rterm OSC 133 integration for Bash. Source this file to opt in:
#
#   source /path/to/rterm/scripts/shell-integration/rterm.bash
#
# It emits A/B at each prompt, C before a command line runs, and D with
# the exit status at the next prompt. The exit status is preserved for
# the prompt and for any later PROMPT_COMMAND entries. An existing
# PROMPT_COMMAND and DEBUG trap are chained, not replaced. Nothing is
# printed for an empty prompt refresh.

if [[ -n ${_RTERM_BASH_LOADED:-} ]]; then
    return 0 2>/dev/null || :
fi
_RTERM_BASH_LOADED=1
_RTERM_BASH_RUNNING=0
_RTERM_BASH_IN_HOOK=0

_rterm_bash_osc() {
    printf '\033]133;%s\a' "$1"
}

_rterm_bash_precmd() {
    local status=$?
    _RTERM_BASH_IN_HOOK=1
    if [[ $_RTERM_BASH_RUNNING == 1 ]]; then
        _rterm_bash_osc "D;$status;aid=$$;cl=m"
        _RTERM_BASH_RUNNING=0
    fi
    _rterm_bash_osc "A;aid=$$;cl=m"
    _rterm_bash_osc "B"
    _RTERM_BASH_IN_HOOK=0
    return "$status"
}

_rterm_bash_DEBUG() {
    # The trap passes the traced command as $1. Reading $BASH_COMMAND here
    # would name this handler instead.
    local traced=$1
    if [[ $_RTERM_BASH_IN_HOOK == 1 ]]; then
        return 0
    fi
    _RTERM_BASH_IN_HOOK=1
    case $traced in
        _rterm_bash_* | *'_rterm_bash_'*) ;;
        *)
            if [[ $_RTERM_BASH_RUNNING == 0 ]]; then
                _rterm_bash_osc "C;aid=$$;cl=m"
                _RTERM_BASH_RUNNING=1
            fi
            ;;
    esac
    if [[ -n ${_RTERM_BASH_PREV_DEBUG:-} ]]; then
        eval "$_RTERM_BASH_PREV_DEBUG"
    fi
    _RTERM_BASH_IN_HOOK=0
    return 0
}

# Chain any existing DEBUG trap instead of replacing it.
_RTERM_BASH_PREV_DEBUG=
_rterm_bash_existing=$(trap -p DEBUG)
if [[ -n $_rterm_bash_existing ]]; then
    _rterm_bash_existing=${_rterm_bash_existing#trap -- }
    _rterm_bash_existing=${_rterm_bash_existing% DEBUG}
    if [[ $_rterm_bash_existing == \'*\' ]]; then
        _rterm_bash_existing=${_rterm_bash_existing:1:-1}
    fi
    _RTERM_BASH_PREV_DEBUG=$_rterm_bash_existing
fi
unset _rterm_bash_existing
trap '_rterm_bash_DEBUG "$BASH_COMMAND"' DEBUG

# Chain PROMPT_COMMAND, keeping this hook first so it sees the command
# exit status before any other prompt command runs.
if [[ $(declare -p PROMPT_COMMAND 2>/dev/null) == 'declare -a'* ]]; then
    PROMPT_COMMAND=(_rterm_bash_precmd "${PROMPT_COMMAND[@]}")
elif [[ -n ${PROMPT_COMMAND:-} ]]; then
    PROMPT_COMMAND="_rterm_bash_precmd; $PROMPT_COMMAND"
else
    PROMPT_COMMAND=(_rterm_bash_precmd)
fi
