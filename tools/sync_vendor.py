#!/usr/bin/env python3
"""Refresh or verify the shared Cargo source for the four Ana Server lockfiles."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import tomllib


ROOT = Path(__file__).resolve().parents[1]
MANIFESTS = (
    "Cargo.toml",
    "tools/install/Cargo.toml",
    "tools/web-build/Cargo.toml",
    "web/xcss-web/Cargo.toml",
)
CRATES_IO = "registry+https://github.com/rust-lang/crates.io-index"
SHA256 = re.compile(r"[0-9a-f]{64}")
CATALOG = ".cargo-checksum.json"
LICENSE_RECEIPT = Path("third-party/cargo-licenses/LICENSE-RECEIPT.json")

# These exact upstream versions ship development payloads outside the library
# build. Keep the related manifests, notices, source and any fixtures included
# from src/ (such as icu_segmenter's test_text_*.json).
OMIT = {
    "icu_segmenter-2.3.0": (
        "tests/testdata/LineBreakRandomTest.txt",
        "tests/testdata/LineBreakRandomTest_15.1.txt",
        "tests/testdata/LineBreakTest.txt",
        "tests/testdata/LineBreakTest_15.1.txt",
        "tests/testdata/WordBreakRandomTest.txt",
    ),
    "lightningcss-1.0.0-alpha.71": ("website/metal.jpeg",),
    "sqlx-0.9.1": (
        "tests/docker-compose.yml",
        "tests/mssql/Dockerfile",
        "tests/mssql/mssql-2017.dockerfile",
        "tests/mysql/Dockerfile",
        "tests/postgres/Dockerfile",
    ),
    "tracing-0.1.44": ("test-macros/tests",),
}


def locked_packages():
    packages = {}
    for manifest in MANIFESTS:
        lock = (ROOT / manifest).with_name("Cargo.lock")
        for package in tomllib.loads(lock.read_text(encoding="utf-8"))["package"]:
            source = package.get("source")
            if source is None:
                continue
            checksum = package.get("checksum", "")
            if source != CRATES_IO or not SHA256.fullmatch(checksum):
                raise ValueError(f"unsupported Cargo source identity in {lock.relative_to(ROOT)}")
            identity = package["name"], package["version"]
            if packages.setdefault(identity, checksum) != checksum:
                raise ValueError(f"Cargo lockfiles disagree about the archive for {identity}")
    return packages


def digest(path):
    with path.open("rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest()


def file_checksums(directory):
    for path in sorted(directory.rglob("*")):
        if path.is_symlink():
            raise ValueError(f"vendored files cannot contain symbolic links: {path}")
        if path.is_file() and path != directory / CATALOG:
            yield path.relative_to(directory).as_posix(), digest(path)
        elif not (path.is_file() or path.is_dir()):
            raise ValueError(f"vendored files must be regular files or directories: {path}")


def read_catalog(directory):
    path = directory / CATALOG
    if path.is_symlink() or not path.is_file():
        raise ValueError(f"missing regular Cargo checksum catalog in {directory}")
    catalog = json.loads(path.read_text(encoding="utf-8"))
    if not isinstance(catalog, dict) or set(catalog) - {"package", "files", "$comment"}:
        raise ValueError(f"invalid Cargo checksum catalog in {directory}")
    if not isinstance(catalog.get("package"), str) or not isinstance(catalog.get("files"), dict):
        raise ValueError(f"invalid Cargo checksum catalog in {directory}")
    return catalog


def prune(vendor):
    for directory, exclusions in OMIT.items():
        package = vendor / directory
        if not package.is_dir():
            continue
        catalog = read_catalog(package)
        for exclusion in exclusions:
            removed = [name for name in catalog["files"]
                       if name == exclusion or name.startswith(exclusion + "/")]
            if not removed:
                raise ValueError(f"reviewed exclusion disappeared from {directory}: {exclusion}")
            path = package / exclusion
            if path.is_dir():
                shutil.rmtree(path)
            else:
                path.unlink()
            for name in removed:
                del catalog["files"][name]
        (package / CATALOG).write_text(
            json.dumps(catalog, separators=(",", ":"), sort_keys=True) + "\n", encoding="utf-8"
        )


def inventory(vendor, packages):
    expected = {f"{name}-{version}" for name, version in packages}
    if vendor.is_symlink() or not vendor.is_dir() or {item.name for item in vendor.iterdir()} != expected:
        raise ValueError("vendored directory entries differ from the union of the Cargo lockfiles")
    records = ["# Locked registry packages for Cargo.toml and the three nested workspaces."]
    seals = []
    for (name, version), checksum in sorted(packages.items()):
        directory = vendor / f"{name}-{version}"
        if directory.is_symlink() or not directory.is_dir():
            raise ValueError(f"missing regular vendored package directory: {directory}")
        for omitted in OMIT.get(directory.name, ()):
            path = directory / omitted
            if path.exists() or path.is_symlink():
                raise ValueError(f"vendored package still contains reviewed omission: {directory.name}/{omitted}")
        catalog = read_catalog(directory)
        if catalog["package"] != checksum:
            raise ValueError(f"archive checksum differs from the lockfiles: {directory.name}")
        actual = dict(file_checksums(directory))
        if catalog["files"] != actual:
            files = catalog["files"]
            differences = sorted(key for key in actual.keys() | files.keys() if actual.get(key) != files.get(key))
            raise ValueError(f"vendored file checksum differs: {directory.name}/{differences[0]}")
        manifest = tomllib.loads((directory / "Cargo.toml").read_text(encoding="utf-8"))["package"]
        if (manifest["name"], manifest["version"]) != (name, version):
            raise ValueError(f"vendored Cargo manifest identity differs: {directory.name}")
        license_ = manifest.get("license") or manifest.get("license-file")
        if not license_:
            raise ValueError(f"vendored Cargo license is missing: {directory.name}")
        records.append("\n[[package]]")
        for field, value in (("name", name), ("version", version), ("license", license_), ("sha256", checksum)):
            records.append(f"{field} = {json.dumps(value, ensure_ascii=False)}")
        seals.append(f"{digest(directory / CATALOG)}  vendor/{directory.name}/{CATALOG}")
    seals.append(f"{digest(ROOT / LICENSE_RECEIPT)}  {LICENSE_RECEIPT.as_posix()}")
    return {
        "VENDOR.toml": "\n".join(records) + "\n",
        "VENDOR.sha256": "\n".join(sorted(seals, key=lambda line: line.split("  ", 1)[1])) + "\n",
    }


def check_license_receipt(packages):
    path = ROOT / LICENSE_RECEIPT
    supplemental = path.parent
    receipt = json.loads(path.read_text(encoding="utf-8"))
    if receipt["format_version"] != 1:
        raise ValueError("unsupported supplemental Cargo license receipt")
    seen = set()
    for record in receipt["packages"]:
        identity = record["name"], record["version"]
        if identity in seen or packages.get(identity) != record["archive_sha256"]:
            raise ValueError(f"supplemental license archive differs from the lockfiles: {identity}")
        seen.add(identity)
        package = ROOT / "vendor" / f"{identity[0]}-{identity[1]}"
        declaration = tomllib.loads((package / "Cargo.toml").read_text(encoding="utf-8"))["package"]
        if record["license"] != (declaration.get("license") or declaration.get("license-file")):
            raise ValueError(f"supplemental license contradicts the publisher declaration: {identity}")
        references = [record["declaration"], record["vcs"], *record["texts"]]
        for reference in references:
            path = ROOT / reference["path"]
            if (not (path.is_relative_to(package) or path.is_relative_to(supplemental / "texts"))
                    or path.resolve(strict=True) != path
                    or not path.is_file()
                    or digest(path) != reference["sha256"]):
                raise ValueError(f"supplemental license file differs from its receipt: {reference['path']}")


def refresh():
    with tempfile.TemporaryDirectory(prefix=".cargo-vendor-", dir=ROOT) as temporary:
        stage = Path(temporary)
        vendor = stage / "vendor"
        command = ["cargo", "vendor", "--locked", "--versioned-dirs"]
        for manifest in MANIFESTS[1:]:
            command.extend(["--sync", manifest])
        command.append(str(vendor))
        subprocess.run(
            command, cwd=ROOT, env=dict(os.environ, CARGO_NET_OFFLINE="false"),
            stdout=subprocess.DEVNULL, check=True,
        )
        prune(vendor)
        outputs = inventory(vendor, locked_packages())
        for name, content in outputs.items():
            (stage / name).write_text(content, encoding="utf-8")
        replace_vendor(stage, ("vendor", *outputs))


def replace_vendor(stage, names):
    previous = stage / "previous"
    previous.mkdir()
    backups = []
    promoted = []
    try:
        for name in names:
            current = ROOT / name
            if current.is_symlink():
                raise ValueError(f"refusing to replace a symbolic link: {name}")
            if current.exists():
                current.rename(previous / name)
                backups.append(name)
            (stage / name).rename(current)
            promoted.append(name)
    except BaseException:
        for name in reversed(promoted):
            (ROOT / name).rename(stage / name)
        for name in reversed(backups):
            (previous / name).rename(ROOT / name)
        raise


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="verify without contacting a registry")
    args = parser.parse_args()
    try:
        if args.check:
            packages = locked_packages()
            for name, content in inventory(ROOT / "vendor", packages).items():
                if (ROOT / name).read_text(encoding="utf-8") != content:
                    raise ValueError(f"{name} differs from the verified vendored source")
            check_license_receipt(packages)
        else:
            refresh()
    except (KeyError, OSError, TypeError, ValueError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"Cargo vendor verification failed: {error}\n")
    print("Cargo vendor inventories and source bytes verified")


if __name__ == "__main__":
    main()
