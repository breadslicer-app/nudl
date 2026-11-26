"""Create GitHub issues from docs/issues/NNN-*.md (front matter: title, milestone, labels, depends).

Usage: python -I scripts/issues_to_github.py --repo OWNER/REPO [--yes]
Without --yes it only prints what it would do. Needs `gh` logged in. Labels and milestones
are created when missing; `depends: [#N]` refers to the file numbers and is rewritten to
the GitHub issue numbers as they are created (issues are created in file order).
"""
import argparse
import json
import pathlib
import re
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent / "docs" / "issues"


def parse(path):
    text = path.read_text(encoding="utf-8")
    m = re.match(r"---\n(.*?)\n---\n(.*)", text, re.S)
    if not m:
        sys.exit(f"{path.name}: missing front matter")
    meta = {}
    for line in m.group(1).splitlines():
        key, _, value = line.partition(":")
        meta[key.strip()] = value.strip()
    listed = lambda v: [x.strip() for x in v.strip("[]").split(",") if x.strip()]
    return {
        "num": int(path.name[:3]),
        "title": meta["title"],
        "milestone": meta["milestone"],
        "labels": listed(meta.get("labels", "[]")),
        "depends": [int(d.lstrip("#")) for d in listed(meta.get("depends", "[]"))],
        "body": m.group(2).strip(),
    }


def gh(*args, capture=True):
    return subprocess.run(["gh", *args], check=True, text=True, capture_output=capture).stdout


def main():
    sys.stdout.reconfigure(encoding="utf-8")
    ap = argparse.ArgumentParser()
    ap.add_argument("--repo", required=True)
    ap.add_argument("--yes", action="store_true", help="really create them")
    a = ap.parse_args()
    issues = [parse(p) for p in sorted(ROOT.glob("[0-9][0-9][0-9]-*.md"))]
    if not a.yes:
        for i in issues:
            print(f"#{i['num']:<3} [{i['milestone']}] {i['title']}  labels={i['labels']} depends={i['depends']}")
        print(f"\n{len(issues)} issues; run again with --yes to create them in {a.repo}")
        return
    have_labels = {l["name"] for l in json.loads(gh("label", "list", "--repo", a.repo, "--json", "name", "--limit", "500"))}
    have_ms = {m["title"] for m in json.loads(gh("api", f"repos/{a.repo}/milestones?state=all&per_page=100"))}
    for i in issues:
        for label in i["labels"]:
            if label not in have_labels:
                gh("label", "create", label, "--repo", a.repo)
                have_labels.add(label)
        if i["milestone"] not in have_ms:
            gh("api", f"repos/{a.repo}/milestones", "-f", f"title={i['milestone']}")
            have_ms.add(i["milestone"])
    numbers = {}
    for i in issues:
        body = i["body"]
        if i["depends"]:
            body += "\n\nDepende de: " + ", ".join(f"#{numbers.get(d, d)}" for d in i["depends"])
        url = gh("issue", "create", "--repo", a.repo, "--title", i["title"], "--body", body,
                 "--milestone", i["milestone"], *[x for l in i["labels"] for x in ("--label", l)]).strip()
        numbers[i["num"]] = int(url.rsplit("/", 1)[1])
        print(f"#{i['num']} -> {url}")


if __name__ == "__main__":
    main()
