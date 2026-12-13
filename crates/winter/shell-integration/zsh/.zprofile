# Winter's ZDOTDIR wrapper for a login shell's .zprofile (ADR 110).

if [ -n "$WINTER_USER_ZDOTDIR" ] && [ -f "$WINTER_USER_ZDOTDIR/.zprofile" ]; then
    __winter_zdotdir="$ZDOTDIR"
    ZDOTDIR="$WINTER_USER_ZDOTDIR"
    . "$WINTER_USER_ZDOTDIR/.zprofile"
    ZDOTDIR="$__winter_zdotdir"
    unset __winter_zdotdir
fi
