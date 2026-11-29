#!/usr/bin/env python3
"""Build Vite and embed its verified output into the source-bound Server."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import stat
import subprocess
import sys
import tempfile
import tomllib


ROOT = Path(__file__).resolve().parents[1]
PRODUCT = "ana-server"
TARGET = "x86_64-unknown-linux-gnu"
sys.dont_write_bytecode = True
sys.path.insert(0, str(ROOT / "tools/install/scripts"))

import frontend_receipt
import package
from release_sbom import identity as file_identity


def verify_checkout(revision, environment):
    def git(*arguments):
        return subprocess.check_output(
            ["git", *arguments], cwd=ROOT, env=environment, text=True
        ).strip()

    if (not re.fullmatch(r"[0-9a-f]{40}", revision)
            or Path(git("rev-parse", "--show-toplevel")) != ROOT
            or git("rev-parse", "HEAD") != revision
            or git("status", "--porcelain=v1", "--untracked-files=all")):
        raise ValueError("Server release build requires the exact clean source revision")


def read_binary(path):
    with os.fdopen(os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK), "rb") as stream:
        before = os.fstat(stream.fileno())
        if not stat.S_ISREG(before.st_mode) or before.st_size > package.MAX_FILE_BYTES:
            raise ValueError("Server compiler output is not a bounded regular executable")
        value = stream.read(package.MAX_FILE_BYTES + 1)
        expected = file_identity(before)
        if (len(value) != before.st_size or file_identity(os.fstat(stream.fileno())) != expected
                or file_identity(path.lstat()) != expected):
            raise ValueError("Server compiler output changed during verification")
    return value


def build(metadata, revision):
    metadata = package.private_chain(metadata)
    if any(metadata.iterdir()):
        raise ValueError("Server build metadata directory must be empty")
    environment = {name: value for name, value in os.environ.items()
                   if not any(marker in name.upper() for marker in
                              ("TOKEN", "PASSWORD", "SECRET", "SIGNING", "PRIVATE_KEY"))}
    target = Path(environment.get("CARGO_TARGET_DIR", ROOT / "target"))
    if not target.is_absolute() or ".." in target.parts:
        raise ValueError("CARGO_TARGET_DIR must be an absolute physical path")
    distribution = ROOT / "web/dist"
    environment.update(
        GIT_NO_REPLACE_OBJECTS="1",
        PYTHONDONTWRITEBYTECODE="1",
        ANA_SERVER_WEB_DIST=str(distribution),
        ANA_SERVER_SOURCE_REVISION=revision,
        ANA_SERVER_BUILD_SOURCE_REVISION=revision,
        ANA_SERVER_BUILD_METADATA_DIR=str(metadata),
        ANA_SERVER_BUILD_RECEIPT_DIR=str(metadata),
        ANA_SERVER_FRONTEND_METADATA_FILE=str(metadata / "frontend.json"),
    )
    verify_checkout(revision, environment)
    node_version = subprocess.check_output(["node", "--version"], cwd=ROOT, env=environment, text=True).strip()
    if node_version != "v" + (ROOT / ".node-version").read_text().strip():
        raise ValueError("Vite requires the exact Node version in .node-version")
    rust = tomllib.loads((ROOT / "rust-toolchain.toml").read_text())["toolchain"]["channel"]
    def run(*arguments):
        subprocess.run(arguments, cwd=ROOT, env=environment, stdin=subprocess.DEVNULL, check=True)

    run("npm", "ci", "--prefix", "web", "--ignore-scripts", "--no-audit", "--no-fund")
    run("npm", "run", "--prefix", "web", "build")
    run("cargo", f"+{rust}", "build", "--release", "--locked", "--package", PRODUCT,
        "--bin", PRODUCT, "--target", TARGET, "--target-dir", str(target))
    binary = target / TARGET / "release" / PRODUCT
    package.private_chain(binary.parent)
    inventory_bytes = package.bytes_regular(metadata / f"{PRODUCT}-web-assets.json", 16 * 1024 * 1024)
    identity_bytes = package.bytes_regular(metadata / f"{PRODUCT}-build-identity.json", 16 * 1024 * 1024)
    frontend_bytes = package.bytes_regular(metadata / "frontend.json", 16 * 1024 * 1024)
    inventory = package.loads(inventory_bytes)
    identity = package.loads(identity_bytes)
    inventory_hash = hashlib.sha256(inventory_bytes).hexdigest()
    version = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]["package"]["version"]
    expected_identity = {
        "format": "ana-server-build-v1", "product": PRODUCT, "version": version,
        "source_revision": revision, "target": TARGET, "web_assets_sha256": inventory_hash,
    }
    if identity != expected_identity:
        raise ValueError("compiled Web identity differs from the requested Server build")
    outputs = frontend_receipt.verified_outputs(distribution, package.loads(frontend_bytes), inventory)
    executable = read_binary(binary)
    if inventory_bytes not in executable or inventory_hash.encode("ascii") not in executable:
        raise ValueError("Server executable omitted its compiled Web inventory")
    for path, expected in outputs.items():
        contents = package.bytes_regular(distribution / path, package.MAX_FILE_BYTES)
        if hashlib.sha256(contents).hexdigest() != expected or contents not in executable:
            raise ValueError(f"Server executable omitted exact Web bytes: {path}")
    verify_checkout(revision, environment)
    receipt = {
        "format": "ana-server-web-build-receipt-v1",
        "binary_sha256": hashlib.sha256(executable).hexdigest(),
        "inventory_sha256": inventory_hash,
        "identity_sha256": hashlib.sha256(identity_bytes).hexdigest(),
        "frontend_sha256": hashlib.sha256(frontend_bytes).hexdigest(),
        "inventory": inventory,
        "identity": identity,
    }
    destination = binary.with_name(PRODUCT + ".web-build.json")
    with tempfile.NamedTemporaryFile(dir=binary.parent, delete=False) as temporary:
        path = Path(temporary.name)
        try:
            temporary.write(json.dumps(receipt, separators=(",", ":")).encode())
            temporary.flush()
            os.fsync(temporary.fileno())
            path.replace(destination)
        finally:
            path.unlink(missing_ok=True)
    return binary


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--metadata", type=Path, required=True)
    parser.add_argument("--source-revision", required=True)
    args = parser.parse_args()
    print(build(args.metadata, args.source_revision))
