## Track software outside the package manager

Add the following tables to `rugix-bakery.toml` to inventory a system, publish
notices and archive its sources. Each table enables its own outputs.

```toml
[systems.device.components]
[systems.device.licenses]
[systems.device.sources]
```

Open `components.json` to inspect installed Debian packages, boot components,
recipe and rule declarations, and additional packages found by Syft. The
`conflicts` array lists discrepancies that need review. The inventory preserves
Debian source identities, including `Built-Using`.

The factory image SBOMs are `sbom.spdx.json` and `sbom.cdx.json`. The update
payload SBOMs are `bundle.spdx.json` and `bundle.cdx.json`. These describe expected
contents even when you select only an SBOM for publication. Bakery assumes that
root filesystem packages ship in both. Use `distribution = "image"` or
`distribution = "bundle"` for additions specific to one artifact.

## Register software

For a fixed version, add a declaration to `recipe.toml`. File paths in
`notices`, `sources` and `sbom` are relative to the definition directory.
List only files that you intend to distribute. Use distinct file names.

```toml
[[components]]
name = "controller"
version = "1.2.3"
license = "Apache-2.0"
notices = ["LICENSE", "NOTICE"]
files = ["/usr/bin/controller"]
sources = ["controller.tar.gz", "fix.patch", "config", "build.sh"]
sbom = "vendor.cdx.json"
```

For a version selected during a build, run the helper from a recipe step.

```sh
rugix-build component add controller --version "$version" \
    --file /usr/bin/controller --license Apache-2.0 \
    --notice "$RECIPE_DIR/LICENSE" --source-input source
```

Here, `source` names a file already acquired with `rugix-build lock` or
`rugix-build record` in the same scope. Registration also works without a
lockfile. Use `--source PATH` for a local file or `--source-url HTTPS_URL`
for a source archive. Bakery fetches the URL when collecting sources. Supply
`--source-sha256` to verify its contents against an expected digest.

Use `rugix-build component add --from component.json` for a JSON declaration
with the same fields. Use `package` and the installed binary version to enrich
a Debian package. The package retains its Debian source identities.
The `sbom` field imports names, versions, package URLs and recognized license
expressions from SPDX 2 or CycloneDX JSON. Review the upstream SBOM and make
sure your source archive covers embedded software.

## Include rule outputs

For a run rule, use `[[execution.components]]` or call the helper from the
command. Expose the records as a regular directory output so that a graph
can forward it to a system.

```toml
[execution.outputs.metadata]
kind = "directory"
path = "components"
```

Bind the output of the system rule that contributes the software.

```toml
[systems.device.components]
inputs = [{ rule = { node = "vendor", output = "metadata" } }]
```

## Document source exemptions

Source collection fails if a declared component lacks sources. Record a
reviewed exception for an exact version in `rugix-bakery.toml`.

```toml
[[systems.device.sources.reviewed]]
kind = "declared"
name = "radio-firmware"
version = "2"
reason = "Vendor distributes this firmware in binary form under agreement 42."
```

The archive manifest records the reason. A version change requires a new
decision. The existing `exemptions` table also accepts a `declared` section
for decisions that apply to every version.
