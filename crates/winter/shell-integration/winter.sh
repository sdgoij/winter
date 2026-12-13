# Winter's shell hook for bash inside a WSL distribution.
#
# The terminal starts the distribution's shell through this file
# (`bash --init-file <this file>`) so a new tab can start where the current one
# is. The hook reports the directory with ConEmu's OSC 9;9, which the host
# forwards to the terminal (ADR 108); the terminal hands it back to `wsl.exe
# --cd` when the next tab starts (ADR 109).
#
# `--init-file` replaces ~/.bashrc, so the user's own file is read here first.

if [ -f "$HOME/.bashrc" ]; then
    . "$HOME/.bashrc"
fi

__winter_report_directory() {
    printf '\033]9;9;"%s"\007' "$PWD"
}

# Keep any prompt command the user's file installed, and never add the report
# twice: a shell nested inside this one re-sources this file.
if [[ $(declare -p PROMPT_COMMAND 2>/dev/null) == "declare -a"* ]]; then
    case " ${PROMPT_COMMAND[*]} " in
        *__winter_report_directory*) ;;
        *) PROMPT_COMMAND=(__winter_report_directory "${PROMPT_COMMAND[@]}") ;;
    esac
else
    case ";${PROMPT_COMMAND-};" in
        *__winter_report_directory*) ;;
        *) PROMPT_COMMAND="__winter_report_directory${PROMPT_COMMAND:+;$PROMPT_COMMAND}" ;;
    esac
fi
