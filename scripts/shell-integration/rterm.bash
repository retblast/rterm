# Bash 4.4+ expands PS0 after reading a command and before executing it.
# Use the normal prompt expansion to record that a command actually ran.
# This leaves DEBUG traps alone and ignores empty prompt refreshes.
[[ -z ${_RTERM_BASH_LOADED:-} ]] || return 0
if ! shopt -q promptvars || (( BASH_VERSINFO[0] * 100 + BASH_VERSINFO[1] < 404 )); then
    printf '%s\n' 'rterm requires Bash 4.4 or newer with promptvars enabled' >&2
    return 1
fi
_RTERM_BASH_LOADED=1
_RTERM_BASH_START=$'\033]133;C;aid='"$$"$';cl=m\a'
unset _RTERM_BASH_RUNNING
PS0=${PS0-}'${_RTERM_BASH_RUNNING:=$_RTERM_BASH_START}'

_rterm_bash_precmd() {
    local result=$?
    if [[ -n ${_RTERM_BASH_RUNNING:-} ]]; then
        printf '\033]133;D;%d;aid=%s;cl=m\a' "$result" "$$"
        unset _RTERM_BASH_RUNNING
    fi
    printf '\033]133;A;aid=%s;cl=m\a' "$$"
    return "$result"
}

# Keep existing prompt commands and pass the original exit code through.
if [[ $(declare -p PROMPT_COMMAND 2>/dev/null) == 'declare -a'* ]]; then
    PROMPT_COMMAND=(_rterm_bash_precmd "${PROMPT_COMMAND[@]}")
else
    PROMPT_COMMAND="_rterm_bash_precmd${PROMPT_COMMAND:+; $PROMPT_COMMAND}"
fi
PS1=${PS1-}'\[\e]133;B\a\]'
