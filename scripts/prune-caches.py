"""Delete a branch's superseded build caches so they do not evict current ones.

GitHub evicts the least recently used caches above 10 GB per repository. Each
dependency change on dev or main saves a new generation of several GB, and only
the newest one of each kind is worth restoring. Pass --dry-run to list without deleting.
"""

import json
import os
import re
import subprocess
import sys


REFS = ("refs/heads/dev", "refs/heads/main")
KINDS = ("sources-", "dev-deps-", "dev-app-", "sccache-")


def gh(*args):
    return subprocess.check_output(["gh", *args], text=True)


def superseded(caches, ref, runner):
    # Keys end in one or two content hashes; the rest names the kind of cache.
    newest = {}
    old = []
    for cache in sorted(caches, key=lambda item: item["createdAt"], reverse=True):
        family = re.sub(r"(-[0-9a-f]{40,64})+$", "", cache["key"])
        if cache["ref"] != ref or not family.startswith(KINDS):
            continue
        if f"-{runner}-" not in family + "-":
            continue
        if newest.setdefault(family, cache) is not cache:
            old.append(cache)
    return old


def main():
    dry_run = "--dry-run" in sys.argv
    ref = os.environ["GITHUB_REF"]
    if ref not in REFS:
        sys.exit(f"Unexpected ref {ref}")
    caches = json.loads(gh("cache", "list", "--ref", ref, "--limit", "1000",
                           "--json", "id,key,ref,createdAt,sizeInBytes"))
    old = superseded(caches, ref, os.environ["RUNNER_IMAGE"])
    for cache in old:
        print(f"{cache['sizeInBytes'] / 1e6:7.0f} MB  {cache['key']}")
        if not dry_run:
            gh("cache", "delete", str(cache["id"]))
    total = sum(cache["sizeInBytes"] for cache in old) / 1e9
    print(f"{'Would free' if dry_run else 'Freed'} {total:.2f} GB in {len(old)} caches")


if __name__ == "__main__":
    main()
