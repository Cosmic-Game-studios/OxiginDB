"""Assemble and publish one signed release on the trusted main workflow.

No executable from the build job is run here. The only step with access to
the signing key signs the small canonical manifest using Node's Ed25519 API.
"""
import base64
import hashlib
import io
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time
import zipfile


REPO = "Cosmic-Game-studios/OxiginDB"
BRANCH = "security-feed"
FEED = "windows-x64.json"
BASE = "v0.7.0-pre-preview"
FILES = ["oxigindb.exe", "OxiginWeb.exe", "OxiginStudio.exe", "OxiginPG.exe",
         "OxiginMCP.exe", "OxiginBridge.exe", "OxiginReplica.exe", "Benchmark.exe",
         "OxiginUpdate.exe"]
BINARY = "OxiginDB-Windows-x64.update"
INDEX = "oxigin-channel.json"
OUT = Path("release-output")
INCOMING = Path("windows-build")


def require(ok, message):
    if not ok:
        raise SystemExit(message)


def gh(*args, body=None):
    raw = subprocess.check_output(
        ["gh", "api", f"repos/{REPO}/{args[0]}", *args[1:],
         *(["--input", "-"] if body else [])],
        input=json.dumps(body).encode() if body else None)
    return json.loads(raw)


def main_sha():
    sha = os.environ["GITHUB_SHA"]
    require(os.environ["GITHUB_REPOSITORY"] == REPO and os.environ["GITHUB_REF"] == "refs/heads/main",
            "Wrong release repository or ref")
    require(gh("git/ref/heads/main")["object"]["sha"] == sha, "main has advanced")
    return sha


def previous():
    refs = gh(f"git/matching-refs/heads/{BRANCH}")
    exact = [r for r in refs if r["ref"] == "refs/heads/" + BRANCH]
    if not exact:
        return None, None
    sha = exact[0]["object"]["sha"]
    doc = json.loads(base64.b64decode(gh(f"contents/{FEED}?ref={sha}")["content"]))
    return sha, json.loads(doc["message"])


def plan():
    head = main_sha()
    _, old = previous()
    dispatch = os.environ["GITHUB_EVENT_NAME"] == "workflow_dispatch"
    # Scheduled retries only apply to merges made by the security workflow.
    eligible = dispatch or (old and gh(f"commits/{head}")["commit"]["message"].startswith("security(deps): "))
    needed = bool(eligible and (not old or old["commit"] != head))
    with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as output:
        print("needed=" + str(needed).lower(), file=output)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def prepare():
    sha = main_sha()
    _, old = previous()
    seq = int(os.environ["GITHUB_RUN_NUMBER"])
    require(not old or seq > old["sequence"], "Refuse a non-increasing sequence")
    tag = BASE if not old else f"{BASE}-security.{seq}"
    OUT.mkdir()
    specs = []
    with (OUT / BINARY).open("xb") as stream:
        for name in FILES:
            source = INCOMING / name
            require(not source.is_symlink() and 0 < source.stat().st_size <= 96*1024**2, "Bad executable")
            data = source.read_bytes()
            require(data.startswith(b"MZ"), "Missing Windows executable")
            stream.write(data)
            specs.append(dict(name=name, size=len(data), sha256=digest(data)))
        require(stream.tell() <= 256*1024**2, "Bundle too large")
    message = dict(channel="OxiginDB/windows-x64/0.7", sequence=seq, tag=tag, commit=sha,
                   issued=int(time.time()), files=specs)
    Path("message.json").write_text(json.dumps(message, separators=(",", ":")), encoding="ascii")


def package():
    marker = (OUT / INDEX).read_bytes()
    spec = json.loads(json.loads(marker)["message"])
    tag = spec["tag"]
    require(spec["commit"] == os.environ["GITHUB_SHA"], "Wrong source")
    archive = OUT / f"OxiginDB-{tag[1:]}-Windows-x64.zip"
    source = subprocess.check_output(["git", "archive", "--format=zip", spec["commit"]])
    with zipfile.ZipFile(io.BytesIO(source)) as src, zipfile.ZipFile(
            archive, "x", zipfile.ZIP_DEFLATED, compresslevel=8) as z:
        for name in src.namelist():
            if name.endswith("/"):
                continue
            require(not re.search(r"(^|/)(Daten|\.env|target|work)(/|$)|\.(exe|oxdb|oxbak|key|pem|db|log|zip)$", name, re.I),
                    "Unexpected data in source tree")
            require(name != INDEX, "Channel file must be generated")
            content = (INCOMING / "THIRD_PARTY.txt").read_bytes() if name == "docs/THIRD_PARTY.txt" else src.read(name)
            z.writestr("OxiginDB/" + name, content)
        for binary in spec["files"]:
            name = binary["name"]
            data = (INCOMING / name).read_bytes()
            require(digest(data) == binary["sha256"], "Staged build changed")
            z.writestr("OxiginDB/" + name, data)
        z.writestr("OxiginDB/" + INDEX, marker)
    with zipfile.ZipFile(archive) as verify:
        require(verify.testzip() is None, "Damaged archive")
    check = digest(archive.read_bytes())
    (OUT / (archive.name + ".sha256")).write_text(f"{check}  {archive.name}\n", encoding="ascii")
    return spec, check


def publish():
    sha = main_sha()
    spec, checksum = package()
    tag = spec["tag"]
    parent, prior = previous()
    require(not prior or spec["sequence"] > prior["sequence"], "Feed already advanced")
    notes = Path("docs/SecurityRelease.md").read_text(encoding="utf-8")
    notes += f"\n\nBuild `{sha}` · Security sequence {spec['sequence']}\n\nWindows ZIP SHA-256 `{checksum}`\n"
    Path("notes.md").write_text(notes, encoding="utf-8")
    # Recover after a completed release but interrupted feed publication.
    releases = gh("releases?per_page=100")
    existing = next((r for r in releases if r["tag_name"] == tag), None)
    if existing is None:
        subprocess.run(["gh", "release", "create", tag, "--repo", REPO, "--target", sha,
                        "--prerelease", "--title", f"OxiginDB {tag} · Security update",
                        "--notes-file", "notes.md", *map(str, sorted(OUT.iterdir()))], check=True)
    release = gh(f"releases/tags/{tag}")
    require(release["target_commitish"] == sha and release["prerelease"] and not release["draft"],
            "Unexpected release state")
    assets = {asset["name"]: asset for asset in release["assets"]}
    for local in OUT.iterdir():
        asset = assets[local.name]
        require(asset["state"] == "uploaded" and asset["digest"] == "sha256:" + digest(local.read_bytes()),
                "Remote release differs from package")
    main_sha()
    # The feed is a separate, fast-forward-only branch containing one signed file.
    tree = gh("git/trees", body={"tree": [dict(path=FEED, mode="100644", type="blob",
                                               content=(OUT / INDEX).read_text(encoding="utf-8"))]})
    commit = gh("git/commits", body=dict(message=f"Publish signed security index for {tag}",
                                         tree=tree["sha"], parents=[parent] if parent else []))
    if parent:
        gh(f"git/refs/heads/{BRANCH}", "-X", "PATCH", body=dict(sha=commit["sha"], force=False))
    else:
        gh("git/refs", body=dict(ref=f"refs/heads/{BRANCH}", sha=commit["sha"]))
    print(f"Published {tag} at sequence {spec['sequence']}")


if __name__ == "__main__":
    {"plan": plan, "prepare": prepare, "publish": publish}[sys.argv[1]]()
