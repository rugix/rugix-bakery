#!/usr/bin/env bash
# Generate the release scripts and exercise completion with no container runtime.
set -euo pipefail

bakery=$(realpath "$1")
out=$PWD/build/completions
mkdir -p "$out"
for shell in bash fish zsh; do
    "$bakery" completions "$shell" > "$out/rugix-bakery.$shell"
    RUGIX_BAKERY_LAUNCHER=1 "$bakery" completions "$shell" > "$out/run-bakery.$shell"
done

project=$(mktemp -d)
trap 'rm -rf "$project"' EXIT

# Exercise launcher argument forwarding and keep pull progress out of the script.
cat > "$project/runtime" <<'RUNTIME'
#!/usr/bin/env bash
set -eu
case "$1" in
    pull) echo "Pulling image" ;;
    inspect) echo image-id ;;
    run)
        [[ "$*" == "run --rm -e RUGIX_BAKERY_LAUNCHER=1 image-id completions bash" ]]
        exec env "$4" "$BAKERY" "${@:6}"
        ;;
    *) exit 1 ;;
esac
RUNTIME
chmod +x "$project/runtime"
RUGIX_DEV=false DOCKER_FLAGS= DOCKER="$project/runtime" BAKERY="$bakery" ./container/run-bakery completions bash > "$project/launcher.bash"
cmp "$out/run-bakery.bash" "$project/launcher.bash"

# Populate all five indexes using the same discovery path as a real project.
export RUGIX_BAKERY_SHARE_DIR=$PWD/container
cd "$project"
mkdir -p envs/signing
touch envs/signing/Dockerfile
cat > rugix-bakery.toml <<'TOML'
[systems.custom-efi]
layer = "test"
architecture = "amd64"
target = "generic-grub-efi"
TOML
"$bakery" pull
for kind in systems layers rules recipes envs; do
    test -s ".rugix/completions/$kind"
done

# Untrusted cache entries must stay data even when the shell completes a prefix.
echo 'custom-$(touch executed)' >> .rugix/completions/systems
source "$out/run-bakery.bash"
COMP_WORDS=(./run-bakery bake system cu)
COMP_CWORD=3
_run-bakery ./run-bakery cu system
[[ "${COMPREPLY[*]}" == custom-efi ]]
COMP_WORDS=(./run-bakery bake layer --arch arm64 core/debian-b)
COMP_CWORD=5
_run-bakery ./run-bakery core/debian-b arm64
[[ "${COMPREPLY[*]}" == core/debian-bookworm ]]
COMP_WORDS=(./run-bakery bake layer --arch = arm64 core/debian-b)
COMP_CWORD=6
_run-bakery ./run-bakery core/debian-b arm64
[[ "${COMPREPLY[*]}" == core/debian-bookworm ]]
rm .rugix/completions/layers
COMP_CWORD=3
COMP_WORDS=(./run-bakery bake layer --ar)
_run-bakery ./run-bakery --ar layer
[[ "${COMPREPLY[*]}" == --arch ]]

# Fish must omit unrelated files and an incomplete final cache entry.
touch signal
printf 'signing-truncated' >> .rugix/completions/envs
fish --no-config -c '
    source $argv[1]
    test (complete -C "./run-bakery envs build sig") = signing
' "$out/run-bakery.fish"
zsh -f -c '
    autoload -Uz compinit
    compinit -i -D || exit 1
    source "$1"
    words=(./run-bakery bake system cu)
    CURRENT=4 PREFIX=cu
    compadd() { [[ "$*" == "-- custom-efi" ]] || exit 1; called=yes; }
    _run-bakery
    [[ $called == yes ]]
' zsh "$out/run-bakery.zsh"
test ! -e executed
