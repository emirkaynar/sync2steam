"""Check the workspace release contract before any artifact can be published."""

import argparse
import json
import re
import subprocess
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
VERSION = re.compile(r"(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){2}")


def check_workspace(version, packages):
    if not VERSION.fullmatch(version) or max(map(int, version.split("."))) > 65535:
        raise ValueError(f"Expected a Windows-compatible MAJOR.MINOR.PATCH, got {version}")
    for package in packages:
        if package["version"] != version:
            raise ValueError(f"{package['name']} must match workspace version {version}")


def release_notes(version, changelog):
    sections = re.split(r"^## (.+)$", changelog, flags=re.MULTILINE)
    if sections[1:2] != [version] or sections[1::2].count(version) != 1 or not sections[2].strip():
        raise ValueError(f"Expected a single nonempty leading changelog entry for {version}")
    return sections[2].strip() + "\n"


def git(*args):
    return subprocess.check_output(["git", *args], cwd=ROOT, text=True).strip()


def check_tag(version, tag):
    if tag != f"v{version}":
        raise ValueError(f"Expected tag v{version}, got {tag}")
    ref = f"refs/tags/{tag}"
    if git("cat-file", "-t", ref) != "tag" or git("rev-parse", ref + "^{commit}") != git("rev-parse", "HEAD"):
        raise ValueError("Release requires an annotated tag on this commit")
    if git("merge-base", "HEAD", "refs/remotes/origin/master") != git("rev-parse", "HEAD"):
        raise ValueError("Release commit is outside master")
    current = tuple(map(int, version.split(".")))
    for previous in git("tag", "--list", "v*").splitlines():
        if previous != tag and VERSION.fullmatch(previous[1:]):
            if tuple(map(int, previous[1:].split("."))) >= current:
                raise ValueError(f"Release must be newer than {previous}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--tag")
    parser.add_argument("--notes", type=Path)
    args = parser.parse_args()
    version = tomllib.loads((ROOT / "Cargo.toml").read_text("utf-8"))["workspace"]["package"]["version"]
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--no-deps", "--format-version", "1", "--locked", "--offline"],
        cwd=ROOT,
    ))
    check_workspace(version, metadata["packages"])
    notes = release_notes(version, (ROOT / "CHANGELOG.md").read_text("utf-8"))
    if args.tag is not None:
        check_tag(version, args.tag)
    if args.notes:
        args.notes.write_text(notes, encoding="utf-8")
    print(version)


if __name__ == "__main__":
    main()
