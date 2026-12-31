## Inspect File Ownership

Enable [release compliance](../compliance-report/) and open `files.json` to
check which package or component claims a file. The rule walks the prepared
root filesystem, boot and configuration trees independently of the package
database. It can therefore find an executable copied into the image without
a package record. Inspect files added later by custom image rules separately.

For example, if `/usr/bin/controller` has an empty `owners` list, check how
your build installed it. If a recipe copied the binary, [register the
component](../components/) and list the installed path in `files`. For files
on the separate boot and configuration trees, use paths starting with
`/boot/` and `/config/` respectively. Debian package paths always refer to
the root filesystem.

## Check File Contents

For regular files, the rule records a SHA-256 digest. Where a Debian package
provides an MD5 checksum, the rule also checks the installed contents against
it. A file can have an owner without an independent checksum. Check the
`claims` for the expected values and `modified` for the comparison result.

The `missing` list includes declared files and files with package checksums
that the scan could not find. For example, a recipe that removes package
documentation can leave entries in the package checksum lists.
