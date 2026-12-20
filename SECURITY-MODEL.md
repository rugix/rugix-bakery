# Rugix Bakery Security Model

> [!WARNING]
> This model describes Rugix Bakery after the following changes. Until they
> are released, the guarantee of [Authentic Inputs](#authentic-inputs) and
> parts of [Development and Release](#development-and-release) do not hold:
> some downloads are not verified, custom Debian mirrors are not
> authenticated, and the image build fetches unpinned files.
>
> 1. **Pinned downloads:** imported images, the Alpine minirootfs, the Raspberry
>    Pi firmware of `core/rpi-alpine-setup`, and Rugix Ctrl releases must match
>    a pinned SHA-256 hash, which Rugix Bakery checks before it extracts or
>    decompresses a download and whenever it reuses one from its cache.
>    Imports decompress the verified download anew instead of reusing an
>    earlier decompressed copy. `core/rugix-ctrl` installs the Rugix Ctrl of
>    the Rugix Bakery image by default.
> 2. **Signed custom mirrors:** `core/debian-bootstrap` verifies custom mirrors
>    with a `keyring` parameter instead of marking them `[trusted=yes]`.
> 3. **Pinned image inputs:** the build of the Rugix Bakery image pins its base
>    image by digest and the Raspberry Pi firmware, the EEPROM images, Syft, and
>    the shell configuration by checksum.
> 4. **Release provenance:** signed build provenance for release archives and
>    container images, and instructions in `RELEASING.md` to verify it.
> 5. **Development process:** `CODEOWNERS`, `AGENTS.md`, and `osv-scanner` in
>    CI.
>
> Each change includes the tests that the Verification sections name.

This document explains what Rugix Bakery protects, against whom, and where its
protection ends. It is written for three groups of readers:

- **Contributors and reviewers** judge changes against it. The code that
  implements its protections is listed in [`CODEOWNERS`](.github/CODEOWNERS).
- **Integrators** who build products with Rugix Bakery learn which protections
  it provides and what their build setup and product must do. The
  [Rugix Bakery documentation](https://rugix.org/docs/bakery/next) explains
  [CI/CD integration](https://rugix.org/docs/bakery/next/advanced/ci-cd-integration),
  [signing with an HSM](https://rugix.org/docs/bakery/next/advanced/hsm-signing),
  and [reproducible builds](https://rugix.org/docs/bakery/next/advanced/reproducible-builds).
- **Security researchers** can tell a vulnerability from intended behavior.
  Please report vulnerabilities privately, as the
  [security policy](https://github.com/rugix/.github/blob/main/SECURITY.md#reporting-a-vulnerability)
  describes.

The model covers the code in this repository at the same commit: Rugix Bakery,
its launcher `run-bakery`, its container image, the isolator, the `core`
repository, and the project templates. The Rugix Ctrl and Rugix Bundler that
the image bundles are covered by the
[Rugix security model](https://github.com/rugix/rugix/blob/main/SECURITY-MODEL.md).
Other repositories of recipes and rules, such as `rugix-extra`, are not
covered.

## What Rugix Bakery Does

Rugix Bakery builds system images and Rugix Ctrl update bundles on a build
machine or in CI. A **project** describes the systems to build. Each system's
root filesystem starts from a base layer, which bootstraps Debian or Alpine
Linux from package mirrors or imports a published image, such as Raspberry Pi
OS. **Recipes** then customize the filesystem, and **rules** turn it into
filesystem images, disk images, signed boot artifacts, and signed update
bundles. Recipes and rules come from the project itself or from
**repositories**, which are local directories or Git repositories that the
project references. Rugix Bakery runs in a container started by `run-bakery`,
and it caches layers and rule outputs so that unchanged parts are not rebuilt.

Rugix Bakery is a tool of the **integrator** who builds the product. The
integrator chooses the project's repositories and pipelines, operates the
build machines, and holds the keys that sign the product's boot artifacts and
bundles. The Rugix project holds none of these keys.

## Trust Model

```mermaid
flowchart LR
    subgraph sources["Sources"]
        direction TB
        M["Mirrors and<br/>download servers"]
        G["Repositories<br/>(Git)"]
    end
    subgraph host["Build machine"]
        direction TB
        B["Rugix Bakery<br/>(container)"]
        P["Project, caches"]
        K["Signers<br/>(key files, HSM)"]
    end
    D["Devices"]
    M -- "packages, images,<br/>binaries" --> B
    G -- "recipes, rules" --> B
    P <--> B
    B -- "content to sign" --> K
    K -- "signatures" --> B
    B -- "images, bundles" --> D
```

Rugix Bakery **trusts**:

- **The project and its repositories.** Recipes, rules, environments, and
  templates are code. This code runs as root in the build container, can read
  the whole project, including key files, and can change any output. Rugix
  Bakery does not isolate it from other build code; the isolator only gives it
  a root-like environment through Linux namespaces and is no security
  boundary. With Docker, `run-bakery` starts the container privileged, so this
  code is as powerful as root on the build machine. The project's `[patch]`
  table and a `*.local.toml` file next to its configuration can replace any
  repository, including repositories that other repositories declare.
- **The build machine.** Anyone who can run containers on it or write the
  project directory, its `.rugix` directory, or the cache volume can change the
  results that Rugix Bakery reuses.
- **The Rugix Bakery image** and the tools in it, including the bundled Rugix
  Ctrl and Rugix Bundler.
- **Upstream signing keys and pinned hashes.** Packages are authentic if the
  distribution's keys sign them. Other downloads are authentic if they match a
  hash that a definition or the project pins.
- **The signers.** Whoever holds a signing key decides what devices accept.

Rugix Bakery does **not trust**:

- **Mirrors, download servers, and networks.** They may serve content that an
  attacker chose.
- **The output of signers.** A signer may use the wrong key or sign different
  content, for example because it is misconfigured.
- **Storage and transport after the build.** Images and bundles may be
  modified before they reach a device or on the device's storage.
- **Its own supply chain.** Dependencies and the build of releases are
  protected as described in [Development and Release](#development-and-release).

## Threats

Each untrusted party has its own ways to attack the products that Rugix Bakery
builds. The guarantees below refer to these threats by number.

**Attackers who control download sources.** Package mirrors, image servers,
and release servers deliver most of what an image contains. An attacker who
controls one of them, or the network to it, can serve modified packages, base
images, firmware, or binaries. The attacker's code then runs on every device
built from them and, because package scripts run as root during the build, on
the build machine with access to its keys (**T1**<a id="t1"></a>). Without
modifying anything, the attacker can also serve outdated but authentic
packages, so that new images keep known vulnerabilities
(**T2**<a id="t2"></a>).

**Attackers who target repositories.** An attacker who compromises a
repository that a project uses, or who moves a branch or tag that the project
follows, can run code in every subsequent build (**T3**<a id="t3"></a>).

**Attackers who target signing.** Because devices accept whatever the
integrator's keys sign, the keys are a target in their own right. Keys and HSM
PINs pass through the build, where they may leak into caches, logs, or
published artifacts (**T4**<a id="t4"></a>). A signer that is misconfigured or
compromised may return a signature by another key or over other content,
producing artifacts that devices refuse or, worse, accept without the
integrator having built them (**T5**<a id="t5"></a>).

**Attackers who modify images after the build.** Images travel through
storage, factory programming, and distribution, and they stay on device
storage for years. An attacker who modifies the boot files or the root
filesystem on the way or on the device can run code on it
(**T6**<a id="t6"></a>).

**Attackers who influence the build machine.** An attacker who can run a
build on the same machine as the integrator's release builds, for example
through a pull request that CI builds, can plant results that later release
builds reuse from the cache (**T7**<a id="t7"></a>). An attacker who
compromises the build machine can change the release itself, and the change
goes unnoticed unless someone checks the release against its sources
(**T8**<a id="t8"></a>).

**Attackers who extract secrets from devices.** A secret that the build puts
into the image, such as an SSH host key or a development signing key, is the
same on every device. An attacker who extracts it from one device can use it
against all of them (**T9**<a id="t9"></a>).

**Attackers who compromise releases.** Integrators build their products with
Rugix Bakery releases. An attacker who compromises one of Rugix Bakery's
dependencies, the inputs of its image, or its build can reach every product
built with the affected release (**T10**<a id="t10"></a>).

## Guarantees

### Authentic Inputs

**Guarantee.** Packages and files that Rugix Bakery or a core definition
downloads enter a build only if they are authentic. This addresses [T1](#t1).

**How it holds.** Rugix Bakery authenticates each kind of download:

- **Debian packages.** `core/debian-bootstrap` uses mmdebstrap, and apt
  verifies the signed `Release` file of each mirror and the hashes of every
  package. Debian mirrors are verified with the Debian archive keyring in the
  Rugix Bakery image, custom mirrors with the keyring that the project
  supplies.
- **Alpine packages.** apk verifies the signature of each package with the
  keys of the Alpine minirootfs, which itself must match the hash that
  `core/alpine-bootstrap` pins for the selected release.
- **Other downloads.** Imported images, the Raspberry Pi firmware of
  `core/rpi-alpine-setup`, and Rugix Ctrl releases must match a SHA-256 hash
  that the definition or the project pins. Rugix Bakery checks the hash before
  it extracts or decompresses a download and whenever it reuses one from its
  cache. Imports decompress the verified download anew instead of reusing an
  earlier decompressed copy, so that every byte the build consumes is covered.
  The core layers pin
  the hashes of their images. By default, `core/rugix-ctrl` installs the Rugix
  Ctrl that the Rugix Bakery image bundles and downloads nothing.

**Verification.**

- System tests: `tests/test_downloads.py` refuses an imported image and a
  Rugix Ctrl release whose hash does not match, also when a modified download
  is in the cache, checks that a modified decompressed copy in the cache does
  not reach the build, and refuses a custom Debian mirror without a matching
  keyring.

**Limits.** A download is only as trustworthy as its upstream: a compromised
distribution key, or a hash pinned for a malicious file, passes the checks.
Signatures do not show that packages are current ([T2](#t2)). Apt refuses a
`Release` file after its `Valid-Until` date, but only some suites, such as
`debian-security`, set one, Debian snapshots deliberately ignore it, and
Alpine indexes do not expire. Rugix Bakery cannot check what recipes, rules,
environments, and templates download themselves, for example the base images
of environments, which their Dockerfiles name by tag, or the tools and layers
that the Yocto template installs. Git sources are fixed only if the project
pins them to a commit with `rev`.

### Verified Signatures

**Guarantee.** The core compositions use a signature only if it verifies
against the configured certificate or public key and covers the content that
the build produced. This addresses [T5](#t5).

**How it holds.** Signers are ordinary rules, so that a project can sign with
key files, an HSM, or a KMS. The core compositions check every signer's result
before they use it. They attach each EFI signature to the unsigned executable
that the composition built and verify it against the boot certificate. They
verify each bundle signature with Rugix Ctrl's checks against the bundle
certificate and check that the signature covers the bundle's metadata. They
verify each Raspberry Pi boot image signature against the configured public
key. A signature that fails a check fails the build.

**Verification.**

- System tests: `tests/test_verified_systems.py` checks that a signature from
  an HSM signer matches, and `tests/test_verified_boot.py` checks EFI and
  bundle signatures and their signing times.

**Limits.** Rugix Bakery verifies against the certificate or key that the
project supplies; it cannot tell whether that is the right one for the
product. A signer signs whatever build code asks it to sign while the build
runs. Projects that wire their own signing rules without the verification
rules get no such check.

### Verified Boot

**Guarantee.** A device built with a verified composition boots only boot
artifacts signed with the project's boot key and a root filesystem that
matches them. Against attackers with access to storage, the files of the
running system outside its persistent paths match them too only if its root
overlay is kept in memory. This addresses [T6](#t6).

**How it holds.** The verified compositions, `core/image-efi-verified` and
`core/image-rpi-verified` and their Debian wrappers, build the root filesystem
as a read-only image and compute a dm-verity hash tree for it. They embed the
tree's root hash in the kernel command line and sign the boot artifacts that
contain it: on EFI systems a Unified Kernel Image (UKI) and systemd-boot, on
Raspberry Pi a boot image with the kernel, the initrd, the firmware, and the
command line. The firmware verifies the signature before it starts the kernel.
An initrd that implements the verified-root contract of
`core/debian-verified-root`, as the Debian wrappers' initrd does, then mounts
the root only through dm-verity with that root hash, so that reading a
modified block fails, and refuses to boot if more than one partition could be
the root. The compositions sign update bundles in the same build, so updates
install the same protected artifacts.

**Verification.**

- System tests: `tests/test_verified_systems.py` boots EFI releases and checks
  that the firmware refuses a modified UKI and that the initrd refuses a
  corrupted root and an ambiguous root. For Raspberry Pi, it checks the boot
  image's signature and command line without booting, because the firmware's
  enforcement cannot be emulated. `tests/test_verified_boot.py` checks that
  dm-verity detects corruption.

**Limits.** The guarantee rests on the firmware. On EFI systems, Secure Boot
must be enabled with the project's keys and the firmware settings protected,
and images that enroll their keys in Setup Mode must take their first boot in
a trusted environment, such as the factory. On Raspberry Pi, signed boot must
be enabled in the EEPROM and the key hash programmed into the one-time
programmable memory. Without that, the same images boot without verification.
The root check also rests on the initrd: a supplied initrd that does not
implement the verified-root contract defeats it.

Verification covers only the boot artifacts and the root filesystem. By
default, Rugix Ctrl keeps its root overlay on the data partition, which is not
authenticated. An attacker with access to storage can make that overlay
persist and use it to replace any file of the verified root, unless the
system sets `overlay = "in-memory"`, as the secure templates do. Persistent
paths on the data partition stay writable by such an attacker either way. The
guarantee covers authenticity, not freshness: the same attacker can restore an
older release that the same key signed. Pipelines other than the verified
compositions build images without verified boot.

### Secret Handling

**Guarantee.** Rugix Bakery itself records no secret in its result cache, its
cache keys, or its output. This addresses [T4](#t4).

**How it holds.** A rule declares the secrets it needs, such as a private key
or an HSM PIN, and the project binds them, typically to files. Rugix Bakery
mounts each secret read-only only into the rules that bind it, and layers
cannot bind secrets. To rebuild when a secret changes without recording its
content, a cache key includes an HMAC of the secret's hash with a random key
that only the project's cache holds. A cached result contains only the rule's
outputs, such as a signature.

**Verification.**

- System tests: `tests/test_rules.py` checks that a rotated secret causes a
  rebuild and that neither the cache nor Rugix Bakery's output contains the
  secret.

**Limits.** Secret files in the project directory are readable by every
recipe and rule, because they can all read the project. Build code controls
its own output and logs, so a rule that prints a secret or copies it into its
outputs discloses it. With an HSM or a KMS, build code can request signatures
while the build runs but cannot extract the key.

### Reproducible Builds

**Guarantee.** The core rules produce bit-identical outputs from the same
inputs, so that anyone with the inputs can rebuild the unsigned artifacts of a
release and check that the release's signatures cover them. This addresses
[T8](#t8).

**How it holds.** Rugix Bakery resolves one source date per build and passes
it to recipes and rules as `SOURCE_DATE_EPOCH`. It runs recipes in a
deterministic order. The core rules use the source date for timestamps and
signing times and create filesystems, disk images, boot artifacts, and bundles
independently of wall time, inode allocation, and directory order.

**Verification.**

- System tests: `tests/test_reproducibility.py` and
  `tests/test_core_reproducibility.py` build systems twice from clean caches
  and compare the partitions. `tests/test_verified_boot.py` does the same for
  dm-verity, UKIs, and signatures. No test rebuilds with another signer; that
  path relies on the compositions keeping unsigned artifacts separate from
  their signatures.

**Limits.** A rebuild matches only if every input is pinned: the Rugix Bakery
image by digest, Debian by snapshot, repositories by commit, and every
download by hash. Recipes and other rules must also be reproducible; Rugix
Bakery cannot make arbitrary commands reproducible. Without the signing keys,
a rebuild with another signer reproduces the unsigned artifacts, such as the
root filesystem image, its root hash, the unsigned UKI, and the Raspberry Pi
boot image. Artifacts that contain signatures, such as disk images and
bundles, match only with the original keys and a deterministic signature
scheme. Rugix Bakery does not compare builds itself.

### Device Defaults

**Guarantee.** Devices built with the core recipes and the templates use no
secret that the build shares between devices. This addresses [T9](#t9).

**How it holds.** `core/ssh` replaces the SSH host keys from the build with
keys that each device generates at first boot and keeps in its persistent
state. The core recipes set no passwords. The secure templates also remove the
build's host keys from the image, lock the root password, and disable password
authentication for SSH. Their `prepare.sh` generates development keys for each
project instead of shipping keys.

**Verification.**

- System tests: `tests/test_secure_template_efi.py` and
  `tests/test_secure_template_rpi.py` check the generated keys, their
  permissions, and that `prepare.sh` does not overwrite existing keys.

**Limits.** With `core/ssh` alone, the image still contains the build's host
keys, which no device uses. Project recipes can add any secret to an image.
Development keys from the templates are meant for development; products need
their own keys.

## Secure Defaults

Rugix Bakery's defaults are secure wherever the right choice does not depend on
the product.

| Setting | Default | To change it |
| --- | --- | --- |
| Package signatures | Required | Not configurable |
| Hashes of downloads | Required | Not configurable |
| Rugix Ctrl in images | From the Rugix Bakery image | `version` and `sha256` of `core/rugix-ctrl` |
| SSH host keys | Generated on each device | Not configurable |
| Secrets in the cache | Never stored | Not configurable |
| Container privileges | Privileged with Docker and on macOS, unprivileged with Podman on Linux | `RUGIX_PRIVILEGED` |

Custom Debian mirrors therefore need a `keyring`, and every download needs a
pinned hash. With Docker, Rugix Bakery needs privileges to create disk images
and to emulate other architectures. Rootless Podman confines build code to the
user who runs the build; rootful Podman does not.

## What Integrators Must Do

A product is protected as described here only if its integrator does the
following.

- Review every repository that the project uses, including repositories that
  other repositories declare and those that `[patch]` supplies, as code that
  runs with root privileges. Pin Git sources to commits with `rev`.
- Build releases without a `*.local.toml` file, so that local patches do not
  replace the reviewed repositories.
- Pin the Rugix Bakery image by digest with `RUGIX_BAKERY_IMAGE` and verify
  its provenance. Pin the base images of environments by digest.
- Build releases on a dedicated machine or runner. Do not build untrusted
  changes, such as pull requests from forks, with the project directory,
  caches, cache volume, or secrets that release builds use. Prefer rootless
  Podman.
- Keep production signing keys in an HSM or a KMS, supply PINs and key files
  as secrets from a protected store, and never commit them. Use the
  templates' development keys only for development.
- Pin every input that a release depends on, including a Debian snapshot, so
  that the release can be rebuilt and checked. Raise pinned versions and
  hashes when upstream fixes vulnerabilities.
- With a verified composition, enable signature enforcement in the device's
  firmware with the product's keys before devices ship, enroll keys only in a
  trusted environment, and set `overlay = "in-memory"` where attackers may
  access storage.
- Do not put secrets into images; provision device-specific secrets on the
  device.
- Build products with verified Rugix Bakery releases and update Rugix Bakery
  when it fixes vulnerabilities.

## Development and Release

Rugix Bakery's own development guards against compromised releases
([T10](#t10)). Changes to the code that implements the protections in this
document need a person's review; [`CODEOWNERS`](.github/CODEOWNERS) lists the
paths. `Cargo.lock` pins the Rust dependencies, and a submodule pins the Rugix
sources from which the image's Rugix Ctrl and Rugix Bundler are built. The
image build pins its base image by digest and every program and firmware file
it downloads by checksum; its Debian packages come from the current archive,
verified by signature but not pinned. The GRUB and U-Boot binaries in
[`boot/`](boot) are built by the scripts next to them from checksummed
sources. CI checks licenses
and advisories with `cargo-deny` and `osv-scanner`, and runs Clippy, unit
tests, and system tests on every pull request.

CI builds releases from release tags and publishes them with `SHA256SUMS`,
CycloneDX SBOMs, and signed build provenance for the archives and the
container image. [`RELEASING.md`](RELEASING.md) explains how to verify a
release. The
[security policy](https://github.com/rugix/.github/blob/main/SECURITY.md#supported-versions)
states which releases receive security fixes.

## What Is Not a Vulnerability

Rugix Bakery does not aim to isolate build code, to protect the build machine
against the project, to vet upstream content, or to enforce verified boot on
devices. The following behaviors are therefore intended. If you are unsure, or
if Rugix Bakery behaves differently than described here, please report
privately anyway.

- Anything that the project's recipes, rules, environments, or repositories
  do, including reading key files or changing the build machine
  ([T3](#t3)).
- Results that someone with write access to the project directory, its caches,
  or the build machine planted ([T7](#t7)).
- Authentic upstream content with vulnerabilities, and outdated packages that
  mirrors serve with valid signatures ([T2](#t2)).
- Signatures that a signer creates for whatever build code asks it to sign.
- Booting images without verification on devices whose firmware does not
  enforce signatures, and restoring older signed releases ([T6](#t6)).
- Secrets that project recipes put into images ([T9](#t9)).
- The test runner accepting any SSH host key from the virtual machines that it
  starts on the build machine for system tests.

## Maintaining This Model

A change that adds or changes a way for content to enter a build, a trust
boundary, a signing or verification step, the handling of secrets or caches,
or a default of the core repository must update this document in the same pull
request.
