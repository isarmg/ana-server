#!/usr/bin/env python3
"""Build Vite and embed its verified output into the source-bound Server."""

import argparse
import hashlib
import os
from pathlib import Path
import re
import subprocess
import sys
import tomllib


ROOT = Path(__file__).resolve().parents[1]
PRODUCT = "ana-server"
TARGET = "x86_64-unknown-linux-gnu"
sys.dont_write_bytecode = True
sys.path[:0] = [str(ROOT / "scripts"), str(ROOT / "tools/install/scripts")]

import frontend_receipt
from ana_build_evidence import (
    parse_metadata, physical_directory, read_artifact, verify_embedding, write_receipt,
)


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


def build(metadata, revision):
    metadata = Path(metadata)
    with physical_directory(metadata) as directory:
        if os.listdir(directory):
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
    inventory_bytes = read_artifact(metadata / f"{PRODUCT}-web-assets.json")
    identity_bytes = read_artifact(metadata / f"{PRODUCT}-build-identity.json")
    frontend_bytes = read_artifact(metadata / "frontend.json")
    inventory = parse_metadata(inventory_bytes)
    identity = parse_metadata(identity_bytes)
    lifecycle = read_artifact(metadata / "contracts/install.json")
    lifecycle_hash = hashlib.sha256(lifecycle).hexdigest()
    inventory_hash = hashlib.sha256(inventory_bytes).hexdigest()
    version = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]["package"]["version"]
    expected_identity = {
        "format": "ana-server-build-v1", "product": PRODUCT, "version": version,
        "source_revision": revision, "target": TARGET, "web_assets_sha256": inventory_hash,
    }
    if identity != expected_identity:
        raise ValueError("compiled Web identity differs from the requested Server build")
    outputs = frontend_receipt.verified_outputs(distribution, parse_metadata(frontend_bytes), inventory)
    binary_hash = verify_embedding(
        binary, distribution, outputs, inventory_bytes, inventory_hash, lifecycle, lifecycle_hash,
    )
    verify_checkout(revision, environment)
    receipt = {
        "format": "ana-server-web-build-receipt-v1",
        "binary_sha256": binary_hash,
        "inventory_sha256": inventory_hash,
        "identity_sha256": hashlib.sha256(identity_bytes).hexdigest(),
        "frontend_sha256": hashlib.sha256(frontend_bytes).hexdigest(),
        "installation_sha256": lifecycle_hash,
        "inventory": inventory,
        "identity": identity,
    }
    write_receipt(binary.with_name(PRODUCT + ".web-build.json"), receipt)
    return binary


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--metadata", type=Path, required=True)
    parser.add_argument("--source-revision", required=True)
    args = parser.parse_args()
    print(build(args.metadata, args.source_revision))
