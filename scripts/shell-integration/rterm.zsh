# rterm OSC 133 integration for Zsh. Source this file to opt in:
#
#   source /path/to/rterm/scripts/shell-integration/rterm.zsh
#
# It emits A/B at each prompt, C before a command line runs, and D with
# the exit status at the next prompt. Hooks are added with add-zsh-hook,
# so existing precmd/preexec functions keep running. Nothing is printed
# for an empty prompt refresh.

if (( ! ${+_RTERM_ZSH_LOADED} )); then
    _RTERM_ZSH_LOADED=1
    _RTERM_ZSH_RUNNING=0

    _rterm_zsh_precmd() {
        local rterm_result=$?
        if (( _RTERM_ZSH_RUNNING )); then
            printf '\033]133;D;%s;aid=%s;cl=m\a' "$rterm_result" "$$"
            _RTERM_ZSH_RUNNING=0
        fi
        printf '\033]133;A;aid=%s;cl=m\a' "$$"
        printf '\033]133;B\a'
        return "$rterm_result"
    }

    _rterm_zsh_preexec() {
        if (( ! _RTERM_ZSH_RUNNING )); then
            printf '\033]133;C;aid=%s;cl=m\a' "$$"
            _RTERM_ZSH_RUNNING=1
        fi
    }

    autoload -Uz add-zsh-hook
    add-zsh-hook precmd _rterm_zsh_precmd
    add-zsh-hook preexec _rterm_zsh_preexec
fi
