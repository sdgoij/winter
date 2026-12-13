# Winter replaced ZDOTDIR with this directory, so read the user's own file.
#
# This wrapper is what keeps a login shell's startup files working: zsh looks up
# every file in ZDOTDIR, and this one sources the original instead. The user's
# file sees its own ZDOTDIR while it runs. See ADR 110.

if [ -n "$WINTER_USER_ZDOTDIR" ] && [ -f "$WINTER_USER_ZDOTDIR/.zshenv" ]; then
    __winter_zdotdir="$ZDOTDIR"
    ZDOTDIR="$WINTER_USER_ZDOTDIR"
    . "$WINTER_USER_ZDOTDIR/.zshenv"
    ZDOTDIR="$__winter_zdotdir"
    unset __winter_zdotdir
fi
