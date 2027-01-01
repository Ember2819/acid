# Acid prompt marks (OSC 133) for Zsh. Opt in from the END of ~/.zshrc:
#   source /path/to/acid.zsh
# It sends where prompts, input and output start, and the exit status. Never the command itself.

# tmux and screen can inherit TERM_PROGRAM from the terminal they were started in.
[[ -o interactive && ( ${TERM_PROGRAM-} == acid || ${TERM_PROGRAM-} == multi-term ) && ${TERM-} != dumb && -z ${TMUX-}${STY-} ]] ||
    return 0

# Not to stderr, which can be redirected with exec. Zsh also writes its prompt to the terminal.
__multi_term_send() {
    if [[ -w ${TTY-} ]]; then
        builtin printf '\e]133;%s\a' "$1" >| $TTY
    else
        builtin printf '\e]133;%s\a' "$1" >&2
    fi
}

# Remove the marks from the prompt, or renew them with "mark". They are part of it, so that they are
# drawn again with it, as after Ctrl L.
__multi_term_prompt() {
    # Not a local called prompt: that is another name of PS1.
    local a=$'%{\e]133;A\a%}' b=$'%{\e]133;B\a%}' text=${PS1-} percents
    text=${text//"$a"/}
    text=${text//"$b"/}
    if [[ ${1-} == mark ]]; then
        # Zsh ignores a single % at the end, but it would break the mark that follows.
        percents=${text##*[^%]}
        (( ${#percents} % 2 )) && text=${text%?}
        text=$a$text$b
    fi
    [[ $text == "${PS1-}" ]] || PS1=$text
}

# Be the first and last to run before a prompt, and the last before a command.
__multi_term_hooks() {
    typeset -ga precmd_functions preexec_functions
    if [[ ${precmd_functions[1]-} != __multi_term_end || ${precmd_functions[-1]-} != __multi_term_mark ]]; then
        precmd_functions=(__multi_term_end ${precmd_functions:#__multi_term_(end|mark)} __multi_term_mark)
    fi
    if [[ ${preexec_functions[-1]-} != __multi_term_start ]]; then
        preexec_functions=(${preexec_functions:#__multi_term_start} __multi_term_start)
    fi
}

# Zsh passes the command as arguments. They are ignored.
__multi_term_start() {
    emulate -L zsh -o no_xtrace
    # Commands neither see nor inherit the marks.
    __multi_term_prompt
    # After the output, Zsh shows PROMPT_EOL_MARK (%) and erases it again if a newline came before.
    # Only a mark inside of it can end the output in front of it. %? is the exit status.
    typeset -g __multi_term_running=set
    if [[ ${(t)PROMPT_EOL_MARK-} != *export* ]]; then
        (( ${+PROMPT_EOL_MARK} )) || __multi_term_running=unset
        PROMPT_EOL_MARK=$'%{\e]133;D;%?\a%}'${PROMPT_EOL_MARK-'%B%S%#%s%b'}
    fi
    __multi_term_send C
}

# First precmd hook.
__multi_term_end() {
    local code=$? shown=0
    [[ -o prompt_sp && -o prompt_cr ]] && shown=1
    emulate -L zsh -o no_xtrace
    local d=$'%{\e]133;D;%?\a%}'
    __multi_term_prompt
    __multi_term_hooks
    # Not set after empty lines, Ctrl C and syntax errors, which do not run preexec.
    [[ -n ${__multi_term_running-} ]] || return 0
    if [[ ${PROMPT_EOL_MARK-} == "$d"* ]]; then
        PROMPT_EOL_MARK=${PROMPT_EOL_MARK#"$d"}
        [[ $__multi_term_running == unset && $PROMPT_EOL_MARK == '%B%S%#%s%b' ]] && unset PROMPT_EOL_MARK
    else
        shown=0
    fi
    unset __multi_term_running
    (( shown )) || __multi_term_send "D;$code"
    return 0
}

# Last precmd hook, as others may set the prompt.
__multi_term_mark() {
    local percent=0
    [[ -o prompt_percent ]] && percent=1
    emulate -L zsh -o no_xtrace
    if (( percent )); then
        __multi_term_prompt mark
    elif ! builtin zle; then
        # The prompt cannot contain marks. This one is lost when it is drawn again.
        __multi_term_send A
    fi
}

() {
    emulate -L zsh
    __multi_term_hooks
}
