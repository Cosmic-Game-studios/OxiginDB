"""Offline tests. Every API call, including the final merge, goes to a fake."""

import base64
import copy
from pathlib import Path
import tempfile
import unittest
from urllib.parse import parse_qs, urlsplit

from dependabot_patch import Rejected
from security_patch_pr import BOT, CI, merge
from test_dependabot_patch import fixture


class SecurityPatchTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.before = Path(tmp.name, "Cargo.lock")
        self.before.write_text(fixture(), encoding="utf-8")
        self.repo = "owner/project"
        self.base, self.head = "a" * 40, "b" * 40
        repo = {"full_name": self.repo, "default_branch": "main"}
        actor = {"login": BOT, "type": "Bot"}
        base = {"sha": self.base, "ref": "main", "repo": repo}
        head = {"sha": self.head, "ref": "dependabot/cargo/lib-1.2.10", "repo": repo}
        run = dict(id=19, path=CI, event="pull_request", status="completed", conclusion="success",
                   actor=actor, head_repository=repo, head_branch=head["ref"], head_sha=self.head,
                   run_attempt=1, pull_requests=[dict(number=3, base=base, head=head)])
        self.event = {"repository": repo, "workflow_run": run}
        self.pr = dict(state="open", draft=False, merged=False, user=actor, base=base, head=head,
                       commits=1, changed_files=1, mergeable=True, mergeable_state="clean",
                       requested_reviewers=[], requested_teams=[])
        data = fixture("1.2.10", "d").encode()
        self.responses = copy.deepcopy({
            "actions/runs/19": run,
            "pulls/3": self.pr,
            "commits/" + self.head: dict(sha=self.head, parents=[base], author=actor,
                                         committer={"login": "web-flow"}, commit=dict(
                                             verification=dict(verified=True, reason="valid"),
                                             tree=dict(sha="tree"))),
            "pulls/3/files?per_page=2": [dict(filename="Cargo.lock", status="modified", sha="lock")],
            "git/trees/tree": dict(truncated=False, tree=[dict(path="Cargo.lock", type="blob",
                                     mode="100644", sha="lock", size=len(data))]),
            "git/blobs/lock": dict(encoding="base64", sha="lock",
                                   content=base64.b64encode(data).decode()),
            "pulls/3/reviews?per_page=100": [],
            "git/ref/heads/main": {"object": {"sha": self.base}},
            "lib@1.2.9": [dict(type="reviewed", withdrawn_at=None)],
            "lib@1.2.10": [],
        })
        self.writes = []

    def api(self, path, body=None):
        if body is not None:
            self.writes.append((path, body))
            return {"merged": True}
        if path.startswith("advisories?"):
            query = parse_qs(urlsplit(path).query)
            self.assertEqual(query["ecosystem"], ["rust"])
            return self.responses[query["affects"][0]]
        return self.responses[path.removeprefix(f"repos/{self.repo}/")]

    def test_merge_is_bound_to_verified_head(self):
        merge(self.event, self.repo, self.base, self.before, self.api)
        self.assertEqual(self.writes, [(f"repos/{self.repo}/pulls/3/merge", {
            "sha": self.head, "merge_method": "squash", "commit_message": "",
            "commit_title": "security(deps): apply verified Cargo patch (#3)",
        })])

    def test_stale_untrusted_or_unreviewed_input_never_calls_merge(self):
        good = self.responses
        for path, replacement in [
            (("actions/runs/19", "conclusion"), "failure"),
            (("actions/runs/19", "path"), ".github/workflows/other.yml"),
            (("actions/runs/19", "run_attempt"), 2),
            (("pulls/3", "head", "repo", "full_name"), "fork/project"),
            (("pulls/3", "head", "sha"), "f" * 40),
            (("pulls/3", "user", "login"), "other"),
            (("pulls/3", "commits"), 2),
            (("pulls/3", "requested_reviewers"), [{}]),
            (("pulls/3", "mergeable_state"), "blocked"),
            (("commits/" + self.head, "commit", "verification", "verified"), False),
            (("pulls/3/files?per_page=2", 0, "filename"), "Cargo.toml"),
            (("git/trees/tree", "tree", 0, "mode"), "120000"),
            (("git/blobs/lock", "content"), base64.b64encode(fixture("1.3.0").encode()).decode()),
            (("lib@1.2.9",), []),
            (("lib@1.2.10",), [{}]),
            (("pulls/3/reviews?per_page=100",), [{"state": "CHANGES_REQUESTED"}]),
            (("git/ref/heads/main", "object", "sha"), "c" * 40),
        ]:
            self.responses = node = copy.deepcopy(good)
            for key in path[:-1]:
                node = node[key]
            node[path[-1]] = replacement
            with self.subTest(path=path), self.assertRaises(Rejected):
                merge(self.event, self.repo, self.base, self.before, self.api)
            self.assertEqual(self.writes, [])


if __name__ == "__main__":
    unittest.main()
