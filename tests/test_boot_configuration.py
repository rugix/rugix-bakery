"""Reusable boot packaging accepts caller policy and preserves verification metadata."""

from __future__ import annotations

import json
import subprocess

import pytest
from rugix_testkit import BakeryBuilder


def test_rpi_boot_configuration(env_project: BakeryBuilder) -> None:
    """A composed text configuration reaches the signed tree without losing board settings."""
    project = env_project.project_dir
    firmware = project / "firmware"
    (firmware / "overlays").mkdir(parents=True)
    for name in ("start4.elf", "fixup4.dat", "board.dtb", "overlays/custom.dtbo"):
        (firmware / name).write_bytes(name.encode())
    for name in ("kernel", "initrd", "cmdline"):
        (project / name).write_text(name)
    rule = project / "rules/boot"
    rule.mkdir(parents=True)
    (rule / "rule.toml").write_text(
        '[inputs.boot]\nkind = "directory"\n'
        '[inputs.kernel]\nkind = "file"\n'
        '[inputs.initrd]\nkind = "file"\n'
        '[inputs.cmdline]\nkind = "file"\n'
        "[parameters.config]\n"
        '[execution]\ntype = "graph"\n'
        '[execution.rules.config]\nuses = "core/write-text"\n'
        'parameters.content = { parameter = "config" }\n'
        '[execution.rules.boot]\nuses = "core/prepare-rpi-boot"\n'
        'inputs.config = { rule = { node = "config", output = "file" } }\n'
        '[execution.outputs]\ntree = { rule = { node = "boot", output = "tree" } }\n'
    )
    config = "[all]\narm_64bit=1\nkernel=kernel8.img\ninitramfs initrd followkernel\ndtoverlay=custom\n"
    invocation = (
        'uses = "boot"\ninputs.boot = { path = "firmware" }\n'
        'inputs.kernel = { path = "kernel" }\n'
        'inputs.initrd = { path = "initrd" }\n'
        'inputs.cmdline = { path = "cmdline" }\n'
    )
    for uart in ("0", "1"):
        content = config + f"enable_uart={uart}\n"
        (project / "invoke.toml").write_text(
            invocation + f"parameters.config = {json.dumps(content)}\n"
        )
        env_project.run(["bake", "rule", "invoke.toml", f"build/uart-{uart}"])
        tree = project / f"build/uart-{uart}/tree"
        assert (tree / "config.txt").read_text() == content
        assert (tree / "kernel8.img").read_text() == "kernel"
        assert (tree / "initrd").read_text() == "initrd"
        assert (tree / "cmdline.txt").read_text() == "cmdline"
        assert (tree / "overlays/custom.dtbo").read_bytes() == b"overlays/custom.dtbo"


def test_efi_boot_timeout(env_project: BakeryBuilder) -> None:
    """ESP preparation applies the caller timeout while preserving UKI selection policy."""
    project = env_project.project_dir
    (project / "uki").write_bytes(b"signed uki")
    (project / "loader").write_bytes(b"signed loader")
    (project / "invoke.toml").write_text(
        'uses = "core/prepare-efi-esp"\n'
        'inputs.uki = { path = "uki" }\n'
        'inputs.bootloader = { path = "loader" }\n'
        'parameters.architecture = "amd64"\n'
        "parameters.timeout = 7\n"
    )
    env_project.run(["bake", "rule", "invoke.toml", "build/esp"])
    tree = project / "build/esp/tree"
    assert (tree / "loader/loader.conf").read_text() == (
        "default rugix-a.efi\ntimeout 7\neditor no\n"
    )
    assert (tree / "EFI/Linux/rugix-a.efi").read_bytes() == b"signed uki"


@pytest.mark.parametrize(
    ("rule", "filename", "output"),
    [
        ("systemd-boot", "systemd-bootx64.efi", "image"),
        ("efi-stub", "linuxx64.efi.stub", "stub"),
    ],
)
def test_efi_executables_from_rootfs(
    env_project: BakeryBuilder, rule: str, filename: str, output: str
) -> None:
    """EFI executables come from the root filesystem only on request and never escape it."""
    project = env_project.project_dir
    directory = project / "root/usr/lib/systemd/boot/efi"
    directory.mkdir(parents=True)
    (directory / filename).write_bytes(b"root filesystem executable")
    invocation = (
        f'uses = "core/{rule}"\n'
        'inputs.rootfs = { path = "root" }\n'
        'parameters.architecture = "amd64"\n'
    )
    (project / "invoke.toml").write_text(invocation)
    env_project.run(["bake", "rule", "invoke.toml", "build/bakery"])
    bundled = (project / f"build/bakery/{output}").read_bytes()
    assert bundled.startswith(b"MZ")
    (project / "invoke.toml").write_text(invocation + 'parameters.source = "rootfs"\n')
    env_project.run(["bake", "rule", "invoke.toml", "build/rootfs"])
    assert (
        project / f"build/rootfs/{output}"
    ).read_bytes() == b"root filesystem executable"
    # Inside Bakery, this absolute link would resolve to Bakery's own executable.
    (directory / filename).unlink()
    (directory / filename).symlink_to(f"/usr/lib/systemd/boot/efi/{filename}")
    with pytest.raises(subprocess.CalledProcessError):
        env_project.run(["bake", "rule", "invoke.toml", "build/escaped"])


def test_efi_key_enrollment_requires_systemd_boot_252(
    env_project: BakeryBuilder,
) -> None:
    """ESP preparation enrolls keys only with a systemd-boot that supports enrollment."""
    project = env_project.project_dir
    (project / "uki").write_bytes(b"signed uki")
    (project / "keys").mkdir()
    for name in ("PK.auth", "KEK.auth", "db.auth"):
        (project / "keys" / name).write_bytes(name.encode())
    (project / "rules/esp").mkdir(parents=True)
    (project / "rules/esp/rule.toml").write_text(
        '[inputs.uki]\nkind = "file"\n[inputs.keys]\nkind = "directory"\n'
        '[execution]\ntype = "graph"\n'
        '[execution.rules.loader]\nuses = "core/systemd-boot"\n'
        'parameters.architecture = "amd64"\n'
        '[execution.rules.esp]\nuses = "core/prepare-efi-esp"\n'
        'inputs.uki = { input = "uki" }\n'
        'inputs.bootloader = { rule = { node = "loader", output = "image" } }\n'
        'inputs.secure-boot-keys = { input = "keys" }\n'
        'parameters.architecture = "amd64"\n'
        '[execution.outputs]\ntree = { rule = { node = "esp", output = "tree" } }\n'
    )
    (project / "bundled.toml").write_text(
        'uses = "esp"\ninputs.uki = { path = "uki" }\ninputs.keys = { path = "keys" }\n'
    )
    env_project.run(["bake", "rule", "bundled.toml", "build/bundled"])
    assert (
        "secure-boot-enroll force\n"
        in (project / "build/bundled/tree/loader/loader.conf").read_text()
    )
    invocation = (
        'uses = "core/prepare-efi-esp"\n'
        'inputs.uki = { path = "uki" }\n'
        'inputs.bootloader = { path = "loader" }\n'
        'inputs.secure-boot-keys = { path = "keys" }\n'
        'parameters.architecture = "amd64"\n'
    )
    (project / "invoke.toml").write_text(invocation)
    (project / "loader").write_bytes(b"MZ#### LoaderInfo: systemd-boot 257.9-1 ####")
    env_project.run(["bake", "rule", "invoke.toml", "build/current"])
    (project / "loader").write_bytes(b"MZ#### LoaderInfo: systemd-boot 247.3-7 ####")
    with pytest.raises(subprocess.CalledProcessError):
        env_project.run(["bake", "rule", "invoke.toml", "build/old"])


@pytest.mark.parametrize("panic_timeout", [0, 47])
def test_verified_command_line(env_project: BakeryBuilder, panic_timeout: int) -> None:
    """User arguments and panic timing remain configurable beside authenticated geometry."""
    project = env_project.project_dir
    for name, content in (
        ("hash", "a" * 64),
        ("offset", "1048576"),
        ("size", "1048576"),
    ):
        (project / name).write_text(content)
    invocation = (
        'uses = "core/verified-cmdline"\n'
        'inputs.root-hash = { path = "hash" }\n'
        'inputs.hash-offset = { path = "offset" }\n'
        'inputs.data-size = { path = "size" }\n'
        f"parameters.panic-timeout = {panic_timeout}\n"
        'parameters.extra = "console=ttyAMA0,115200 loglevel=4"\n'
    )
    (project / "invoke.toml").write_text(invocation)
    env_project.run(["bake", "rule", "invoke.toml", "build/cmdline"])
    arguments = (project / "build/cmdline/cmdline").read_text().split()
    assert f"panic={panic_timeout}" in arguments
    assert "console=ttyAMA0,115200" in arguments
    assert "loglevel=4" in arguments
    assert "rugix.verity-root-hash=" + "a" * 64 in arguments
    assert "rugix.verity-data-blocks=256" in arguments
    (project / "invoke.toml").write_text(
        invocation.replace("console=ttyAMA0,115200 loglevel=4", "root=/dev/unverified")
    )
    with pytest.raises(subprocess.CalledProcessError):
        env_project.run(["bake", "rule", "invoke.toml", "build/rejected"])
