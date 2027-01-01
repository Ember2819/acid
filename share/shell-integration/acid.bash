# Acid prompt marks (OSC 133) for Bash. Opt in from the END of ~/.bashrc:
#   source /path/to/acid.bash
# It sends where prompts, input and output start, and the exit status. Never the command itself.

[[ $- == *i* && ( ${TERM_PROGRAM-} == acid || ${TERM_PROGRAM-} == multi-term ) && ${TERM-} != dumb && -z ${TMUX-}${STY-} ]] ||
    return 0

# Runs before the other prompt commands, to end the output before they print anything, and again
# with "last" after them, to mark the prompt they may have set. Either one alone works too.
# Without a DEBUG trap, the end is also sent after an empty line or Ctrl C. Acid ignores an
# end without a start.
__multi_term_prompt() {
    local code=$? a='\[\e]133;A\a\]' b='\[\e]133;B\a\]' c='\e]133;C\a'
    if [[ ${__multi_term_ended-} != start && ( ${1-} != last || ${__multi_term_ended-} != 1 ) ]]; then
        builtin printf '\e]133;D;%s\a' "$code" >&2
    fi
    __multi_term_ended=1
    if [[ ${1-} == last ]]; then
        __multi_term_ended=0
        # Marks are part of the prompt, so that they are drawn again with it, as after Ctrl L.
        PS1=${PS1-}
        PS1=${PS1//"$a"/}
        PS1=$a${PS1//"$b"/}$b
        # Bash 4.4 or newer prints PS0 when it has read a whole command, before running it.
        [[ ${PS0-} == *"$c"* ]] || PS0=${PS0-}$c
    fi
    return "$code"
}

__multi_term_setup() {
    local first=__multi_term_prompt last='__multi_term_prompt last' command
    local -a commands=()
    if ((BASH_VERSINFO[0] * 100 + BASH_VERSINFO[1] >= 501)); then
        for command in "${PROMPT_COMMAND[@]}"; do
            [[ $command == "$first" || $command == "$last" ]] || commands+=("$command")
        done
        PROMPT_COMMAND=("$first" "${commands[@]}" "$last")
    elif [[ ${PROMPT_COMMAND-} != *"$last" ]]; then
        PROMPT_COMMAND=$first$'\n'${PROMPT_COMMAND:+$PROMPT_COMMAND$'\n'}$last
    fi
}
: "${__multi_term_ended=start}"
__multi_term_setup
unset -f __multi_term_setup
