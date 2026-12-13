# Winter's shell hook for zsh inside a WSL distribution.
#
# The terminal starts the login shell with ZDOTDIR set to this directory (ADR
# 110). This file reads the user's own .zshrc, reports the working directory
# with ConEmu's OSC 9;9 (ADR 108), and restores ZDOTDIR so every later startup
# file and subshell sees the user's value again.

if [ -n "$WINTER_USER_ZDOTDIR" ] && [ -f "$WINTER_USER_ZDOTDIR/.zshrc" ]; then
    __winter_zdotdir="$ZDOTDIR"
    ZDOTDIR="$WINTER_USER_ZDOTDIR"
    . "$WINTER_USER_ZDOTDIR/.zshrc"
    ZDOTDIR="$__winter_zdotdir"
    unset __winter_zdotdir
fi

__winter_report_directory() {
    printf '\033]9;9;"%s"\007' "$PWD"
}

# A shell nested inside this one must not add the report twice.
if (( ! ${precmd_functions[(Ie)__winter_report_directory]} )); then
    precmd_functions+=(__winter_report_directory)
fi

if [ -n "$WINTER_USER_ZDOTDIR" ]; then
    ZDOTDIR="$WINTER_USER_ZDOTDIR"
    export ZDOTDIR
    unset WINTER_USER_ZDOTDIR
fi
