#!/usr/bin/env python3
"""Build the runtime and assemble a checksummed package with the repository-owned installer."""
from __future__ import annotations
import hashlib
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import tomllib

PRODUCT = "ana-server"
TARGET = "x86_64-unknown-linux-gnu"
SOURCE = Path(__file__).resolve().parents[1]

def run(args:list[str],*,cwd:Path=SOURCE,env:dict[str,str]|None=None)->str:
    if env is None:
        env = build_environment()
    result=subprocess.run(args,cwd=cwd,env=env,stdin=subprocess.DEVNULL,check=True,stdout=subprocess.PIPE,text=True)
    return result.stdout.strip()

def build_environment()->dict[str,str]:
    secret_markers = ("TOKEN", "PASSWORD", "SECRET", "SIGNING", "PRIVATE_KEY")
    environment = {name: value for name, value in os.environ.items()
                   if not any(marker in name.upper() for marker in secret_markers)}
    environment["GIT_NO_REPLACE_OBJECTS"]="1"
    environment["PYTHONDONTWRITEBYTECODE"]="1"
    return environment

def verify_source_checkout(source:Path,revision:str)->None:
    if (run(["git","rev-parse","HEAD"],cwd=source)!=revision
            or run(["git","status","--porcelain=v1","--untracked-files=all"],cwd=source)):
        raise ValueError("source changed during package construction")

def release_version(source: Path, revision: str, release_tag: str | None) -> str:
    version = tomllib.loads((source / "Cargo.toml").read_text())["workspace"]["package"]["version"]
    tag = f"v{version}"
    if re.fullmatch(r"v[0-9]+\.[0-9]+\.[0-9]+", tag) is None or (release_tag is not None and release_tag != tag):
        raise ValueError("release tag must match the server Cargo version")
    if (run(["git", "cat-file", "-t", f"refs/tags/{tag}"], cwd=source) != "tag"
            or run(["git", "rev-parse", f"refs/tags/{tag}^{{commit}}"], cwd=source) != revision):
        raise ValueError("official packages require the current annotated version tag at HEAD")
    return version

def private_source_checkout(destination:Path,revision:str)->Path:
    if re.fullmatch(r"[0-9a-f]{40}",revision) is None:
        raise ValueError("private build requires the exact current source revision")
    verify_source_checkout(SOURCE,revision)
    entries=run(["git","ls-tree","-r","--full-tree",revision],cwd=SOURCE).splitlines()
    if not entries or len(entries)>200000:
        raise ValueError("immutable product source entry count exceeds its bound")
    for entry in entries:
        mode,kind,_=entry.split("\t",1)[0].split()
        if mode not in ("100644","100755") or kind!="blob":
            raise ValueError("immutable product source contains unsupported paths or links")
    destination.mkdir()
    run(["git","init","--quiet"],cwd=destination)
    # Git transport writes an independent checkout, without cloning hardlinks.
    run(["git","fetch","--quiet","--no-tags","--depth=1",str(SOURCE),revision],cwd=destination)
    run(["git","checkout","--quiet","--detach","FETCH_HEAD"],cwd=destination)
    verify_source_checkout(destination,revision)
    return destination

def publish_package(delivery: Path, archive: Path, checksum: Path) -> None:
    checksum_contents = (delivery / "SHA256SUMS").read_text(encoding="ascii")
    expected = re.fullmatch(r"([0-9a-f]{64})  " + re.escape(archive.name) + r"\n", checksum_contents)
    if expected is None:
        raise ValueError("package checksum does not describe the staged release")

    digest = hashlib.sha256()
    created_archive = False
    created_checksum = False
    try:
        with (delivery / archive.name).open("rb") as source, archive.open("xb") as destination:
            created_archive = True
            while chunk := source.read(1024 * 1024):
                digest.update(chunk)
                destination.write(chunk)
            if digest.hexdigest() != expected[1]:
                raise ValueError("staged release bytes do not match the package checksum")
            destination.flush()
            os.fsync(destination.fileno())
        with checksum.open("x") as destination:
            created_checksum = True
            destination.write(checksum_contents)
            destination.flush()
            os.fsync(destination.fileno())
    except BaseException:
        if created_archive:
            archive.unlink(missing_ok=True)
        if created_checksum:
            checksum.unlink(missing_ok=True)
        raise

def main()->None:
    if len(sys.argv) not in (2, 3):
        raise SystemExit(f"usage: {Path(__file__).name} /absolute/output-directory [RELEASE_TAG]")
    output=Path(sys.argv[1])
    if not output.is_absolute() or not output.is_dir() or output.resolve()!=output or output==SOURCE or SOURCE in output.parents:
        raise ValueError("output must be an existing absolute directory outside the source repository")
    revision=run(["git","rev-parse","HEAD"])
    version=release_version(SOURCE, revision, sys.argv[2] if len(sys.argv)==3 else None)
    name=f"{PRODUCT}-{version}-linux-x86_64"
    archive=output/f"{name}.tar.gz"
    checksum=output/f"{name}.tar.gz.sha256"
    if archive.exists() or archive.is_symlink() or checksum.exists() or checksum.is_symlink():
        raise ValueError("refusing to overwrite any release output")
    with tempfile.TemporaryDirectory(prefix=f"{PRODUCT}-package-") as temporary:
        work=Path(temporary)
        source=private_source_checkout(work/"source",revision)
        installer=source/"tools/install"
        metadata=work/"metadata"
        metadata.mkdir(mode=0o700)
        target=Path(os.environ.get("CARGO_TARGET_DIR",SOURCE/"target"))
        if not target.is_absolute():
            raise ValueError("CARGO_TARGET_DIR must be absolute")
        env=build_environment()
        env.update({
            "CARGO_TARGET_DIR":str(target),
            "ANA_SERVER_BUILD_METADATA_DIR":str(metadata),
            "ANA_SERVER_BUILD_TOOLS_DIR":str(installer),
            "ANA_SERVER_FRONTEND_METADATA_FILE":str(metadata/"frontend.json"),
        })
        run(["cargo","+1.99.0","run","--quiet","--locked","--manifest-path",
             str(source/"tools/web-build/Cargo.toml"),"--","server","--product-root",str(source),
             "--config","ana-server-web-build.json","--mode","release","--source-revision",revision],
            cwd=source,env=env)
        delivery=work/"delivery"
        run([sys.executable,"-I","-B",str(installer/"scripts/package-installed-candidate.py"),str(source),
             str(target/TARGET/"release"/PRODUCT),str(metadata),str(delivery)],cwd=source,env=env)
        verify_source_checkout(SOURCE,revision)
        publish_package(delivery, archive, checksum)
    print(archive)
    print(checksum)

if __name__=="__main__":main()
