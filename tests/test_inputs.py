"""Input resolution, cache invalidation and reconstruction from a release."""

from __future__ import annotations

import hashlib
import json
import shutil
import subprocess
import tarfile
from pathlib import Path

import pytest
from rugix_testkit import BakeryBuilder


@pytest.fixture(autouse=True)
def production_launcher(env_project: BakeryBuilder) -> None:
    """Exercise the standalone launcher shipped with Bakery."""
    shutil.copyfile(
        Path(__file__).parents[1] / "container/run-bakery",
        env_project.project_dir / "run-bakery",
    )


def prepare(project: Path) -> None:
    """Consume values and files in both a recipe and a downstream rule."""
    (project / "layers/unfinished.toml").unlink()
    (project / "layers/base.toml").write_text('root = true\nrecipes = ["identity"]\n')
    recipe = project / "recipes/identity"
    (recipe / "steps").mkdir(parents=True)
    (recipe / "recipe.toml").write_text('description = "Product identity"\n')
    script = recipe / "steps/00-run.sh"
    script.write_text(
        """#!/bin/sh
set -eu
rugix-build lock generate product -- cat /proc/sys/kernel/random/uuid > "$RUGIX_ROOT_DIR/id"
"""
    )
    script.chmod(0o755)
    rule = project / "rules/package"
    rule.mkdir(parents=True)
    (rule / "rule.toml").write_text(
        """[inputs]
root = { kind = "directory" }
[execution]
type = "run"
command = ["sh", "/run/rugix/bakery/work/rule/build"]
outputs.binary = { kind = "file", path = "binary" }
"""
    )
    (rule / "build").write_text(
        """set -eu
version=$(rugix-build lock resolve version --request stable -- cat "$RUGIX_PROJECT_DIR/latest")
rugix-build lock file payload --request "$version" --output payload -- cat "$RUGIX_PROJECT_DIR/payload"
cat /run/rugix/bakery/work/inputs/root/id payload > /run/rugix/bakery/work/outputs/binary
"""
    )
    with (project / "rugix-bakery.toml").open("a") as config:
        config.write(
            """[systems.device]
architecture = "amd64"
layer = "base"
[systems.device.rules.app]
uses = "package"
inputs.root = { input = "rootfs" }
[systems.device.outputs]
binary = { rule = {node = "app", output = "binary"} }
"""
        )
    (project / "latest").write_text("1")
    (project / "payload").write_text("v1")


def reset_cache(project: Path, *, keep_blobs: bool = False) -> None:
    """Start fresh without deleting root-owned Docker cache entries."""
    cache = project / ".rugix"
    previous = cache.rename(project / (".old-cache" if keep_blobs else ".unused-cache"))
    if keep_blobs:
        shutil.copytree(previous / "inputs/blobs", cache / "inputs/blobs")


def track_project(project: Path) -> None:
    """Track only recipe and rule inputs, leaving simulated upstream files out."""
    subprocess.run(["git", "init"], cwd=project, check=True)
    subprocess.run(
        [
            "git",
            "add",
            "rugix-bakery.toml",
            "layers",
            "recipes",
            "vendor",
            "envs",
            *(["rules"] if (project / "rules").exists() else []),
        ],
        cwd=project,
        check=True,
    )


def test_input_updates(
    env_project: BakeryBuilder, capfd: pytest.CaptureFixture[str]
) -> None:
    """Updates invalidate consumers and preserve identities across failed builds."""
    project = env_project.project_dir
    prepare(project)
    for command in ["test", "run"]:
        with pytest.raises(subprocess.CalledProcessError):
            env_project.run([command, "device", "--frozen"])
        output_log = capfd.readouterr()
        assert "rugix-bakery.lock" in output_log.out + output_log.err
    bake = ["bake", "system", "device"]
    lock = project / "rugix-bakery.lock"
    output = project / "build/device/binary"
    (project / "latest").unlink()
    with pytest.raises(subprocess.CalledProcessError):
        env_project.run([*bake, "--lock"])
    assert "id/product" in json.loads(lock.read_bytes())["entries"]
    with pytest.raises(subprocess.CalledProcessError):
        env_project.run([*bake, "--frozen"])
    (project / "latest").write_text("1")
    env_project.run(bake)
    identity = output.read_bytes().splitlines()[0]
    (project / "latest").write_text("2")
    (project / "payload").write_text("v2")
    env_project.run([*bake, "--frozen"])
    assert output.read_bytes() == identity + b"\nv1"
    frozen = lock.read_bytes()
    env_project.run(bake)
    assert lock.read_bytes() != frozen
    assert output.read_bytes() == identity + b"\nv2"
    reset_cache(project)
    (project / "payload").write_text("unexpected")
    with pytest.raises(subprocess.CalledProcessError):
        env_project.run([*bake, "--frozen"])
    env_project.run(bake)
    assert output.read_bytes() == identity + b"\nunexpected"
    assert (
        json.loads(lock.read_bytes())["entries"]["id/product"]["value"].strip()
        == identity.decode()
    )


def test_refresh_shared_requests(env_project: BakeryBuilder) -> None:
    """Prune a superseded request only when its last system stops using it."""
    project = env_project.project_dir
    prepare(project)
    config = project / "rugix-bakery.toml"
    device = config.read_text().split("[systems.device]", 1)[1]
    with config.open("a") as file:
        file.write(
            "[systems.backup]" + device.replace("systems.device.", "systems.backup.")
        )

    def payload_requests() -> set[str]:
        entries = json.loads((project / "rugix-bakery.lock").read_bytes())["entries"]
        return {
            entry["request"] for key, entry in entries.items() if "/payload@" in key
        }

    env_project.run(["bake", "system", "device", "--lock"])
    env_project.run(["bake", "system", "backup"])
    (project / "latest").write_text("2")
    env_project.run(["bake", "system", "device"])
    assert payload_requests() == {"1", "2"}
    env_project.run(["bake", "system", "backup"])
    assert payload_requests() == {"2"}


def test_lock_variants(env_project: BakeryBuilder) -> None:
    """A failed refresh and an alternate parameter file must preserve the default lock."""
    project = env_project.project_dir
    prepare(project)
    recipe = project / "recipes/identity"
    with (recipe / "recipe.toml").open("a") as config:
        config.write('[parameters.flavour]\ndefault = "a"\n')
    with (recipe / "steps/00-run.sh").open("a") as script:
        script.write(
            'rugix-build lock resolve flavour --request "$RECIPE_PARAM_FLAVOUR" -- echo ok >/dev/null\n'
        )
    params = project / "other.toml"
    params.write_text('[identity]\nflavour = "b"\n')
    bake = ["bake", "system", "device"]
    variant = [*bake, "--param-file", params.name]
    env_project.run([*bake, "--lock"])
    env_project.run(variant)
    lock = project / "rugix-bakery.lock"
    successful = lock.read_bytes()
    params.write_text('[identity]\nflavour = "c"\n')
    (project / "latest").unlink()
    with pytest.raises(subprocess.CalledProcessError):
        env_project.run(variant)
    assert lock.read_bytes() == successful
    (project / "latest").write_text("1")
    env_project.run(variant)
    entries = json.loads(lock.read_bytes())["entries"]
    assert {v["request"] for k, v in entries.items() if "/flavour@" in k} == {"a", "c"}
    reset_cache(project, keep_blobs=True)
    env_project.run([*bake, "--frozen"])
    env_project.run([*variant, "--frozen"])

    # Lockfiles without target metadata can also cover multiple variants.
    original = json.loads(lock.read_bytes())
    del original["targets"]
    lock.write_text(json.dumps(original))
    env_project.run(bake)
    env_project.run([*variant, "--frozen"])


def test_record_inputs(env_project: BakeryBuilder) -> None:
    """Compare external inputs even when the previous file is still in the store."""
    project = env_project.project_dir
    prepare(project)
    script = project / "rules/package/build"
    script.write_text(
        """set -eu
printf '%s\\n' latest payload >> "$RUGIX_REBUILD_IF_CHANGED"
version=$(cat "$RUGIX_PROJECT_DIR/latest")
rugix-build record value version "$version"
rugix-build record file firmware "$RUGIX_PROJECT_DIR/payload" --request arm64
rugix-build lock file firmware --request arm64 --output restored -- false
cat restored > /run/rugix/bakery/work/outputs/binary
"""
    )
    payload = project / "payload"
    payload.write_bytes(b"\x00\xff")
    bake = ["bake", "system", "device"]
    env_project.run([*bake, "--lock"])
    lock = project / "rugix-bakery.lock"
    original = lock.read_bytes()
    entries = json.loads(original)["entries"]
    assert entries["rule/package/version"]["value"] == "1"
    firmware = next(v for k, v in entries.items() if "/firmware@" in k)
    assert firmware["sha256"] == hashlib.sha256(payload.read_bytes()).hexdigest()
    blob = project / ".rugix/inputs/blobs" / firmware["sha256"]
    assert blob.stat().st_uid == project.stat().st_uid
    assert blob.read_bytes() == payload.read_bytes()
    binary = project / "build/device/binary"
    assert binary.read_bytes() == payload.read_bytes()

    (project / "latest").write_text("2")
    with pytest.raises(subprocess.CalledProcessError):
        env_project.run([*bake, "--frozen"])
    (project / "latest").write_text("1")
    payload.write_bytes(b"\xff\x00")
    with pytest.raises(subprocess.CalledProcessError):
        env_project.run([*bake, "--frozen"])
    assert lock.read_bytes() == original
    (project / "latest").write_text("2")
    env_project.run(bake)
    assert (
        json.loads(lock.read_bytes())["entries"]["rule/package/version"]["value"] == "2"
    )
    assert binary.read_bytes() == payload.read_bytes()


@pytest.mark.extended
def test_reproduce_inputs(
    env_project: BakeryBuilder,
    capfd: pytest.CaptureFixture[str],
) -> None:
    """Rebuild and verify an archive without the original project or cache."""
    project = env_project.project_dir
    prepare(project)
    step = project / "recipes/identity/steps/00-run.sh"
    with step.open("a") as recipe:
        recipe.write(
            """setpriv --reuid=65534 --regid=65534 --clear-groups cat "$RUGIX_PROJECT_DIR/layers/base.toml" >/dev/null
python3 -c 'import socket; server = socket.socket(); server.bind(("127.0.0.1", 0)); server.listen(); socket.create_connection(server.getsockname()).close()'
"""
        )
    keys = project / "keys"
    keys.mkdir()
    (keys / "private").write_bytes(b"signing-key")
    rule = project / "rules/package/rule.toml"
    rule.write_text(
        'secrets = ["key"]\n'
        + rule.read_text()
        + 'outputs.files = { kind = "directory", path = "files" }\n'
    )
    script = rule.parent / "build"
    script.write_text(
        script.read_text()
        + """test -s /run/rugix/bakery/work/secrets/key/private
out=/run/rugix/bakery/work/outputs
mkdir -p "$out/files"
echo example > "$out/files/readme"
if test -e /run/rugix/bakery/work/secrets/key/alternate; then
    echo alternate >> "$out/binary"
fi
printf 'generated\\000data' > report
chmod 600 report
rugix-build record file report report
chmod 755 report
rugix-build record file executable report
rugix-build lock file report --output restored -- false
test "$(stat -c %a restored)" = 644
builder=$(rugix-build lock resolve builder -- printf 'example builder\\n\\n')
rugix-build record value builder "$builder"
"""
    )
    config = project / "rugix-bakery.toml"
    config.write_text(
        config.read_text().replace(
            'uses = "package"', 'uses = "package"\nsecrets.key = {path = "keys"}'
        )
        + 'files = { rule = {node = "app", output = "files"} }\n'
    )
    track_project(project)
    bake = ["bake", "system", "device"]
    env_project.run([*bake, "--lock"])
    (project / "latest").unlink()
    (project / "payload").unlink()
    env_project.run([*bake, "--frozen", "--archive-inputs"])
    output = project / "build/device"
    manifest = json.loads((output / "manifest.json").read_bytes())
    digest = hashlib.sha256(b"v1").hexdigest()
    with tarfile.open(output / "inputs.tar") as archive:
        blob = archive.getmember(f"blobs/{digest}")
        assert blob.size == 2
        report = manifest["inputs"]["rule/package/report"]
        assert (
            report["sha256"] == manifest["inputs"]["rule/package/executable"]["sha256"]
        )
        member = archive.getmember(f"blobs/{report['sha256']}")
        assert member.mode == 0o600
        recorded = archive.extractfile(member)
        assert recorded is not None
        assert recorded.read() == b"generated\x00data"
        assert manifest["inputs"]["rule/package/builder"]["value"] == "example builder"
        snapshot = archive.extractfile("project.tar")
        assert snapshot is not None
        assert b"signing-key" not in snapshot.read()
    assert manifest["secrets"] == ["keys"]
    assert (
        manifest["outputs"]["binary"]
        == hashlib.sha256((output / "binary").read_bytes()).hexdigest()
    )
    reset_cache(project)
    config.unlink()
    secrets = project / "secrets"
    secrets.mkdir()
    keys.rename(secrets / "keys")
    with pytest.raises(subprocess.CalledProcessError):
        env_project.run(["rebuild", "build/device/inputs.tar", "--secrets", "secrets"])
    log = capfd.readouterr()
    assert "already exists" in log.out + log.err
    assert (output / "inputs.tar").is_file()
    with pytest.raises(subprocess.CalledProcessError):
        env_project.run(
            [
                "rebuild",
                "build/device/inputs.tar",
                "--output",
                "/tmp/discarded",
                "--secrets",
                "secrets",
            ]
        )
    log = capfd.readouterr()
    assert "inside the project directory" in log.out + log.err
    output = (project / "build").rename(project / "original") / "device"
    replay = ["original/device/inputs.tar", "--secrets", "secrets"]
    with pytest.raises(subprocess.CalledProcessError):
        env_project.run(["reproduce", replay[0]])
    log = capfd.readouterr()
    assert "via --secrets" in log.out + log.err
    env_project.run(["reproduce", *replay])
    rebuilt = project / "build/device"
    assert not rebuilt.exists()
    env_project.run(["rebuild", *replay])
    assert (rebuilt / "binary").read_bytes() == (output / "binary").read_bytes()
    assert (rebuilt / "files/readme").read_text() == "example\n"
    actual = json.loads((rebuilt / "manifest.json").read_bytes())
    assert actual["inputs"] == manifest["inputs"]
    assert actual["outputs"] == manifest["outputs"]
    assert not (rebuilt / "inputs.tar").exists()
    with pytest.raises(subprocess.CalledProcessError):
        env_project.run(["rebuild", *replay, "--output", "build/device"])
    assert (output / "inputs.tar").is_file()

    # Supply a different secret to deliberately change the bytes of one artifact.
    (secrets / "keys/alternate").touch()
    with pytest.raises(subprocess.CalledProcessError):
        env_project.run(["reproduce", *replay])
    capfd.readouterr()
    alternate = project / "alternate build"
    env_project.run(["rebuild", *replay, "--output", alternate.name])
    log = capfd.readouterr()
    assert "rebuilt artifacts differ" in log.out + log.err
    binary = (alternate / "binary").read_bytes()
    assert binary.endswith(b"alternate\n")
    actual = json.loads((alternate / "manifest.json").read_bytes())
    assert actual["outputs"]["binary"] == hashlib.sha256(binary).hexdigest()

    with (output / "inputs.tar").open("r+b") as file:
        file.seek(blob.offset_data)
        file.write(b"v2")
    with pytest.raises(subprocess.CalledProcessError):
        env_project.run(["reproduce", *replay])
    with pytest.raises(subprocess.CalledProcessError):
        env_project.run(["rebuild", *replay, "--output=broken"])
    log = capfd.readouterr()
    assert "input digest mismatch" in log.out + log.err
    assert not (project / "broken").exists()


@pytest.mark.extended
def test_offline_debian(env_project: BakeryBuilder) -> None:
    """A fresh bootstrap needs even packages removed before layer publication."""
    project = env_project.project_dir
    (project / "layers/unfinished.toml").unlink()
    (project / "layers/base.toml").write_text(
        """root = true
recipes = ["core/debian-bootstrap", "customize", "make-reproducible"]
[parameters."core/debian-bootstrap"]
suite = "bookworm"
snapshot = "20240825T145253Z"
"""
    )
    shutil.copytree(
        Path(__file__).parent / "recipes/make-reproducible",
        project / "recipes/make-reproducible",
    )
    recipe = project / "recipes/customize"
    (recipe / "steps").mkdir(parents=True)
    (recipe / "recipe.toml").write_text('description = "Transient packages"\n')
    step = recipe / "steps/00-install.sh"
    step.write_text(
        """#!/bin/sh
set -eu
apt-get update
apt-get install -y hello
apt-get remove -y hello
apt-get clean
rugix-build lock generate product -- cat /proc/sys/kernel/random/uuid > /etc/product-id
echo bakery > /etc/hostname
rm -f /etc/resolv.conf
"""
    )
    step.chmod(0o755)
    with (project / "rugix-bakery.toml").open("a") as config:
        config.write(
            """[systems.device]
architecture = "amd64"
layer = "base"
[systems.device.rules.tar]
uses = "core/archive-tree"
inputs.tree = {input = "rootfs"}
[systems.device.outputs]
"rootfs.tar" = {rule = {node = "tar", output = "archive"}}
"""
        )
    track_project(project)
    env_project.run(["bake", "system", "device", "--archive-inputs"])
    output = project / "build/device"
    manifest = json.loads((output / "manifest.json").read_bytes())
    assert any(
        entry["kind"] == "apt" and "/hello_" in entry["request"] and "sha256" in entry
        for entry in manifest["inputs"].values()
    )
    with tarfile.open(output / "rootfs.tar") as root:
        assert "./usr/bin/hello" not in root.getnames()
    env_project.run(["reproduce", "build/device/inputs.tar"])


def test_lock_repository(env_project: BakeryBuilder) -> None:
    """A pinned dependency can be restored after its branch and checkout disappear."""
    project = env_project.project_dir
    prepare(project)
    vendor = project / "vendor"
    (vendor / ".gitattributes").write_text("rugix-repository.toml export-ignore\n")
    subprocess.run(["git", "init"], cwd=vendor, check=True)
    subprocess.run(["git", "add", "."], cwd=vendor, check=True)
    subprocess.run(
        [
            "git",
            "-c",
            "user.email=test@example.com",
            "-c",
            "user.name=Test",
            "commit",
            "-m",
            "Vendor",
        ],
        cwd=vendor,
        check=True,
    )
    # A bundle lets rootful Docker clone the fixture without trusting a host-owned checkout.
    bundle = project / "vendor.bundle"
    subprocess.run(["git", "bundle", "create", bundle, "--all"], cwd=vendor, check=True)
    config = project / "rugix-bakery.toml"
    config.write_text(
        config.read_text().replace('path = "vendor"', 'git = "/project/vendor.bundle"')
    )
    bake = ["bake", "system", "device"]
    env_project.run([*bake, "--lock"])
    shutil.rmtree(vendor)
    bundle.unlink()
    reset_cache(project, keep_blobs=True)
    env_project.run([*bake, "--frozen"])


@pytest.mark.extended
def test_locked_env(env_project: BakeryBuilder) -> None:
    """A Dockerfile with random build steps runs once and the OCI archive survives cache removal."""
    project = env_project.project_dir
    prepare(project)
    rule = project / "rules/package/rule.toml"
    rule.write_text(
        rule.read_text().replace("[execution]", '[execution]\nenv = "tools"')
    )
    step = rule.parent / "build"
    step.write_text(
        step.read_text() + "cat /build-token >> /run/rugix/bakery/work/outputs/binary\n"
    )
    bake = ["bake", "system", "device"]
    context = project / "envs/tools"
    context.chmod(0o750)
    (context / "ignored.txt").unlink()
    (context / "included.txt").chmod(0o664)
    track_project(project)
    (context / "ignored.txt").write_text("only on the developer machine")
    env_project.run([*bake, "--lock"])
    output = project / "build/device/binary"
    before = output.read_bytes()
    reset_cache(project, keep_blobs=True)
    env_project.run([*bake, "--frozen", "--archive-inputs"])
    assert output.read_bytes() == before
    reset_cache(project)
    archive = project / "build/device/inputs.tar"
    (context / "ignored.txt").unlink()
    (context / "included.txt").chmod(0o644)
    context.chmod(0o755)
    store = project / ".rugix/inputs"
    store.mkdir(parents=True)
    subprocess.run(
        ["tar", "-xf", archive, "-C", store, "--wildcards", "blobs/*"], check=True
    )
    env_project.run([*bake, "--frozen", "--output", "build/seeded"])
    assert (project / "build/seeded/binary").read_bytes() == before
    env_project.run(["reproduce", "build/device/inputs.tar"])
