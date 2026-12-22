"""Privileged workflow_run policy. All executable files come from main."""

import base64
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
from urllib.parse import urlencode

from dependabot_patch import LIMIT, Rejected, load_lock, require, validate


BOT = "dependabot[bot]"
CI = ".github/workflows/ci.yml"


def github(path, body=None):
    command = ["gh", "api", "--hostname", "github.com", path]
    if body is not None:
        command.extend(["--method", "PUT", "--input", "-"])
    result = subprocess.run(command, input=json.dumps(body).encode() if body else b"",
                            capture_output=True, timeout=30, check=True)
    return json.loads(result.stdout)


def is_bot(user):
    return user["login"] == BOT and user["type"] == "Bot"


def check_run(run, repo, base):
    require(run["path"] == CI and run["event"] == "pull_request"
            and run["status"] == "completed" and run["conclusion"] == "success"
            and is_bot(run["actor"]) and run["head_repository"]["full_name"] == repo
            and run["head_branch"].startswith("dependabot/cargo/")
            and len(run["pull_requests"]) == 1, "Expected one successful Dependabot CI run.")
    link = run["pull_requests"][0]
    require(link["base"]["sha"] == base and link["base"]["ref"] == "main"
            and link["head"]["sha"] == run["head_sha"]
            and link["head"]["ref"] == run["head_branch"]
            and re.fullmatch("[0-9a-f]{40}", run["head_sha"])
            and type(link["number"]) is int and link["number"] > 0,
            "The tested head or main revision changed.")
    return link["number"], run["head_sha"], run["head_branch"]


def check_pr(pr, repo, base, head, branch):
    require(pr["state"] == "open" and pr["draft"] is False and pr["merged"] is False
            and is_bot(pr["user"]) and pr["base"]["repo"]["full_name"] == repo
            and pr["head"]["repo"]["full_name"] == repo
            and pr["base"]["ref"] == "main" and pr["base"]["sha"] == base
            and pr["head"]["sha"] == head and pr["head"]["ref"] == branch
            and pr["commits"] == 1 and pr["changed_files"] == 1,
            "Unexpected pull request state, authorship, changes or refs.")
    require(pr["mergeable"] is True and pr["mergeable_state"] == "clean"
            and pr["requested_reviewers"] == [] and pr["requested_teams"] == [],
            "Merge blocked, pending checks or outstanding review.")


def check_commit(commit, base, head):
    signature = commit["commit"]["verification"]
    require(commit["sha"] == head and [p["sha"] for p in commit["parents"]] == [base]
            and is_bot(commit["author"])
            and commit["committer"]["login"] in {BOT, "web-flow"}
            and signature["verified"] is True and signature["reason"] == "valid",
            "Expected a verified Dependabot commit directly on tested main.")


def check_advisories(before, after, api):
    # GITHUB_TOKEN cannot look up repository Dependabot alerts. Independently
    # require evidence of a resolved public advisory, never a PR title or label.
    old = load_lock(before)[0].keys()
    new = load_lock(after)[0].keys()
    def affected(packages):
        names = ",".join(f"{n}@{v}" for n, v in sorted(packages))
        require(0 < len(names) <= 1500, "Review large update groups manually.")
        query = urlencode(dict(ecosystem="rust", type="reviewed", is_withdrawn="false",
                               affects=names, per_page=1))
        return api("advisories?" + query)
    previous = affected(old - new)
    require(isinstance(previous, list) and previous and previous[0]["withdrawn_at"] is None
            and previous[0]["type"] == "reviewed" and affected(new - old) == [],
            "Cannot confirm a resolved public Rust security advisory.")


def merge(event, repo, base, before, api=github):
    require(event["repository"]["full_name"] == repo
            and event["repository"]["default_branch"] == "main"
            and re.fullmatch("[0-9a-f]{40}", base), "Expected main.")
    root = f"repos/{repo}"
    run = event["workflow_run"]
    number, head, branch = check_run(run, repo, base)
    live = api(f"{root}/actions/runs/{run['id']}")
    require(check_run(live, repo, base) == (number, head, branch)
            and live["run_attempt"] == run["run_attempt"], "CI changed. Wait for a new run.")
    pull = f"{root}/pulls/{number}"
    check_pr(api(pull), repo, base, head, branch)
    commit = api(f"{root}/commits/{head}")
    check_commit(commit, base, head)
    files = api(f"{pull}/files?per_page=2")
    require(len(files) == 1 and files[0]["filename"] == "Cargo.lock"
            and files[0]["status"] == "modified", "Only Cargo.lock may change.")
    tree = api(f"{root}/git/trees/{commit['commit']['tree']['sha']}")
    entries = [item for item in tree["tree"] if item["path"] == "Cargo.lock"]
    require(tree["truncated"] is False and len(entries) == 1 and entries[0]["mode"] == "100644"
            and entries[0]["type"] == "blob" and entries[0]["size"] <= LIMIT
            and entries[0]["sha"] == files[0]["sha"], "Expected a regular lockfile.")
    blob = api(f"{root}/git/blobs/{entries[0]['sha']}")
    require(blob["sha"] == entries[0]["sha"] and blob["encoding"] == "base64",
            "Unexpected lockfile object.")
    with tempfile.TemporaryDirectory() as directory:
        after = Path(directory, "candidate.lock")
        after.write_bytes(base64.b64decode(blob["content"].replace("\n", ""), validate=True))
        validate(before, after)
        check_advisories(before, after, api)

    # Do not approve, enable auto-merge, queue or bypass repository rules.
    reviews = api(f"{pull}/reviews?per_page=100")
    require(len(reviews) < 100 and all(r["state"] == "APPROVED" for r in reviews),
            "An existing review requires manual attention.")
    check_pr(api(pull), repo, base, head, branch)
    require(api(f"{root}/git/ref/heads/main")["object"]["sha"] == base, "Main advanced.")
    result = api(f"{pull}/merge", {
        "sha": head, "merge_method": "squash", "commit_message": "",
        "commit_title": f"security(deps): apply verified Cargo patch (#{number})",
    })
    require(result["merged"] is True, "Merge was not confirmed.")


if __name__ == "__main__":
    try:
        event = json.loads(Path(os.environ["GITHUB_EVENT_PATH"]).read_bytes())
        merge(event, os.environ["GITHUB_REPOSITORY"], os.environ["GITHUB_SHA"], Path("Cargo.lock"))
    except Rejected as exc:
        sys.exit(f"Manual review required. {exc}")
    except (OSError, ValueError, TypeError, KeyError, IndexError, AttributeError,
            RecursionError, OverflowError, subprocess.SubprocessError):
        sys.exit("Manual review required. GitHub evidence unavailable or invalid.")
    print("GitHub confirmed a verified Dependabot security patch merge.")
