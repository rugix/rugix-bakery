## Collect Notices

This rule collects Debian copyright files and the notices supplied with
component declarations. Review missing notices for firmware, bootloaders
and any files copied outside the package manager.

Add the following table to `rugix-bakery.toml` to collect copyright notices for
a Debian system named `device`.

```toml
[systems.device.licenses]
```

Bake the system and review `build/device/notices.txt` before distributing it.
The file contains each installed package's original copyright file, including
notices shared through symlinks. It also includes one copy per referenced file name
under `/usr/share/common-licenses/`. Missing notices and unresolved references
leave visible markers. The rule fails on invalid UTF-8. Convert such files to
UTF-8 before collection.

If a recipe removes documentation, call `rugix-build save-licenses` in a
`run` step after installation and before removal. The snapshot stays in the
layer outside the target filesystem. The final scan prefers installed files
and only reuses saved notices for an exact match of package name, architecture
and version. Keep the dpkg database in the target.

```sh
rugix-build save-licenses &&
    rm -rf "${RUGIX_ROOT_DIR:?}/usr/share/doc"
```

## Review the Evidence

`licenses.json` retains the original text, unresolved references in `missing`
and a list of paragraphs for machine-readable Debian copyright files (DEP-5).
Each paragraph keeps the original license label and, when recognized, an SPDX
expression. Review entries without a notice, without parsed paragraphs or
with an unresolved label. Check license exceptions and free-form text manually.
A package may use different licenses for different files. Label matching is
case-sensitive. Review Debian expressions with commas manually.

For example, after checking the actual terms, map a local label to an SPDX
expression or record a conclusion for a binary package.

```toml
[systems.device.licenses]
mappings.VendorPermissive = "MIT"
corrections.my-app = "Apache-2.0 OR MIT"
```

A single-word mapping also applies inside a compound expression. Multi-word
mappings match a complete label. Corrections apply to all versions and
architectures of a package. Review both when upgrading. The [JSON report](https://github.com/rugix/rugix-bakery/blob/main/schemas/rugix-bakery-licenses.schema.json)
keeps the correction in `conclusion`. Neither option changes the original notices.

## Use the Rule Directly

Supply the contents of the licenses table as `config` and the layer's
`evidence` output if you saved notices.

For example, to collect notices in a graph with a layer node named `base`,
bind the root filesystem and the evidence directory. The `records` input
reads component declarations from that directory.

```toml
[execution.rules.licenses]
uses = "core/debian-licenses"
inputs.rootfs = { rule = { node = "base", output = "rootfs" } }
inputs.records = { rule = { node = "base", output = "evidence" } }
inputs.evidence = { rule = { node = "base", output = "evidence" } }

[execution.outputs]
"notices.txt" = { rule = { node = "licenses", output = "notices" } }
```
