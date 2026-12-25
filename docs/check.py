"""Check the built guide, and what else points at it:

- links between its pages, and to it from the landing page, the READMEs, and the sources
- the options in cli.md against `--help`
- the version in the commands and manifests that a reader copies

Usage, from the repository root: python3 docs/check.py <book dir> <migrant binary>
"""

import re
import subprocess
import sys
import tomllib
from html.parser import HTMLParser
from pathlib import Path

SITE = "https://jaemk.github.io/migrant/guide/"
COMMANDS = [
    [command]
    for command in (
        "init setup new edit check apply redo status list tui repair shell connect-string "
        "which-config"
    ).split()
] + [["self", "update"], ["self", "completions"]]
GLOBAL = {"--help", "--version", "--config", "--quiet", "--verbose"}
# of an editor, in an example
OTHER = {"--wait"}

problems = []


class Page(HTMLParser):
    def __init__(self, path):
        super().__init__()
        self.ids, self.links = set(), []
        self.feed(path.read_text())

    def handle_starttag(self, tag, attrs):
        attrs = dict(attrs)
        if attrs.get("id"):
            self.ids.add(attrs["id"])
        if tag == "a" and attrs.get("href"):
            self.links.append(attrs["href"])


def check_links(book):
    generated = {"print.html", "404.html", "toc.html"}
    pages = {p.name: Page(p) for p in book.glob("*.html") if p.name not in generated}
    if len(pages) < 2:
        sys.exit(f"no pages in {book}")

    def check(source, link):
        target, _, anchor = link.partition("#")
        target = target or "index.html"
        if target not in pages:
            if not (book / target).exists():
                problems.append(f"{source}: no page {link}")
        elif anchor and anchor not in pages[target].ids:
            problems.append(f"{source}: no anchor {link}")

    for name, page in pages.items():
        for link in page.links:
            if not re.match(r"[a-z]+:", link):
                check(name, name + link if link.startswith("#") else link)
    for link in Page(Path("docs/landing/index.html")).links:
        if link.startswith("guide/"):
            check("landing/index.html", link.removeprefix("guide/"))
    sources = [Path("README.md"), Path("migrant_macros/README.md"), *Path(".").glob("src/**/*.rs")]
    for crate in ("migrant_lib", "migrant_macros"):
        sources += Path(crate).glob("src/**/*.rs")
    for source in sources:
        for link in re.findall(re.escape(SITE) + r"([\w./#-]*)", source.read_text()):
            check(source, link.rstrip("."))


def options(text):
    # not `--allow-*`
    return set(re.findall(r"(?<![\w-])--[a-z]+(?:-[a-z]+)*(?![\w-])", text)) - OTHER


def check_options(binary):
    real = set(GLOBAL)
    for command in COMMANDS:
        run = [binary, *command, "--help"]
        real |= options(subprocess.run(run, capture_output=True, text=True, check=True).stdout)
    documented = options(Path("docs/src/cli.md").read_text())
    problems.extend(f"cli.md: no such option {option}" for option in sorted(documented - real))
    problems.extend(f"cli.md: {option} is missing" for option in sorted(real - documented - GLOBAL))


def check_versions():
    version = tomllib.loads(Path("Cargo.toml").read_text())["package"]["version"]
    copied = re.compile(
        r"(?:--version |version = \"|download[ /]cli-v|migrant-cli-v|jaemk/migrant:|migrant@)"
        r"([1-9]\d*\.\d+\.\d+(?:-(?:alpha|beta|rc)\.\d+)?)"
    )
    files = ["README.md", "migrant_lib/README.md", "docs/landing/index.html", "docker/Dockerfile"]
    for path in [*map(Path, files), *sorted(Path("docs/src").glob("*.md"))]:
        for number, line in enumerate(path.read_text().splitlines(), 1):
            for found in copied.findall(line):
                if found != version:
                    problems.append(f"{path}:{number}: names {found}, not {version}")


check_links(Path(sys.argv[1]))
check_options(sys.argv[2])
check_versions()
if problems:
    sys.exit("\n".join(problems))
print("the guide is consistent")
