"""Print the notes of a release, from the changelogs of the CLI and the library.

Usage, from the repository root: python3 .github/release_notes.py <version>
"""

import re
import sys
from pathlib import Path


def section(path, version):
    """The changelog's entries for `version`, with each on one line, since a release page
    shows a line break as one"""
    text = Path(path).read_text()
    found = re.search(rf"^## \[{re.escape(version)}\].*?\n(.*?)(?=^## |\Z)", text, re.M | re.S)
    if not found:
        sys.exit(f"{path} has no section for {version}")
    return re.sub(r"\n +(?=\S)(?!- )", " ", found.group(1)).strip()


version = sys.argv[1]
blob = f"https://github.com/jaemk/migrant/blob/cli-v{version}"
print(f"""{section("CHANGELOG.md", version)}

## migrant_lib

{section("migrant_lib/CHANGELOG.md", version)}

[Install](https://jaemk.github.io/migrant/guide/install.html) | \
[CLI changelog]({blob}/CHANGELOG.md) | [library changelog]({blob}/migrant_lib/CHANGELOG.md)""")
