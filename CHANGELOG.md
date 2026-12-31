# Changelog

## Unreleased

- Enable `[systems.device.compliance]` to inspect shipped files, verify release
  evidence and enforce review decisions. Use `./run-bakery check-release build/device`
  with a locally available Bakery image. See the [release checks guide](container/repositories/core/rules/compliance-report/README.md).

- When collecting sources with `core/rpi-include-firmware`, exempt each
  EEPROM binary with a reason. For example, set
  `systems.device.sources.exemptions.declared."rpi-pieeprom.upd"` to the
  justification for distributing that binary without sources.

- Enable `[systems.device.components]` for a component inventory and separate
  factory image and update bundle SBOMs. Declare software in recipes and
  rules or register it at build time with `rugix-build component add`.
  See [component declarations](container/repositories/core/rules/components/README.md).
- Include declared sources in `sources.tar` and support version-specific source
  exemptions with a recorded reason.

- Collect copyright notices for Debian systems with a `[systems.device.licenses]`
  table. The `core/debian-licenses` rule creates `notices.txt` and `licenses.json`.
  Run `rugix-build save-licenses` in a recipe before stripping documentation.

- Lock the Bakery image, Git repositories, build environments, layer imports,
  APT downloads, and values or files requested by rules and recipes.
  Use `--lock` to start a lockfile. Ordinary builds refresh it while preserving
  generated identities. Use `--frozen` to require the recorded inputs.
- Use `rugix-build lock` to resolve inputs and `rugix-build record` to retain
  existing values or files and check them against the lockfile.
- Refresh the Debian snapshot on ordinary builds with `snapshot = "auto"`.
- Publish `manifest.json` with system builds. Use `--archive-inputs` and an
  updated launcher to retain a release. Run `./run-bakery rebuild inputs.tar`
  to keep the rebuilt artifacts or `./run-bakery reproduce inputs.tar`
  to verify that the outputs match and discard the rebuild.
  The names `manifest.json` and `inputs.tar` are reserved for these outputs.
- Clamp imported layer timestamps to the selected source date.
- Run recipe steps with the same numeric prefix in filename order.
- Pin the updates and security updates of a suite when `core/debian-bootstrap` uses
  a `snapshot`. Previously, pinned systems silently missed both. Existing pinned
  layers pick up the updates available at their timestamp and rebuild with newer
  packages. Systems with a `snapshot` also no longer contain `mmdebstrap` and an
  ineffective APT configuration file.
- Add `core/debian-sources`, which archives the exact sources of all Debian packages
  in a system. With a `[systems.<name>.sources]` table, `bake system` publishes them
  as `sources.tar`, including the sources of the GRUB and U-Boot binaries that Rugix
  Bakery adds. Baking fails if a source is missing and not exempt.
- Build U-Boot for `rpi-uboot` from its pinned source with `core/rpi-u-boot` instead
  of shipping binaries. The first build downloads the compilers and the source.
- Assemble GRUB for `generic-grub-efi` from the modules of Debian 13 (Trixie) with
  `core/grub-efi`. Set the system option `grub-source = "rootfs"` to use the GRUB
  packages of the system instead.
- Add Bash, Fish and Zsh completions for `./run-bakery`. Update the launcher
  in existing projects before generating scripts. Project suggestions work
  offline after `./run-bakery pull`.
- Remove the `rugix-util` debugging CLI from build containers and binary archives.
- Update the bundled Rugix Ctrl and Rugix Bundler to Rugix 1.5.1.
  `core/sign-bundle-rugix` accepts ML-DSA signatures from replacement signers,
  and Rugix Bundler writes bundles to bare output file names.
- Add a `source` parameter to `core/systemd-boot` and `core/efi-stub`. With
  `rootfs`, each rule takes its executable from a root filesystem instead of
  Rugix Bakery. `boot-efi-source = "rootfs"` on `core/image-efi-verified` and
  `core/image-debian-efi-verified` does so for both.
- With Secure Boot keys, require a bootloader that identifies itself as
  systemd-boot 252 or later in `core/prepare-efi-esp`. Older releases ignore
  key enrollment.
- Support external template repositories in `init`, both git repos and local
  directories.
- Replace the bundled `templates.toml` manifest with `rugix-templates.toml`.

- Add `--system-version` to `bake system` and `bake bundle`. It sets the release
  version and records it in predefined and verified image bundles for Rugix
  Ctrl's rollback protection. Both pipelines read bundle products from
  `[systems.<name>.bundle]`.
- `RUGIX_LOG_FORMAT=full` adds timestamps and span fields to log output.
  Colors follow the `NO_COLOR` and `CLICOLOR` conventions.
- Add a `[patch]` table to `rugix-bakery.toml` that replaces repository
  sources by exact project-relative alias path, for example
  `repo/dep/nested-dep`. Each alias path can be patched independently, even when
  aliases share a repository source. For local-only patches, use
  `rugix-bakery.local.toml` and keep it out of version control.

## Version 0.9.6

- Add opt-in persistent rule cache directories through `uses-cache-dir` and
  `RUGIX_CACHE_DIR`.
- Mount the project recursively so rules and recipes can access nested volumes.
- Improve error reports for artifact resolution.
- Refresh Raspberry Pi OS Trixie and Bookworm base images and fix initramfs
  generation during package upgrades.
- Add release preview and guarded tagging tasks, with automatic GitHub release
  publication after CI checks and system tests succeed.

- Warn when automatic target emulation setup fails and include emulation guidance
  in subsequent layer build errors, while preserving the original failure.

- Introduce repository-defined build rules with artifact inputs and outputs,
  parameters, sensitive inputs, tooling environments, and reusable compositions.
- Add system `rules` and `outputs` to compose build rules and publish named
  artifacts. Use the predefined pipeline's outputs in system rules through the
  reserved `target` node.
- Add `bake system` to publish system artifacts. Repeat `--artifact` to build only
  selected artifacts and their dependencies.
- Configure predefined-pipeline bundles in `[systems.<name>.bundle]`. Bundles
  are enabled by default for supported targets and disabled for unknown targets.
  `bake system --disable-compression` overrides compression for one build.
- Add `hash` outputs to `core/bundle-rugix` and `core/sign-bundle-rugix`.
  Standard bundles publish their hash as `system.rugixb-hash`.
- Deprecate `bake image` and `bake bundle`; both commands remain available.
- Provide generic filesystem, disk assembly, archive, and bundle rules, with
  reproducible outputs and automatic filesystem sizing.
- Track declared artifact contents and registered project dependencies when
  caching rules and layers. Include secret changes using cache-local fingerprints.
- Add rule, recipe, and layer inspection with JSON catalogs for documentation.
- Add verified boot for EFI and Raspberry Pi 4/CM4 and Pi 5: rules for
  SquashFS root images with dm-verity, signed UKIs and systemd-boot, signed
  Raspberry Pi boot images, signed update bundles, and GPT factory images, with
  A/B release compositions and matching Debian setup recipes.
- Add a `secure-boot-keys` input to the EFI verified-boot rules. systemd-boot
  enrolls the supplied `PK.auth`, `KEK.auth`, and `db.auth` when the firmware
  is in Setup Mode.
- Add `default` to rule input definitions. Inputs with a default become
  optional.
- Add `free-percent`, `minimum-size`, and `size-alignment` to `core/image-fat`
  for automatic capacity with headroom, and `compression = "none"` to
  `core/image-squashfs`.
- Add rule parameters: compositions declare replaceable operations with an
  interface and a default implementation, and callers bind their own rules
  through `rules` on an invocation. Bakery checks implementations against their
  interfaces while planning.
- Make the signers of the verified-boot compositions replaceable rule parameters
  (`efi-signer`, `rpi-signer`, and `bundle-signer`) for signing with an HSM or a
  KMS. Bind the keys of the default signers through `rules`, for example
  `rules.efi-signer.secrets.key`. Bakery verifies every signature independently
  of the signer with `core/verify-efi`, `core/verify-rpi`, and
  `core/attach-bundle-signature`, which applies Rugix Ctrl's CMS verification.
  `core/sign-bundle-rugix` is a composition with a replaceable `signer`, which
  defaults to `core/sign-cms`.
- Add `before` and `after` to recipe configurations to order recipes relative to
  each other without including them. These constraints take precedence over
  priorities, which still order all other recipes.

- Update `russh` to 0.65 to resolve RUSTSEC-2026-0492 and RUSTSEC-2026-0495,
  and replace the yanked `chacha20` 0.10.1 and `wnaf` 0.14.0.
- Accept `--param-file` in the `test` command, for example, to authorize an SSH
  key for test workflows without a separate layer.
- Report the exit code of a failing `run` step of a test workflow.
- Use KVM in test workflows only if `/dev/kvm` is accessible and report Qemu's
  error output if Qemu fails to start.
- Keep the user's groups when `run-bakery` runs Podman with a `/dev/kvm` that
  only group members may access, so that test workflows use KVM.
- Allow `core/rugix-ctrl` to run again in a layer whose parent already ran it,
  for example, when a layer adds `core/rugix-ctrl-daemon`.
- Resolve parameter-file recipe references from the project repository, so
  `core/ssh` overrides only the core recipe and `ssh` selects a project recipe.
- Capture package installation output in layer build logs.
- Use a stable UTF-8 locale for package installation and recipe steps running
  inside the target system.
- Update e2fsprogs to version 1.47.4.
- Preserve hardlinks, sparse files, device nodes, FIFOs, permission and special
  mode bits, ACLs, and extended attributes when importing ext filesystems and
  serializing layers. When importing ext filesystems, reject sockets, project
  quota IDs, and non-representable inode flags instead of silently dropping
  them.
- Construct ext4 filesystems directly from the normalized layer directory and
  pass the configured source date to e2fsprogs for reproducible output.

## Version 0.9.5

- Fix Debian-based image builds with Rugix Ctrl 1.4 by installing package dependencies.
- Refresh dependencies to resolve security advisories in `crypto-bigint`, `ctutils`,
  `h2`, `rustls`, `rustls-webpki`, `tokio`, and `webpki-roots`.

## Version 0.9.4

- Update the bundled Rugix Core repository.
- Add an optional core recipe for the privileged Rugix Ctrl daemon.
- Fix handling of the `bootable` flag for image partitions.
- Resolve Rugix Ctrl major-version channels by release publication time.
- Use the published `anyver`, `byte-calc`, and `reportify` crates instead of
  vendored copies.
- Refresh dependencies to resolve advisories in `cmov`, `quinn-proto`, `russh`,
  and `tar`.

## Version 0.9.3

- Generate CycloneDX SBOMs alongside SPDX SBOMs.
- Add experimental system mixins for conditional layer fragments.
- Add an experimental generic BSP target.
- Allow custom SquashFS options.
- Make BSP metadata optional.
- Fix Debian architecture selection for `armhf`.
- Encode partition UUIDs using lowercase hexadecimal.

## Version 0.9.2

- Add recipe parameter overrides.
- Support KVM hardware acceleration when running tests.
- Include Skopeo and the latest Rugix Bundler for creating application bundles.
- Preserve the required permissions of bundled application files.

## Version 0.9.1

- Store the bundle hash in a separate file.
- Allow Debian mirror components to be configured.

## Version 0.9.0

- Split Rugix Bakery from Rugix Ctrl and begin versioning it independently.
- Make rootless Podman the default and support unprivileged builds through user
  namespaces.
- Allow Bakery to run from arbitrary working directories.
- Extract filesystems without elevated privileges.
- Add custom package mirror support and a Raspberry Pi OS Trixie layer.
- Rename CLI parameters for consistency, including `source` to `version`.
- Stop installing Rugix Admin from the `rugix-ctrl` recipe.

## Version 0.8.17

- Re-release of v0.8.16 due to immutable release preventing CI from publishing assets.

## Version 0.8.16

- Use `/usr/bin/env` instead of hard-coded paths.
- Improved progress reporting for delta updates.

**Note:** This release migrates to the Rugix GitHub organization.

## Version 0.8.15

- Parallel compression of Rugix update bundles.
- Project templates now default to Debian Trixie.

## Version 0.8.14

- Cryptographic integrity verification through embedded signatures.
- Compatibility with Mender and RAUC.
- State resets with backups of the old state.
- Data partition mount scripts.

## Version 0.8.13

- Fix build issues caused by layout changes in Raspberry Pi's firmware repository.

## Version 0.8.12

- Static delta updates using Xdelta.
- Update simulator as part of Rugix Bundler.

## Version 0.8.11

- Fix `fsck` invocation on data partition.

## Version 0.8.10

- Automated, built-in generation of SPDX SBOMs through Syft.

## Version 0.8.7

- Fix issue determining block device size on 32-bit platforms.

## Version 0.8.6

New features:

- Support GPT-based partition layouts on Raspberry Pi.

Bug fixes:

- Fix spurious boot errors after `fsck` repaired the data partition.
- Fix incompatibility issues with Raspberry Pi OS's initial ramdisk.

## Version 0.8.5

New features:

- Allow `auto_initramfs=1` on Raspberry Pi (required for SquashFS).
- Add new `update-install/progress` hook to report installation progress.

Bug fixes:

- Allow the default image path to be passed to `bake image`.
- Resolve compatibility issues when updating from older Rugix (Rugpi) versions.

## Version 0.8.4

- Fix broken reading of `system-build-info.json` on builds with a hot cache.

## Version 0.8.3

New features:

- Write release information to `/etc/rugix/system-build-info.json`.
- Support for SquashFS root filesystems (#6).

Bug fixes:

- Persist `machine-id` from state after updating rootfs.
- Check whether stdout is piped instead of stderr (#51).
- Change slot db directory to `/var/lib/rugix` (was `/var/rugix` before).
- Only copy image when output path differs from system image path (#53).

## Version 0.8.2

- Prevent error during update installation when using multiple block indices.

## Version 0.8.1

- Fix caching issue where cache is always cleared regardless of whether Docker image changed.

## Version 0.8.0

Rename to Rugix.

Rugix Ctrl:

- New format for update bundles.
- Adaptive delta updates with HTTP range queries.
- Support for any update scenario, including non-A/B updates and incremental updates.
- Support for any bootloader and boot process through custom boot flows.
- New JSON-based system information format.

Rugix Bakery:

- Ability to run VMs.
- Integrated system testing framework.

## Version 0.7.5

- Fixes off-by-one error in partition table sanity check affecting GPT layouts.

## Version 0.7.4

- Add support for verifying the hash of updates via `--check-hash`.

## Version 0.7.3

- Fixes issues with incompatible partition layouts when upgrading from v0.6 (see #29).

**Additional Notes:** Flashing a device with a v0.7.3 image and then installing an update based on an older 0.7 version will fail for the `rpi-` targets.

## Version 0.7.2

- Fixes bootstrapping of foreign architectures with `binfmt_misc`.

## Version 0.7.1

- Add `unknown` target.
- Limit size of MBR partitions (fix).

## Version 0.7.0

New features:

- Official support for Alpine Linux and Debian.
- Support for EFI systems and integration with Grub.
- Configurable image layouts.

Breaking changes to the image building pipeline:

- The `boot_flow` option has been superseded by `target`.
- The `include_firmware` option has been removed. To include a firmware update for Raspberry Pi, use the `core/rpi-include-firmware` recipe.
- The following recipes have been renamed:
  - `core/raspberrypi` => `core/rpi-raspios-setup`
  - `core/pi-cleanup` => `core/rpi-raspios-cleanup`
  - `core/apt-cleanup` => `core/pkg-cleanup` (also supports `apk` now)
  - `core/apt-update` => `core/pkg-cleanup` (also supports `apk` now)
  - `core/apt-upgrade` => `core/pkg-upgrade` (also supports `apk` now)
- The following recipes have been removed:
  - `core/disable-swap` (now part of `rpi-raspios-cleanup` via parameter)

## Version 0.6.6

- Allow for deferred reboots into the spare partition set.
- Make streaming updates the default.

## Version 0.6.5

- Allow booting from external USB devices.
- Fix issues with Docker due to the usage of `chroot`.

## Version 0.6.4

- Allow `gz` compressed tarballs as base layer.
- Check root filesystem size when building an image.
- Ignore any files in the `layers` directory not ending with `.toml`.

## Version 0.6.3

- Allow local `.tar` files to be used as a layer.
- Patch `/etc/fstab` instead of overwriting it.

## Version 0.6.2

- Create directories when baking images.
- Ignore `.DS_Store` directories/files.

## Version 0.6.1

- Transparent decompression of XZ-compressed images.
- Switch to streaming updates in Rugpi Admin.

## Version 0.6.0

- Introduction of layers.
- Introduction of repositories.
- Backwards-incompatible changes to image building pipeline:
  - Layers instead of recipes in `rugpi-bakery.toml`.
  - Removal of default recipes. Recipes must be explicitly enabled.
  - Separate `images` sections in `rugpi-bakery.toml`.

## Version 0.5.0

- Support for all models of Raspberry Pi via U-Boot.
- Support for persisting the overlay by default.
- Experimental support for streaming updates.

## Pre-Releases (0.1 to 0.4)

- Initial experimental version.
