#!/usr/bin/env python3
"""Run: python3 scripts/test_engine_updates.py"""
import json, os, subprocess, sys, tempfile, unittest

SCRIPT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "engine-updates.py")


def post(version, fixes, terms=("Desktop Update", "Stable updates")):
    return {"category": [{"term": t} for t in terms], "link": [{"rel": "alternate", "href": f"https://example.test/{version}"}],
            "content": {"$t": f"<p>Stable is {version}/.{version[-1]} for&nbsp;Linux</p>" + "".join(f"<span>[1]</span> {s}&nbsp;{c}: x" for s, c in fixes)}}


class EngineUpdates(unittest.TestCase):
    def go(self, have, posts):
        with tempfile.TemporaryDirectory() as d:
            docker, feed = os.path.join(d, "Dockerfile"), os.path.join(d, "posts.json")
            with open(docker, "w") as f:
                f.write(f"FROM x\nARG CHROME_VERSION={have}\n")
            with open(feed, "w") as f:
                f.write(posts if isinstance(posts, str) else json.dumps({"feed": {"entry": posts}}))
            r = subprocess.run([sys.executable, SCRIPT, "--dockerfile", docker, "--posts", feed], capture_output=True, text=True)
            return r.returncode, r.stdout + r.stderr

    def test_a_newer_release_with_a_critical_fix_is_reported(self):
        code, text = self.go("9.0.1.2", [post("10.0.1.1", [("Critical", "CVE-2026-1"), ("Low", "CVE-2026-2")]), post("9.0.1.2", [("High", "CVE-2026-3")])])
        self.assertEqual(code, 1, text)
        self.assertIn("1 Critical and 0 High", text)
        self.assertIn("CVE-2026-1", text)
        self.assertNotIn("CVE-2026-3", text)

    def test_the_newest_release_and_a_newer_one_without_urgent_fixes_pass(self):
        self.assertEqual(self.go("10.0.1.1", [post("10.0.1.1", [("Critical", "CVE-2026-1")])])[0], 0)
        self.assertEqual(self.go("9.0.1.2", [post("10.0.1.1", [("Medium", "CVE-2026-1")])])[0], 0)

    def test_other_channels_do_not_count(self):
        posts = [post("11.0.1.1", [("Critical", "CVE-2026-9")], ("Desktop Update", "Beta updates")), post("9.0.1.2", [])]
        self.assertEqual(self.go("9.0.1.2", posts)[0], 0)

    def test_posts_that_cannot_be_read_are_not_a_pass(self):
        self.assertEqual(self.go("9.0.1.2", "not json")[0], 3)
        self.assertEqual(self.go("9.0.1.2", [])[0], 3)
        self.assertEqual(self.go("9.0.1.2", '{"feed": null}')[0], 3)
        self.assertEqual(self.go("", [post("10.0.1.1", [])])[0], 3)

    def test_a_post_whose_format_moved_is_not_a_pass(self):
        for text in ("Stable is 10.0.1.1. CVE-2026-1 (Critical)", "Stable is 10.0.1.1. This update includes 12 security fixes.", "Stable is Chrome 10"):
            moved = post("10.0.1.1", [])
            moved["content"]["$t"] = text
            self.assertEqual(self.go("9.0.1.2", [moved, post("9.0.1.2", [])])[0], 3, text)


if __name__ == "__main__":
    unittest.main()
