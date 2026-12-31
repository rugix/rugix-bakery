"""Verify release evidence against a miniature system with no network inputs."""

import json
from pathlib import Path

from rugix_testkit import BakeryBuilder

NOTICE = """Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/

Files: *
Copyright: Example Inc.
 2020 Contributors
License: GPL-2+
 See /usr/share/common-licenses/GPL-2.
\x20
Files: vendor/*
Copyright: Vendor
License: Project or BSD-3-clause
"""


def setup_debian_device(project: Path, options: str) -> Path:
    """Create a system with a shared copyright file and a stripped package."""
    (project / "layers/unfinished.toml").unlink()
    (project / "layers/base.toml").write_text('root = true\nrecipes = ["base"]\n')
    recipe = project / "recipes/base"
    (recipe / "steps").mkdir(parents=True)
    (recipe / "recipe.toml").write_text('description = "Debian fixture"\n')
    (recipe / "notice").write_text(NOTICE)
    (recipe / "status").write_text(
        "".join(
            f"Package: {name}\nStatus: install ok installed\n"
            "Architecture: amd64\nVersion: 1.0\n\n"
            for name in ("app", "copy", "legacy", "changed")
        )
    )
    step = recipe / "steps/00-run.sh"
    step.write_text(
        """#!/bin/sh
set -eu
cd "$RUGIX_ROOT_DIR"
mkdir -p etc var/lib/dpkg usr/share/doc/app usr/share/doc/legacy usr/share/common-licenses
cp "$RECIPE_DIR/status" var/lib/dpkg/status
cp "$RECIPE_DIR/notice" usr/share/doc/app/copyright
ln -s /usr/share/doc/app usr/share/doc/copy
ln -s app usr/share/doc/changed
echo 'Legacy notice /usr/share/common-licenses/Unknown' >usr/share/doc/legacy/copyright
echo 'Shared text' >usr/share/common-licenses/GPL-2
rugix-build save-licenses
rm -r usr/share/doc usr/share/common-licenses
sed -i '/Package: changed/,$s/Version: 1.0/Version: 2.0/' var/lib/dpkg/status
"""
    )
    step.chmod(0o755)
    config = project / "rugix-bakery.toml"
    config.write_text(
        config.read_text()
        + '\n[systems.device]\nlayer = "base"\narchitecture = "amd64"\n'
        + options
    )
    return project / "build/device"


def test_debian_notices(env_project: BakeryBuilder) -> None:
    """Reuse only matching notices and retain the evidence behind decisions."""
    output = setup_debian_device(
        env_project.project_dir,
        '[systems.device.licenses]\nmappings.Project = "Apache-2.0"\n'
        'corrections.legacy = "MIT"\n',
    )
    env_project.run(["bake", "system", "device"])
    report = json.loads((output / "licenses.json").read_bytes())
    packages = {p["name"]: p for p in report["packages"]}
    for name in ["app", "copy"]:
        assert packages[name]["notice"] == NOTICE
        main, vendor = packages[name]["paragraphs"]
        assert main["spdx"] == "GPL-2.0-or-later"
        assert "Contributors" in main["copyright"]
        assert vendor["files"] == "vendor/*"
        assert vendor["label"] == "Project or BSD-3-clause"
        assert vendor["spdx"] == "(Apache-2.0) OR BSD-3-Clause"
    assert packages["legacy"]["missing"] == ["Unknown"]
    assert packages["legacy"]["conclusion"] == "MIT"
    assert packages["changed"].get("notice") is None
    notices = (output / "notices.txt").read_text()
    assert notices.count("Shared text") == 1
    assert "Legacy notice" in notices
    assert "Missing copyright file" in notices
