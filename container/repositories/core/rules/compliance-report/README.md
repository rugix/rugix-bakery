## Check a Release

Enable release checks for a system to build its component inventory, notices,
source archive, file inventory and compliance reports together.

```toml
[systems.device.compliance]
enabled = true
policy.unowned-executable = "error"
policy.unknown-license = "error"
policy.source-exemption = "warning"
```

Run `./run-bakery bake system device`. Open `build/device/compliance.html`
to inspect the findings and follow links to the evidence. Use
`compliance.json` in CI. A finding defaults to a warning. A build that
requests a report returns a nonzero exit status for unresolved errors and
leaves the reports available for inspection.

Source collection still requires an archive or a justified exemption for
each required source. Resolve missing inputs before reviewing the report.
See [component declarations](../components/README.md).

## Choose a Policy

A finding identifies a gap or inconsistency in the evidence. A file's owner
is the package or declared component that claims it. Removing documentation
can produce `missing-file` findings for paths still in package checksum lists.

| Finding codes | What to check |
| --- | --- |
| `unknown-license`, `missing-notice` | License conclusions, notices and shared license texts |
| `missing-source`, `source-exemption` | Source links and recorded reasons for exceptions |
| `missing-origin`, `conflict` | Scanner-only findings or inconsistent component declarations |
| `missing-sbom`, `unexpected-sbom` | Component membership in each image and bundle SBOM |
| `unowned-executable`, `unowned-firmware` | Executables, libraries and boot files without an owner |
| `multiple-owners`, `missing-file` | Overlapping claims or absent declared or checksummed files |
| `modified-file`, `unverified-file` | Package checksum mismatches or missing checksums |
| `stale-review` | Review decisions that no longer match current evidence |

The file inventory covers the root filesystem and the boot and configuration
trees prepared for image assembly. Custom image rules can add files after
these trees are prepared. Inspect such changes separately. File ownership
comes from dpkg and explicit declarations. Declare individual files.
Paths under `/boot/` and `/config/` in component declarations refer to the
separate boot and configuration trees. Debian paths always refer to the root
filesystem. Bakery records SHA-256 digests
and uses the package's MD5 checksums to detect changes where available.

## Record a Review

Copy the `code`, `subject`, `version` and `evidence` fields of a finding from
`compliance.json`. Add a reason and commit the review with the project.
For an unknown license, you can also record a reviewed SPDX expression.

```toml
[[systems.device.compliance.reviews]]
code = "unknown-license"
subject = "my-app"
version = "1.2.3"
evidence = "<copy the evidence digest from the finding>"
reason = "Reviewed the upstream notices and the licenses for the bundled code."
license = "Apache-2.0"
```

A matching review leaves the finding visible and clears its policy error.
Revisit the decision when the version or evidence changes. Automated checks
cannot determine whether your distribution meets all legal obligations.

## Verify Offline

Retain the complete release directory and protect `manifest.json` separately.
Use your authenticated copy at `/trusted/device/manifest.json` and a locally
available Bakery image.

```sh
cmp /trusted/device/manifest.json build/device/manifest.json && ./run-bakery check-release build/device
```

Bakery compares published outputs with the trusted manifest, checks source
files against the manifest inside `sources.tar`, and repeats the checks with
the saved policy. It requires the complete set of supporting evidence.
Someone able to replace both the files and the manifest can change the
verification result. Keep an authenticated copy of the manifest.

For a partial build, select individual outputs such as
`--artifact files.json` or `--artifact compliance.html`. The latter produces
a self-contained report. Evidence links work when you also publish the
linked files.
