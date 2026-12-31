## Behavior

The container source uses the binaries bundled with Rugix Bakery, available for
`amd64` and `arm64` with `use_musl = true`. For other architectures or GNU libc
binaries, select a published release.

A release series resolves the newest matching published release, including
prereleases; an exact tag downloads that release. Pin an exact tag when a build
must keep the same Rugix Ctrl version.

The recipe registers the resolved version, license, binary path and upstream
source archive. For a container build, the source URL identifies the exact
Rugix Git revision used by the binary build. For a Debian installation, the
declaration enriches the installed package and keeps its Debian source records.

## Example

For example, add the recipe to a layer derived from a compatible base:

```toml
recipes = ["core/rugix-ctrl"]

[parameters."core/rugix-ctrl"]
version = "v1.4.0"
```
