"""Verify release evidence against a miniature system with no network inputs."""

import hashlib
import json
import shutil
import subprocess
import tarfile
from pathlib import Path

import pytest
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


def test_component_evidence(env_project: BakeryBuilder) -> None:
    """Trace declarations through caching, notices, both SBOMs and sources."""
    project = env_project.project_dir
    output = setup_debian_device(
        project,
        """
[systems.device.components]
inputs = [{ rule = { node = "vendor", output = "metadata" } }]

[systems.device.outputs]
"copy.spdx.json" = { rule = { node = "target", output = "sbom.spdx.json" } }
"copy.notices" = { rule = { node = "target", output = "notices.txt" } }

[systems.device.rules.vendor]
uses = "vendor"

[systems.device.licenses]
[systems.device.sources]
exemptions.debian = { app = "fixture", copy = "fixture", legacy = "fixture", changed = "fixture" }
reviewed = [{kind = "declared", name = "firmware", version = "2", reason = "vendor binary"}]
""",
    )
    rule = project / "rules/vendor"
    rule.mkdir(parents=True)
    (rule / "rule.toml").write_text(
        """description = "Firmware"
[execution]
type = "run"
command = ["true"]
outputs.metadata = { kind = "directory", path = "components" }
[[execution.components]]
name = "firmware"
version = "2"
distribution = "image"
notice = "Redistribution permitted"
"""
    )
    recipe = project / "recipes/base"
    (recipe / "source").write_text("exact source")
    (recipe / "component.json").write_text(
        json.dumps(
            {
                "name": "custom",
                "version": "1",
                "sources": ["source"],
                "notices": ["notice"],
                "sbom": "upstream.json",
            }
        )
    )
    (recipe / "upstream.json").write_text(
        '{"spdxVersion":"SPDX-2.3","packages":['
        '{"name":"@vendor/embedded","versionInfo":"3"},'
        '{"name":"@vendor/embedded","versionInfo":"4"}]}'
    )
    (recipe / "second.cdx.json").write_text(
        '{"bomFormat":"CycloneDX","components":['
        '{"name":"shared","version":"1","type":"library","purl":"pkg:deb/debian/shared@1?distro=bookworm"},'
        '{"name":"second","version":"5","type":"library"}]}'
    )
    (recipe / "extra").write_text("Additional attribution")
    (recipe / "debian.cdx.json").write_text(
        '{"bomFormat":"CycloneDX","components":['
        '{"name":"shared","version":"1","type":"library","purl":"pkg:deb/debian/shared@1?distro=trixie"},'
        '{"name":"child","version":"5","type":"library"},'
        '{"name":"legacy","version":"1.0","type":"library"}]}'
    )
    with (recipe / "steps/00-run.sh").open("a") as script:
        script.write(
            """rugix-build component add --from "$RECIPE_DIR/component.json"
rugix-build component add vendor-copy --package copy --version 1.0 --image-only --sbom "$RECIPE_DIR/debian.cdx.json"
rugix-build component add vendor-copy --package legacy --version 1.0 --sbom "$RECIPE_DIR/second.cdx.json"
rugix-build component add upstream --package app --version 1.0 --license MIT --purl pkg:deb/debian/app@1.0 \
    --source "$RECIPE_DIR/source" --image-only
rugix-build component add custom --version 1 --image-only --notice "$RECIPE_DIR/extra"
"""
        )
    for _ in range(2):
        env_project.run(["bake", "system", "device"])
        inventory = json.loads((output / "components.json").read_bytes())
        names = [e["component"]["name"] for e in inventory["components"]]
        assert names.count("app") == 1
        assert names.count("shared") == 1
        child = next(
            e for e in inventory["components"] if e["component"]["name"] == "child"
        )
        assert child["sourceIds"] == [
            {"kind": "debian", "name": "copy", "version": "1.0"}
        ]
        second = next(
            e for e in inventory["components"] if e["component"]["name"] == "second"
        )
        assert second["sourceIds"] == [
            {"kind": "debian", "name": "legacy", "version": "1.0"}
        ]
        custom = next(
            e for e in inventory["components"] if e["component"]["name"] == "custom"
        )
        assert "Additional attribution" in custom["component"]["notice"]
        assert NOTICE in custom["component"]["notice"]
        assert {"firmware", "custom"} <= set(names)
        assert names.count("@vendor/embedded") == 2
        assert not any(name.startswith("/") for name in names)
        assert not any("ambiguous dependency" in c for c in inventory["conflicts"])
        for src, dst in [
            ("sbom.spdx.json", "copy.spdx.json"),
            ("notices.txt", "copy.notices"),
        ]:
            assert (output / src).read_bytes() == (output / dst).read_bytes()
        app = next(
            e for e in inventory["components"] if e["component"]["name"] == "app"
        )
        assert any(i["name"] == "upstream" for i in app["sourceIds"])
        for fmt, key in [("cdx", "components"), ("spdx", "packages")]:
            for artifact in ("sbom", "bundle"):
                sbom = json.loads((output / f"{artifact}.{fmt}.json").read_bytes())
                packages = {p["name"] for p in sbom[key]}
                assert ("firmware" in packages) == (artifact == "sbom")
                assert sum(p["name"] == "app" for p in sbom[key]) == int(
                    artifact == "sbom"
                )
                assert "legacy" in packages
                assert ("child" in packages) == (artifact == "sbom")
                assert {"custom", "@vendor/embedded"} <= packages
                if artifact == "sbom":
                    id_key = "SPDXID" if fmt == "spdx" else "bom-ref"
                    ids = {p["name"]: p[id_key] for p in sbom[key]}
                    for parent in ("copy", "legacy"):
                        if fmt == "spdx":
                            assert any(
                                r["spdxElementId"] == ids[parent]
                                and r["relatedSpdxElement"] == ids["shared"]
                                for r in sbom["relationships"]
                            )
                        else:
                            assert any(
                                r["ref"] == ids[parent]
                                and ids["shared"] in r["dependsOn"]
                                for r in sbom["dependencies"]
                            )
                    if fmt == "spdx":
                        assert any(
                            r["spdxElementId"] == ids["copy"]
                            and r["relatedSpdxElement"] == ids["legacy"]
                            for r in sbom["relationships"]
                        )
                    else:
                        assert any(
                            r["ref"] == ids["copy"] and ids["legacy"] in r["dependsOn"]
                            for r in sbom["dependencies"]
                        )
                if artifact == "sbom" and fmt == "spdx":
                    app = next(p for p in sbom[key] if p["name"] == "app")
                    assert app["licenseDeclared"] == "MIT"
        assert "Redistribution permitted" in (output / "notices.txt").read_text()
        with tarfile.open(output / "sources.tar") as archive:
            assert archive.getmember("./declared/upstream/1.0/source")
            source = archive.extractfile("./declared/custom/1/source")
            assert source and source.read() == b"exact source"
            manifest = archive.extractfile("./manifest.json")
            assert manifest and b"vendor binary" in manifest.read()


def test_retained_component_source(env_project: BakeryBuilder) -> None:
    """Archive the originally locked bytes on a frozen rebuild."""
    project = env_project.project_dir
    output = setup_debian_device(
        project,
        """
[systems.device.components]
[systems.device.sources]
exemptions.debian = { app = "fixture", copy = "fixture", legacy = "fixture", changed = "fixture" }
""",
    )
    with (project / "recipes/base/steps/00-run.sh").open("a") as script:
        script.write(
            """rugix-build lock file src --output /tmp/source -- cat "$RUGIX_PROJECT_DIR/payload"
rugix-build component add local --version 1 --source-input src
"""
        )
    for option in ("--lock", "--frozen"):
        (project / "payload").write_text(option)
        env_project.run(["bake", "system", "device", option])
        with tarfile.open(output / "sources.tar") as archive:
            source = archive.extractfile("./declared/local/1/src")
            assert source and source.read() == b"--lock"


def test_ctrl_registration(env_project: BakeryBuilder) -> None:
    """Resolve a series and register the tarball without contacting GitHub."""
    project = env_project.project_dir
    output = setup_debian_device(project, "[systems.device.components]\n")
    with (project / "recipes/base/steps/00-run.sh").open("a") as script:
        script.write(
            """mkdir -p usr/bin
cat >/tmp/curl <<'SH'
#!/bin/sh
if [ "$2" = "-o" ]; then
    echo test >/tmp/rugix-ctrl
    tar -C /tmp -cf "$3" rugix-ctrl
else
    echo '[{"tag_name":"v1.2.3","draft":false,"published_at":"2026-01-01"}]'
fi
SH
chmod +x /tmp/curl
PATH="/tmp:$PATH" RECIPE_PARAM_VERSION=v1 RECIPE_PARAM_USE_MUSL=true \\
    bash /usr/share/rugix/repositories/core/recipes/rugix-ctrl/steps/00-run.sh
"""
        )
    env_project.run(["bake", "system", "device"])
    inventory = json.loads((output / "components.json").read_bytes())
    components = {
        e["component"]["name"]: e["component"] for e in inventory["components"]
    }
    ctrl = components["rugix-ctrl"]
    assert ctrl["version"] == "1.2.3"
    assert ctrl["source-url"].endswith("/archive/refs/tags/v1.2.3.tar.gz")


def test_check_release(env_project: BakeryBuilder) -> None:
    """Check policy failure, exact review, stale review and offline tampering."""
    project = env_project.project_dir
    output = setup_debian_device(
        project,
        """
[systems.device.compliance]
enabled = true
policy.unowned-executable = "error"
[systems.device.sources]
exemptions.debian = { app = "fixture", copy = "fixture", legacy = "fixture", changed = "fixture" }
""",
    )
    shutil.copyfile(
        Path(__file__).parents[1] / "container/run-bakery", project / "run-bakery"
    )
    step = project / "recipes/base/steps/00-run.sh"
    with step.open("a") as script:
        script.write(
            """mkdir -p usr/bin var/lib/dpkg/info
echo 'payload' >'usr/bin/<executable>'
chmod +x 'usr/bin/<executable>'
echo 'modified' >usr/bin/app
ln -s usr/bin bin
chmod +x usr/bin/app
mkdir -p boot "$RUGIX_LAYER_DIR/roots/boot"
echo 'boot' >"$RUGIX_LAYER_DIR/roots/boot/start"
echo 'root' >boot/start
echo /bin/app >var/lib/dpkg/info/app.list
echo /boot/start >>var/lib/dpkg/info/app.list
echo 'd41d8cd98f00b204e9800998ecf8427e  bin/app' >var/lib/dpkg/info/app.md5sums
echo 'd41d8cd98f00b204e9800998ecf8427e  usr/bin/removed' >>var/lib/dpkg/info/app.md5sums
"""
        )
    bake = ["bake", "system", "device"]
    check = ["check-release", "build/device"]
    with pytest.raises(subprocess.CalledProcessError):
        env_project.run(bake)
    report = json.loads((output / "compliance.json").read_bytes())
    assert report["errors"] == 1
    findings = {f["code"]: f for f in report["findings"]}
    assert findings["modified-file"]["subject"] == "/usr/bin/app"
    assert findings["missing-file"]["subject"] == "/usr/bin/removed"
    assert findings["unowned-firmware"]["subject"] == "/boot/start"
    files = json.loads((output / "files.json").read_bytes())["files"]
    owners = {f["tree"]: f["owners"] for f in files if f["path"] == "/boot/start"}
    assert owners == {"rootfs": ["app"], "boot": []}
    assert "missing-sbom" not in findings
    assert "unexpected-sbom" not in findings
    assert "missing-notice" in findings
    assert "source-exemption" in findings
    html = (output / "compliance.html").read_text()
    assert "&lt;executable&gt;" in html and "<executable>" not in html
    with pytest.raises(subprocess.CalledProcessError):
        env_project.run(check)
    finding = findings["unowned-executable"]
    with (project / "rugix-bakery.toml").open("a") as config:
        config.write("\n[[systems.device.compliance.reviews]]\n")
        for field in ("code", "subject", "version", "evidence"):
            config.write(f"{field} = {json.dumps(finding[field])}\n")
        config.write('reason = "Approved test fixture"\n')
    env_project.run(bake)
    env_project.run(check)
    assert "Approved test fixture" in (output / "compliance.html").read_text()
    notices = output / "notices.txt"
    notices.write_text(notices.read_text().replace("Shared text", "tampered"))
    with pytest.raises(subprocess.CalledProcessError):
        env_project.run(check)
    # Even a newly computed outer digest cannot hide a missing shared license.
    manifest = output / "manifest.json"
    data = json.loads(manifest.read_bytes())
    data["outputs"]["notices.txt"] = hashlib.sha256(notices.read_bytes()).hexdigest()
    manifest.write_text(json.dumps(data))
    with pytest.raises(subprocess.CalledProcessError):
        env_project.run(check)
    step.write_text(step.read_text().replace("d41d8cd9", "aaaaaaaa"))
    env_project.run(bake)
    revised = json.loads((output / "compliance.json").read_bytes())
    changed = {f["code"]: f for f in revised["findings"]}
    for code in ("missing-file", "modified-file"):
        assert changed[code]["evidence"] != findings[code]["evidence"]
    # Move the same checksum to another installed architecture.
    status = project / "recipes/base/status"
    status.write_text(
        status.read_text()
        + "Package: app\nStatus: install ok installed\nArchitecture: armhf\nVersion: 1.0\n\n"
    )
    with step.open("a") as script:
        script.write("cd var/lib/dpkg/info\nmv app.md5sums app:amd64.md5sums\n")
    env_project.run(bake)
    amd64 = json.loads((output / "compliance.json").read_bytes())
    step.write_text(step.read_text().replace("app:amd64.md5sums", "app:armhf.md5sums"))
    env_project.run(bake)
    armhf = json.loads((output / "compliance.json").read_bytes())
    assert not any(f["code"] == "multiple-owners" for f in armhf["findings"])
    for code in ("missing-file", "modified-file"):
        assert next(
            f["evidence"] for f in amd64["findings"] if f["code"] == code
        ) != next(f["evidence"] for f in armhf["findings"] if f["code"] == code)
    step.write_text(step.read_text().replace("payload", "updated payload"))
    with pytest.raises(subprocess.CalledProcessError):
        env_project.run(bake)
    report = json.loads((output / "compliance.json").read_bytes())
    assert report["errors"] == 1
    assert any(f["code"] == "stale-review" for f in report["findings"])
