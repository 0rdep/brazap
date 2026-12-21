"""Append one platform to a GitHub release. The workflow serializes writers by tag."""

import hashlib
import json
import os
from pathlib import Path
import subprocess


PACKAGES = {
    "linux-x86_64": ("", ".deb", ".AppImage"),
    "windows-x86_64": (".exe", "-setup.exe"),
    "macos-aarch64": ("", ".app.zip", ".dmg"),
}


def gh(*args):
    return subprocess.check_output(["gh", *args], text=True).strip()


def digest(path):
    with path.open("rb") as stream:
        return "sha256:" + hashlib.file_digest(stream, "sha256").hexdigest()


def assets(tag):
    return {
        item["name"]: item["digest"]
        for item in json.loads(gh("release", "view", tag, "--json", "assets"))["assets"]
        if item["state"] == "uploaded"
    }


def checksums(platform, uploaded):
    lines = []
    for suffix in sorted(PACKAGES[platform]):
        name = f"brazap-{platform}{suffix}"
        algorithm, value = uploaded[name].split(":")
        if algorithm != "sha256" or len(value) != 64:
            raise ValueError(f"Missing SHA-256 for {name}")
        lines.append(f"{value}  {name}\n")
    return "".join(lines)


def publish():
    tag = os.environ["RELEASE_TAG"]
    repo = os.environ["GH_REPO"]
    sha = os.environ["GITHUB_SHA"]
    platform = os.environ["ASSET"].removeprefix("brazap-").removesuffix(".exe")
    folder = Path("release")
    packages = [folder / f"brazap-{platform}{suffix}" for suffix in PACKAGES[platform]]
    manifest = folder / f"checksums-{platform}.sha256"
    files = [*packages, folder / "LICENSE", folder / "THIRD_PARTY_NOTICES.md"]
    local = {path.name: digest(path) for path in files}
    manifest.write_text(checksums(platform, local))

    if os.environ["DEV_BUILD"] == "true":
        ref = f"refs/tags/{tag}"
        if not gh("api", f"repos/{repo}/git/matching-refs/tags/{tag}",
                  "--jq", f'.[] | select(.ref == "{ref}") | .ref'):
            gh("api", "--method", "POST", f"repos/{repo}/git/refs",
               "-f", f"ref={ref}", "-f", f"sha={sha}")
    # Resolve annotated stable tags as well as lightweight dev tags.
    if gh("api", f"repos/{repo}/commits/{tag}", "--jq", ".sha") != sha:
        raise RuntimeError(f"{tag} points at a different commit")

    preview = "-" in tag
    try:
        info = json.loads(gh("release", "view", tag, "--json", "isDraft,isPrerelease"))
    except subprocess.CalledProcessError:
        notes = Path(f"docs/releases/{tag}.md")
        flags = ["--notes-file", notes] if notes.exists() else ["--generate-notes"]
        if preview:
            flags.append("--prerelease")
        gh("release", "create", tag, "--verify-tag", "--draft", "--title", f"Brazap {tag}", *flags)
        info = {"isDraft": True, "isPrerelease": preview}
    if info["isPrerelease"] != preview:
        raise RuntimeError("Unexpected release channel")

    uploaded = assets(tag)
    if manifest.name not in uploaded:
        missing = []
        for path in files:
            if path.name not in uploaded:
                missing.append(path)
            elif uploaded[path.name] != local[path.name]:
                raise RuntimeError(f"Refusing to replace {path.name}")
        if missing:
            gh("release", "upload", tag, *missing)
            uploaded = assets(tag)
        if any(uploaded.get(name) != value for name, value in local.items()):
            raise RuntimeError("Uploaded packages failed digest verification")
        # This immutable file is the readiness signal for new clients.
        gh("release", "upload", tag, manifest)
        uploaded = assets(tag)

    # Rebuild from GitHub's digests, including on retries after interruption.
    # Only the compatibility index for older clients is mutable.
    combined = folder / "checksums.sha256"
    lines = []
    for key in sorted(PACKAGES):
        marker = f"checksums-{key}.sha256"
        if marker in uploaded:
            contents = checksums(key, uploaded)
            if uploaded[marker] != "sha256:" + hashlib.sha256(contents.encode()).hexdigest():
                raise RuntimeError(f"Invalid published manifest for {key}")
            lines.extend(contents.splitlines(keepends=True))
    if manifest.name not in uploaded:
        raise RuntimeError("Platform manifest was not uploaded")
    combined.write_text("".join(lines))
    if uploaded.get(combined.name) != digest(combined):
        gh("release", "upload", tag, combined, "--clobber")
        if assets(tag).get(combined.name) != digest(combined):
            raise RuntimeError("Checksum index was not uploaded")
    if info["isDraft"]:
        gh("release", "edit", tag, "--draft=false", "--latest=false" if preview else "--latest")
    print(f"Published {platform} for {tag}")


if __name__ == "__main__":
    publish()
