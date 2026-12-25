#!/usr/bin/env python3
"""Does the pinned Chromium lack a Critical or High security fix? Reads CHROME_VERSION in session/Dockerfile and Chrome's stable release posts.

engine-updates.py [--dockerfile PATH] [--posts FILE] [--body FILE]
Exit 0: nothing missing. 1: a fix is missing; the issue text goes to --body or stdout. 3: the pin or the posts could not be read, which
says nothing about the engine. A newer post that speaks of security fixes but names no severity counts as unread: the format moved."""
import argparse, http.client, json, re, sys, urllib.request

FEED = "https://chromereleases.googleblog.com/feeds/posts/default/-/Stable%20updates?alt=json&max-results=50&start-index={}"
URGENT = ("Critical", "High")
PAGES = 20


class NoPosts(ValueError):
    pass


def number(version):
    return tuple(int(p) for p in version.split("."))


def pinned(text):
    m = re.search(r"^ARG CHROME_VERSION=([\d.]+)$", text, re.M)
    if not m:
        raise ValueError("no CHROME_VERSION in the Dockerfile")
    return m.group(1)


def releases(feed, have):
    """Desktop stable posts: [(version, [(severity, cve)], url)], newest version first."""
    found = []
    for e in feed["feed"].get("entry", []):
        terms = {c["term"] for c in e.get("category", [])}
        if not {"Desktop Update", "Stable updates"} <= terms:
            continue
        text = re.sub(r"\s+", " ", re.sub(r"<[^>]+>", " ", e["content"]["$t"].replace("&nbsp;", " ")))
        versions = re.findall(r"\b\d+\.0\.\d+\.\d+\b", text)
        if not versions:
            raise ValueError("a desktop stable post names no version")
        cves = list(dict.fromkeys(re.findall(r"\b(Critical|High|Medium|Low)\s+(CVE-\d{4}-\d+)", text)))
        url = next((x["href"] for x in e.get("link", []) if x.get("rel") == "alternate"), "")
        version = max(versions, key=number)
        if number(version) > number(have) and not cves and re.search(r"CVE-|security fix", text, re.I):
            raise ValueError(f"the post for {version} speaks of security fixes but no severity can be read")
        found.append((version, cves, url))
    if not found:
        raise NoPosts("no desktop stable post in the feed")
    return sorted(found, key=lambda r: number(r[0]), reverse=True)


def fetch(have):
    """The feed's pages back to the pinned version. Blogger returns fewer posts than asked for, and its own next link skips the rest."""
    entries = []
    for _ in range(PAGES):
        with urllib.request.urlopen(FEED.format(len(entries) + 1), timeout=30) as r:
            page = json.load(r)["feed"].get("entry", [])
        if not page:
            break
        entries += page
        try:
            if number(releases({"feed": {"entry": page}}, have)[-1][0]) <= number(have):
                return {"feed": {"entry": entries}}
        except NoPosts:
            pass
    raise ValueError(f"no stable post as old as {have}")


def report(have, posts):
    """The issue text, or None when no newer stable release names an urgent fix."""
    newer = [p for p in posts if number(p[0]) > number(have)]
    urgent = [(s, c, v) for v, cves, _ in newer for s, c in cves if s in URGENT]
    if not urgent:
        return None
    count = lambda s: sum(1 for x in urgent if x[0] == s)
    lines = [f"The pinned Chromium is {have}; stable is {newer[0][0]}.", "",
             f"Missing: {count('Critical')} Critical and {count('High')} High fixes, from {len(newer)} stable release(s).", "",
             "To move: set `CHROME_VERSION` and `CHROME_SHA256` in `session/Dockerfile`, then release and deploy.", "",
             "| Release | Critical | High |", "|---|---|---|"]
    for v, cves, url in newer:
        n = lambda s: sum(1 for x in cves if x[0] == s)
        lines.append(f"| [{v}]({url}) | {n('Critical')} | {n('High')} |")
    critical = [f"- {c} (fixed in {v})" for s, c, v in urgent if s == "Critical"]
    if critical:
        lines += ["", "Critical:", *critical]
    return "\n".join(lines) + "\n"


def main():
    a = argparse.ArgumentParser()
    a.add_argument("--dockerfile", default="session/Dockerfile")
    a.add_argument("--posts")
    a.add_argument("--body")
    args = a.parse_args()
    try:
        with open(args.dockerfile, encoding="utf-8") as f:
            have = pinned(f.read())
        if args.posts:
            with open(args.posts, encoding="utf-8") as f:
                feed = json.load(f)
        else:
            feed = fetch(have)
        text = report(have, releases(feed, have))
    except (OSError, http.client.HTTPException, ValueError, KeyError, TypeError, AttributeError) as e:
        print(f"engine-updates: the pin or the release posts are not readable: {e}", file=sys.stderr)
        return 3
    if text is None:
        print(f"engine-updates: {have} has every Critical and High fix of the stable posts")
        return 0
    if args.body:
        with open(args.body, "w", encoding="utf-8") as f:
            f.write(text)
    else:
        print(text, end="")
    return 1


if __name__ == "__main__":
    sys.exit(main())
