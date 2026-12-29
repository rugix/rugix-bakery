    # Complete the first positional argument from the local project index.
    local previous prefix index candidate
    if [[ -n ${ZSH_VERSION-} ]]; then
        previous="${(j: :)words[2,CURRENT-1]}"
        prefix=$PREFIX
    else
        previous="${COMP_WORDS[*]:1:COMP_CWORD-1}"
        prefix=${COMP_WORDS[COMP_CWORD]}
    fi
    if [[ $previous =~ ^bake[[:space:]]layer[[:space:]]--arch([[:space:]]|[[:space:]]?=[[:space:]]?)[a-zA-Z0-9_-]+$ ]]; then
        previous='bake layer'
    fi
    case "$previous" in
        run|'bake system'|'bake image'|'bake bundle') index=systems ;;
        'bake layer'|'layers inspect') index=layers ;;
        'recipes inspect') index=recipes ;;
        'rules inspect') index=rules ;;
        'envs inspect'|'envs build'|'envs shell') index=envs ;;
    esac
    if [[ -n ${index-} && $prefix != -* && ! -L .rugix && ! -L .rugix/completions ]]; then
        local file=.rugix/completions/$index
        local -a matches=()
        if [[ -f $file && -r $file && ! -L $file ]]; then
            # Bound work on Tab even if a checkout contains a huge index.
            while IFS= read -r candidate; do
                [[ $candidate =~ ^[a-zA-Z0-9_][a-zA-Z0-9_./+-]*$ ]] || continue
                [[ $candidate == "$prefix"* ]] && matches+=("$candidate")
            done < <(command head -c 65536 "$file")
        fi
        if (( ${#matches[@]} )); then
            if [[ -n ${ZSH_VERSION-} ]]; then
                compadd -- "${matches[@]}"
            else
                COMPREPLY=("${matches[@]}")
            fi
            return 0
        fi
    fi
