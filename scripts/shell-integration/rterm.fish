# rterm OSC 133 integration for Fish. Source this file to opt in:
#
#   source /path/to/rterm/scripts/shell-integration/rterm.fish
#
# It emits A/B at each prompt, C before a command line runs, and D with
# the exit status right after it finishes. Nothing is printed for an
# empty prompt refresh.

if not set -q _rterm_fish_loaded
    set -g _rterm_fish_loaded 1
    set -g _rterm_fish_running 0

    function _rterm_fish_preexec --on-event fish_preexec
        if test $_rterm_fish_running -eq 0
            printf '\033]133;C;aid=%s;cl=m\a' $fish_pid
            set -g _rterm_fish_running 1
        end
    end

    function _rterm_fish_postexec --on-event fish_postexec
        set -l rterm_result $status
        if test $_rterm_fish_running -eq 1
            printf '\033]133;D;%s;aid=%s;cl=m\a' $rterm_result $fish_pid
            set -g _rterm_fish_running 0
        end
    end

    function _rterm_fish_prompt --on-event fish_prompt
        printf '\033]133;A;aid=%s;cl=m\a' $fish_pid
        printf '\033]133;B\a'
    end
end
