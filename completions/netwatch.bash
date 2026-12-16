_netwatch() {
    local cur prev opts
    COMPREPLY=()
    cur="${COMP_WORDS[COMP_CWORD]}"
    prev="${COMP_WORDS[COMP_CWORD-1]}"

    case "$prev" in
        -c|--config)
            COMPREPLY=( $(compgen -f -- "$cur") )
            return 0
            ;;
    esac

    opts="-c --config -h --help -V --version"
    COMPREPLY=( $(compgen -W "$opts" -- "$cur") )
}

complete -F _netwatch netwatch
