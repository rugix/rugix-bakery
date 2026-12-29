
function __rugix_bakery_candidates
    set -l words (commandline -opc)
    set -l index
    set -l previous (string join ' ' -- $words[2..-1])
    if string match -qr '^bake layer --arch[= ][a-zA-Z0-9_-]+$' -- "$previous"
        set previous 'bake layer'
    end
    switch "$previous"
        case run 'bake system' 'bake image' 'bake bundle'
            set index systems
        case 'bake layer' 'layers inspect'
            set index layers
        case 'recipes inspect'
            set index recipes
        case 'rules inspect'
            set index rules
        case 'envs inspect' 'envs build' 'envs shell'
            set index envs
        case '*'
            return 1
    end
    set -l file .rugix/completions/$index
    test ! -L .rugix; and test ! -L .rugix/completions; or return 1
    test -f $file; and test -r $file; and test ! -L $file; or return 1
    # Bound work on Tab even if a checkout contains a huge index.
    set -l data (command head -c 65536 $file | string collect -N)
    string match -ra '(?m)^[a-zA-Z0-9_][a-zA-Z0-9_./+-]*(?=\n)' -- "$data"
end
