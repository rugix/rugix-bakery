"""Source archives contain the exact sources of all installed Debian packages.

These tests download small source packages from the Debian and Raspberry Pi archives.
"""

from __future__ import annotations

import hashlib
import json
import shutil
import subprocess
import tarfile
from pathlib import Path

import pytest
from rugix_testkit import BakeryBuilder

pytestmark = pytest.mark.extended

RASPBERRY_PI_KEY = (
    Path(__file__).parents[1]
    / "container/repositories/core/recipes/rpi-debian-setup/files/raspberrypi.gpg.key"
)

# `hostname 3.24` is only available as a Debian snapshot. The index of the Raspberry Pi
# archive omits `raspi-config 20260730`, but its pool still contains the files. If they
# disappear, pick another superseded version from
# https://archive.raspberrypi.com/debian/pool/main/r/raspi-config/.
STATUS = """\
Package: hostname
Status: install ok installed
Architecture: amd64
Version: 3.25

Package: signed-hostname
Status: install ok installed
Architecture: amd64
Version: 1:7
Source: hostname (3.24)
Built-Using: hostname (= 3.25)

Package: raspi-config
Status: install ok installed
Architecture: all
Version: 20260730

Package: product-app
Status: install ok installed
Architecture: amd64
Version: 1:1.0

Package: rugix-ctrl-musl
Status: install ok installed
Architecture: amd64
Version: 1.5.1
Source: rugix-debian

Package: removed-app
Status: deinstall ok config-files
Architecture: amd64
Version: 1.0
"""

RECIPE_STEP = """\
#!/bin/sh
set -eu
cd "$RUGIX_ROOT_DIR"
mkdir -p etc usr/share/apt/sources.list.d usr/share/keyrings var/lib/dpkg
ln -s /usr/share/apt etc/apt
ln -s /usr/share/debian.list usr/share/apt/sources.list.d/debian.list
cp /usr/share/keyrings/debian-archive-keyring.gpg usr/share/keyrings
gpg --dearmor < "$RECIPE_DIR/raspberrypi.gpg.key" > usr/share/keyrings/raspberrypi.gpg
cp "$RECIPE_DIR/status" var/lib/dpkg/status
cat > usr/share/debian.list <<EOF
deb [signed-by=/usr/share/keyrings/debian-archive-keyring.gpg] https://user:secret@snapshot.debian.org/archive/debian/20260901T000000Z/ trixie main
EOF
cat > usr/share/apt/sources.list.d/raspi.sources <<EOF
Types: deb
URIs: http://archive.raspberrypi.com/debian/
Suites: trixie
Components: main
Signed-By: /usr/share/keyrings/raspberrypi.gpg
EOF
"""


def test_archive_contains_exact_sources(
    env_project: BakeryBuilder, capfd: pytest.CaptureFixture[str]
) -> None:
    """Sources come from indexes, snapshots, vendor pools, releases, and Rugix Bakery."""
    project = env_project.project_dir
    (project / "layers/unfinished.toml").unlink()
    (project / "layers/base.toml").write_text('root = true\nrecipes = ["base"]\n')
    recipe = project / "recipes/base"
    (recipe / "steps").mkdir(parents=True)
    (recipe / "recipe.toml").write_text('description = "Debian fixture"\n')
    (recipe / "status").write_text(STATUS)
    shutil.copyfile(RASPBERRY_PI_KEY, recipe / "raspberrypi.gpg.key")
    step = recipe / "steps/00-run.sh"
    step.write_text(RECIPE_STEP)
    step.chmod(0o755)
    config = project / "rugix-bakery.toml"
    system = (
        '\n[systems.device]\nlayer = "base"\narchitecture = "amd64"\n'
        'target = "generic-grub-efi"\n\n[systems.device.sources]\n'
    )
    config.write_text(config.read_text() + system)
    bake = ["bake", "system", "device", "--artifact", "sources.tar"]
    archive = project / "build/device/sources.tar"

    with pytest.raises(subprocess.CalledProcessError):
        env_project.run(bake)
    output = capfd.readouterr()
    assert "product-app 1:1.0 (for product-app)" in output.out + output.err
    assert not archive.exists()

    reason = "Developed in-house."
    # GRUB is not a Debian package here, so an exemption of the package has no effect.
    config.write_text(
        config.read_text()
        + f'exemptions.debian = {{ product-app = "{reason}", grub = "Unused." }}\n'
    )
    env_project.run(bake)
    output = capfd.readouterr()
    assert "secret" not in output.out + output.err

    contents = {}
    with tarfile.open(archive) as sources:
        for member in sources:
            file = sources.extractfile(member)
            if file is not None:
                contents[member.name.removeprefix("./")] = file.read()
    assert b"secret" not in contents["manifest.json"]
    manifest = json.loads(contents.pop("manifest.json"))

    packages = {package["name"]: package for package in manifest["packages"]}
    assert set(packages) == {
        "hostname",
        "signed-hostname",
        "raspi-config",
        "product-app",
        "rugix-ctrl-musl",
    }
    assert [
        (source["name"], source["version"])
        for source in packages["signed-hostname"]["sources"]
    ] == [("hostname", "3.24"), ("hostname", "3.25")]

    [grub] = [
        source["version"]
        for source in manifest["sources"]
        if (source["kind"], source["name"]) == ("bakery", "grub")
    ]
    listed = {}
    exempt = {}
    for source in manifest["sources"]:
        identity = (source["kind"], source["name"], source["version"])
        if source["content"]["type"] == "exempt":
            exempt[identity] = source["content"]["reason"]
            continue
        for file in source["content"]["files"]:
            assert file["size"] == len(contents[file["path"]])
            assert file["sha256"] == hashlib.sha256(contents[file["path"]]).hexdigest()
            listed[file["path"]] = file.get("url")
    assert exempt == {("debian", "product-app", "1:1.0"): reason}
    assert set(listed) == set(contents)

    for path, origin in {
        "debian/hostname/3.25/hostname_3.25.dsc": "/archive/debian/20260901T000000Z/",
        "debian/hostname/3.24/hostname_3.24.dsc": "https://snapshot.debian.org/file/",
        "debian/raspi-config/20260730/raspi-config_20260730.dsc": (
            "https://archive.raspberrypi.com/"
        ),
        "debian/rugix-debian/1.5.1/rugix-v1.5.1.tar.gz": "https://github.com/rugix/",
        f"bakery/grub/{grub}/grub2_{grub}.dsc": "debian.org/",
    }.items():
        assert origin in (listed[path] or "")
    assert f"bakery/grub/{grub}/build/rules/grub-efi/build.sh" in contents

    # Lock the public endpoints, including the snapshot file information query.
    step.write_text(RECIPE_STEP.replace("user:secret@", ""))
    env_project.run([*bake, "--lock"])
    inputs = json.loads((archive.parent / "manifest.json").read_bytes())["inputs"]
    assert any(
        entry["request"].endswith("/hostname/3.24/srcfiles?fileinfo=1")
        and "sha256" in entry
        for entry in inputs.values()
    )
