"""Manage the dev workflow's two Cargo caches on disposable Actions runners."""

import hashlib
import json
from pathlib import Path
import re
import shutil
import sys


def dependency_key():
    # A release bump alone does not invalidate the dependency cache.
    manifest = Path("Cargo.toml").read_text(encoding="utf-8")
    lock = Path("Cargo.lock").read_text(encoding="utf-8")
    inputs = re.sub(r'^version = ".*"$', '', manifest, count=1, flags=re.M)
    inputs += re.sub(r'(?<=name = "brazap"\n)version = ".*"', '', lock)
    print("deps=" + hashlib.sha256(inputs.encode()).hexdigest())


def prepare(target):
    # Keep only artifacts Cargo actually selected, including fresh crates.
    # Old hashes can otherwise double the size of target after a lockfile change.
    active = set()
    compiled = 0
    for line in sys.stdin:
        message = json.loads(line)
        if message["reason"] == "compiler-artifact":
            active.update(Path(name) for name in message["filenames"])
            compiled += not message["fresh"]
    if not active:
        sys.exit("No Cargo artifacts")
    print(f"Compiled {compiled} targets, {len(active)} active files")
    release = Path("target", target, "release")
    for folder in (Path("target/release/deps"), release / "deps"):
        for path in folder.iterdir():
            if path.suffix in (".rlib", ".rmeta", ".dll", ".so", ".dylib") and path.absolute() not in active:
                path.unlink()
    # A version bump can leave another pair of large lib/bin graphs behind.
    # Only drop old sessions when rustc emitted both new graphs this run.
    incremental = release / "incremental"
    started = Path("cargo-build.start").stat().st_mtime_ns
    graphs = list(incremental.glob("brazap-*/s-*/dep-graph.bin"))
    rebuilt = [g for g in graphs if g.stat().st_mtime_ns >= started]
    if len({g.parent.parent for g in rebuilt}) == 2:
        for graph in graphs:
            if graph not in rebuilt:
                shutil.rmtree(graph.parent)
        print(f"Removed {len(graphs) - len(rebuilt)} stale incremental sessions")
    incremental.rename("dev-incremental")


if sys.argv[1] == "key":
    dependency_key()
else:
    prepare(sys.argv[1])
