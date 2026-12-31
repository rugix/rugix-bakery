<p align="center">
    <img src="https://rugix.org/img/logo.svg" width="12%" alt="Rugix Logo">
</p>
<h1 align="center">
    Rugix Bakery
</h1>
<h4 align="center">
    Build custom Linux distributions in days, not months.
</h4>
<p align="center">
  <a href="https://github.com/rugix/rugix-bakery/releases"><img alt="Rugix Bakery Version Badge" src="https://img.shields.io/github/v/tag/rugix/rugix-bakery?label=version"></a>
  <a href="https://github.com/rugix/rugix-bakery/actions"><img alt="Pipeline Status Badge" src="https://img.shields.io/github/actions/workflow/status/rugix/rugix-bakery/build.yml"></a>
</p>

Rugix Bakery is an open-source build system for custom, OTA-ready Linux system
images. It is developed by the [Rugix](https://rugix.org) project.

Rugix Bakery makes building a system image (almost) **as easy as writing a
Dockerfile**. It provides a structured workflow for image customization, system
variants, testing, and release artifacts.

- **Supported Distributions**: Debian, Alpine Linux, and Raspberry Pi OS.
- **OTA Updates**: Over-the-air update capabilities powered by [Rugix Ctrl](https://github.com/rugix/rugix) out of the box.
- **Container-Based Builds**: Reproducible build environment from source to image.
- **System Variants**: Support for multiple configurations including test setups.
- **Integrated Testing**: Built-in system testing framework based on VMs.
- **SBOM Generation**: Built-in SBOM generation for regulatory compliance.

Rugix Bakery includes Rugix Ctrl update support out of the box and builds the
corresponding update bundles.

[**Get started today! Build your first system and deploy an update, all in under 30 minutes!**](https://rugix.org/docs/getting-started) 🚀

[For details, check out the documentation.](https://rugix.org/docs/bakery)

## Custom Image Pipelines

Repositories can supply build rules for filesystem images, disk assembly, and
update bundles. Rules run with Bakery's tools or in a Dockerfile-defined
environment. Compose them around existing layers and recipes to support custom
platforms. Standard system configurations use the same rule engine.

## Inspect Repository Building Blocks

Rules, recipes, and layers carry descriptions and optional Markdown documentation.
Inspect them without building their artifacts:

```shell
./run-bakery rules inspect core/image-ext4
./run-bakery recipes inspect core/ssh
./run-bakery layers inspect core/debian-trixie
```

Each command supports `--json`. Use `list --repository core --json` to export
a complete catalog for reference generation. See the
[definition catalog guide](https://rugix.org/docs/bakery/next/reference/definition-catalogs/)
for the metadata format and documentation workflow.

## Lock Build Inputs

Use `./run-bakery bake system device --lock` to record the inputs of a system
named `device`. Ordinary builds refresh the lockfile. Commit `rugix-bakery.lock`
and use `--frozen` in CI. Retain an input archive with `--archive-inputs` so
you can recover the artifacts with `rebuild` or verify them with `reproduce`.
See [Lock Build Inputs and Reproduce a Release](https://rugix.org/docs/bakery/next/advanced/build-inputs/)
for archive requirements and the rule and recipe helpers.

## Shell Completion

In an existing project, update `run-bakery` to match your Rugix Bakery
release before generating a script. For example, to enable completion in the current Bash session, run
`source <(./run-bakery completions bash)`. The release also includes
`run-bakery.bash`, `run-bakery.fish` and `run-bakery.zsh`.
See [Shell Completion](https://rugix.org/docs/bakery/next/#shell-completion)
for installation instructions.

## Using Rugix Ctrl with Other Build Systems

Choose Rugix Bakery when you want to build on Debian, Alpine Linux, or Raspberry
Pi OS without maintaining a full source-based distribution build. If your
product already uses Yocto, integrate Rugix Ctrl directly with the official
[open-source Yocto layers](https://github.com/rugix/meta-rugix).

## Development Environment

Install Nix with flakes enabled, [mise](https://mise.jdx.dev/), and rustup.
Development builds support x86-64 and AArch64 Linux:

```sh
git submodule update --init --recursive
mise install
mise run build
```

`mise run build` creates the local `ghcr.io/rugix/rugix-bakery:dev` image.
Tasks enter Nix automatically when needed.

Use `mise run check` for Rust checks, `mise run codegen` to regenerate bindings
and schemas, and `mise run doc` to build Rust documentation. To build binaries
for one target, for example:

```sh
mise run build-binaries aarch64-unknown-linux-musl
```

Binaries and SBOMs are written to `build/binaries/<target>/` and archived as
`build/binaries/<target>.tar`. See the [system test guide](tests/README.md)
for image setup and VM tests.

## Releases

See the [release guide](RELEASING.md) for release previews, tagging, automatic
publication, and recovery.

## Support

This repository is covered by
[Tier 1: Core](https://rugix.org/support-commitment/#tier-core) of the Rugix
Support Commitment.

## Licensing

This project is licensed under either [MIT](https://github.com/rugix/rugix-bakery/blob/main/LICENSE-MIT) or [Apache 2.0](https://github.com/rugix/rugix-bakery/blob/main/LICENSE-APACHE) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in this project by you, as defined in the Apache 2.0 license, shall be dual licensed as above, without any additional terms or conditions.

Rugix is a registered trademark of Silitics GmbH. The licenses do not grant
rights to use it. See the
[Rugix Trademark Policy](https://rugix.org/legal/trademark-policy).

---

Made with ❤️ for OSS by [Silitics](https://www.silitics.com)
