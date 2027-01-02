#!/usr/bin/env python3
# SPDX-FileCopyrightText: 2026 The Quire contributors
# SPDX-License-Identifier: AGPL-3.0-or-later
"""usage: render-metainfo.py <version> [--date YYYY-MM-DD]

Prints the AppStream file for one version. The notes are the opening paragraph of the
version's CHANGELOG.md section. The date is --date, else that section's, else
SOURCE_DATE_EPOCH, else today (UTC).
"""

import datetime
import os
import re
import sys
from xml.sax.saxutils import escape

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.normpath(os.path.join(HERE, "..", ".."))
TEMPLATE = os.path.join(HERE, "io.github.bhanunexus.Quire.metainfo.xml")
CHANGELOG = os.path.join(ROOT, "CHANGELOG.md")


def changelog_section(version):
    try:
        with open(CHANGELOG, encoding="utf-8") as f:
            lines = f.read().splitlines()
    except OSError:
        return None, None
    head = re.compile(r"^## \[" + re.escape(version) + r"\](?: - (\d{4}-\d{2}-\d{2}))?\s*$")
    for i, line in enumerate(lines):
        m = head.match(line)
        if not m:
            continue
        paragraph = []
        for body in lines[i + 1 :]:
            if body.startswith("## ") or body.startswith("### "):
                break
            if body.strip():
                paragraph.append(body.strip())
            elif paragraph:
                break
        return m.group(1), " ".join(paragraph) or None
    return None, None


def without_markdown_ticks_and_links(text):
    return re.sub(r"\[([^\]]+)\]\([^)]*\)", r"\1", text.replace("`", ""))


def main(argv):
    args = argv[1:]
    if "--help" in args:
        print(__doc__)
        return
    date = None
    if "--date" in args:
        i = args.index("--date")
        date = args[i + 1]
        del args[i : i + 2]
    if len(args) != 1:
        sys.exit("usage: render-metainfo.py <version> [--date YYYY-MM-DD]")
    version = args[0]
    log_date, summary = changelog_section(version)
    if not date:
        date = log_date
    if not date:
        epoch = os.environ.get("SOURCE_DATE_EPOCH")
        when = datetime.datetime.fromtimestamp(int(epoch), datetime.timezone.utc) if epoch else datetime.datetime.now(datetime.timezone.utc)
        date = when.strftime("%Y-%m-%d")
    if summary:
        summary = without_markdown_ticks_and_links(summary)
    notes = "<description>\n"
    if summary:
        notes += "          <p>" + escape(summary) + "</p>\n"
    else:
        notes += "          <p>Release notes are on the release page.</p>\n"
    notes += "        </description>"
    with open(TEMPLATE, encoding="utf-8") as f:
        text = f.read()
    text = text.replace("@RELEASE_NOTES@", notes).replace("@VERSION@", version).replace("@DATE@", date)
    sys.stdout.write(text)


if __name__ == "__main__":
    main(sys.argv)
