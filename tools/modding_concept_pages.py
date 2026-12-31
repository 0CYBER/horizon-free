#!/usr/bin/env python3
"""mdBook preprocessor: build the modding book's chapter tree from its folders, so a new page needs
no edit to SUMMARY.md, and check every page's links.

- A page `X.md` with a folder `X/` beside it gets the folder's pages as its sub-chapters, in file
  name order, each titled by its first heading (and so on, one folder down).
  `<!-- section-pages -->` in such a page becomes a list of links to those sub-chapters.
- A page directly in one of FOLDERS that SUMMARY.md doesn't list joins the end of its part, by title.
- Every relative link, reference destination and file directive must reach a file or generated
  chapter inside the book, except for the Rust excerpts below. Page anchors must exist.
- A page the book doesn't render, or one titled as a design, a plan or a work list, fails the build.
"""
import argparse
from collections import Counter, namedtuple
from html.parser import HTMLParser
from itertools import chain
import json
from pathlib import Path
import re
import sys
from urllib.parse import unquote, urlsplit

ROOT = Path(__file__).resolve().parents[1]
SRC = ROOT / "docs/modding/src"
# The book quotes tested Rust examples. Keep these paths literal so replacing
# an example with a symlink cannot authorize its destination.
EXCERPTS = {
    ROOT / "docs/modding/examples/blood-moon/src/lib.rs",
    ROOT / "docs/modding/examples/src/biome_regions.rs",
    ROOT / "docs/modding/examples/src/carrier_mass.rs",
    ROOT / "docs/modding/examples/src/greeter.rs",
    ROOT / "docs/modding/examples/src/kinetic.rs",
    ROOT / "docs/modding/examples/src/lib.rs",
    ROOT / "docs/modding/examples/src/multiblocks.rs",
    ROOT / "docs/modding/examples/src/reload_recipes.rs",
    ROOT / "docs/modding/examples/src/worldgen.rs",
    ROOT / "docs/modding/examples/wasm-hello/src/lib.rs",
    ROOT / "crates/horizon-client/src/game/blocks/machines/contents_changed_tests.rs",
}
LINK = re.compile(r"""(\!?\[[^\n]*?\]\()([^\s)]+)((?:[ \t]+(?:"[^"\n]*"|'[^'\n]*'|\([^)\n]*\)))?\))""")
REFERENCE = re.compile(r"^( {0,3}\[[^\]\n]+\]:[ \t]*<?)([^\s>]+)(>?)", re.MULTILINE)
FILE_DIRECTIVE = re.compile(r"\{\{\s*#((?:rustdoc_)?include|playground|playpen)\s([^}]+)\}\}")
ATX_HEADING = re.compile(r"^#{1,6}(?:[ \t]|$)")
# A heading line as CommonMark allows it: up to three leading spaces (four is a code block), then
# the opening hashes and the title without its trailing whitespace.
HEADING_LINE = re.compile(r"^ {0,3}#{1,6}[ \t]+(.*?)[ \t]*$")
# The optional closing sequence: hashes preceded by whitespace (or the whole title), so a hash
# inside the title, as in "C# notes" or "#tag", is not one.
HEADING_CLOSING = re.compile(r"(?:^|[ \t]+)#+$")
THEMATIC_BREAK = re.compile(r"^([-*_])(?:[ \t]*\1){2,}[ \t]*$")
ORDERED_LIST = re.compile(r"^(\d{1,9})([.)])")
FENCE_OPEN = re.compile(r"^(`{3,}|~{3,})(.*)$")
Fence = namedtuple("Fence", "start info body")
# Each page directly in one of these folders is a chapter of the part: the pages SUMMARY.md lists keep
# their place, the rest follow in title order.
FOLDERS = {"Concepts": "concepts", "How-to": "how-to"}
SECTION_PAGES = "<!-- section-pages -->"
# The book documents what the game does. A page titled as one of these is a design, a plan or a work list,
# and lives in docs/design/ instead.
NOT_A_MANUAL = re.compile(r"\b(design|designs|proposal|proposed|draft|roadmap|tracker|status|plan)\b", re.IGNORECASE)


def _leading_columns(text, col):
    """Return `(columns, index)` of leading spaces/tabs in `text` starting at visual column `col`."""
    spaces, i = 0, 0
    while i < len(text):
        ch = text[i]
        if ch == " ":
            spaces += 1
            col += 1
        elif ch == "\t":
            step = 4 - (col % 4)
            spaces += step
            col += step
        else:
            break
        i += 1
    return spaces, i


def _consume_columns(text, col, count):
    """Consume up to `count` visual columns of leading whitespace from `text`, expanding partial tabs."""
    i = 0
    while i < len(text) and count > 0:
        ch = text[i]
        if ch == " ":
            col += 1
            count -= 1
            i += 1
        elif ch == "\t":
            step = 4 - (col % 4)
            if step <= count:
                col += step
                count -= step
                i += 1
            else:
                return " " * (step - count) + text[i + 1:], col + count
        else:
            break
    return text[i:], col


def _match_blockquote(text, col):
    indent, _ = _leading_columns(text, col)
    if indent > 3:
        return None
    rest, next_col = _consume_columns(text, col, indent)
    if not rest.startswith(">"):
        return None
    rest, next_col = rest[1:], next_col + 1
    if rest.startswith((" ", "\t")):
        rest, next_col = _consume_columns(rest, next_col, 1)
    return rest, next_col


def _match_list_item(text, col, in_paragraph):
    indent, _ = _leading_columns(text, col)
    if indent > 3:
        return None
    rest, marker_col = _consume_columns(text, col, indent)
    if THEMATIC_BREAK.match(rest):
        return None
    if rest.startswith(("-", "+", "*")):
        marker_len, ordered_non_one = 1, False
    else:
        match = ORDERED_LIST.match(rest)
        if not match:
            return None
        marker_len = len(match[1]) + 1
        ordered_non_one = int(match[1]) != 1
    after = rest[marker_len:]
    after_col = marker_col + marker_len
    if after and not after.startswith((" ", "\t")):
        return None
    if not after.strip(" \t"):
        if in_paragraph:
            return None
        return indent + marker_len + 1, "", after_col + 1
    if in_paragraph and ordered_non_one:
        return None
    ws_cols, _ = _leading_columns(after, after_col)
    padding = ws_cols if ws_cols <= 4 else 1
    remaining, next_col = _consume_columns(after, after_col, padding)
    return indent + marker_len + padding, remaining, next_col


def _match_fence_open(text, col):
    indent, _ = _leading_columns(text, col)
    if indent > 3:
        return None
    rest, _ = _consume_columns(text, col, indent)
    match = FENCE_OPEN.match(rest)
    if not match:
        return None
    marker, info = match[1], match[2]
    if marker[0] == "`" and "`" in info:
        return None
    return marker[0], len(marker), indent, info.strip()


def _is_fence_close(text, col, char, length):
    indent, _ = _leading_columns(text, col)
    if indent > 3:
        return False
    rest, _ = _consume_columns(text, col, indent)
    stripped = rest.rstrip(" \t")
    return len(stripped) >= length and set(stripped) == {char}


def scan_fences(text):
    """Scan CommonMark fenced code blocks across block quotes and list items.

    Returns `(fences, fenced)` where `fences` is a list of `Fence(start, info, body)` records
    (1-based opening line number, info string, body with container prefixes and fence indentation
    stripped) and `fenced` is a per-line boolean mask covering opening, body and closing lines.
    """
    lines = text.splitlines()
    fences, fenced = [], [False] * len(lines)
    containers = []  # list of ("quote", 0) or ("list", content_indent)
    open_fence = None  # dict: start, char, length, indent, info, depth, body
    in_paragraph = False

    def close_fence():
        nonlocal open_fence
        if open_fence is not None:
            fences.append(Fence(open_fence["start"], open_fence["info"], "\n".join(open_fence["body"])))
            open_fence = None

    for idx, line in enumerate(lines):
        rest, col, matched = line, 0, 0
        for kind, req in containers:
            if kind == "quote":
                hit = _match_blockquote(rest, col)
                if hit is None:
                    break
                rest, col = hit
                matched += 1
            else:
                if not rest.strip(" \t"):
                    rest = ""
                    matched += 1
                    continue
                ws_cols, _ = _leading_columns(rest, col)
                if ws_cols < req:
                    break
                rest, col = _consume_columns(rest, col, req)
                matched += 1

        if open_fence is not None:
            if matched >= open_fence["depth"]:
                fenced[idx] = True
                if _is_fence_close(rest, col, open_fence["char"], open_fence["length"]):
                    close_fence()
                else:
                    body_line, _ = _consume_columns(rest, col, open_fence["indent"])
                    open_fence["body"].append(body_line)
                continue
            del containers[matched:]
            close_fence()
            in_paragraph = False

        unmatched = matched < len(containers)
        if unmatched:
            # A plain non-blank line with no block opener may be a lazy paragraph continuation.
            if in_paragraph and rest.strip(" \t"):
                indent, _ = _leading_columns(rest, col)
                peek, _ = _consume_columns(rest, col, indent) if indent <= 3 else (rest, col)
                is_block_opener = (
                    _match_blockquote(rest, col) is not None
                    or _match_list_item(rest, col, True) is not None
                    or _match_fence_open(rest, col) is not None
                    or (indent <= 3 and (ATX_HEADING.match(peek) is not None or THEMATIC_BREAK.match(peek) is not None))
                )
                if not is_block_opener:
                    continue
            del containers[matched:]
            in_paragraph = False

        # Peel any newly opened containers on this line.
        opened_container = False
        while True:
            hit = _match_blockquote(rest, col)
            if hit is not None:
                containers.append(("quote", 0))
                rest, col = hit
                in_paragraph = False
                opened_container = True
                continue
            item = _match_list_item(rest, col, in_paragraph and not opened_container)
            if item is not None:
                req, rest, col = item
                containers.append(("list", req))
                in_paragraph = False
                opened_container = True
                continue
            break

        fence = _match_fence_open(rest, col)
        if fence is not None:
            char, length, f_indent, info = fence
            open_fence = dict(start=idx + 1, char=char, length=length, indent=f_indent,
                              info=info, depth=len(containers), body=[])
            fenced[idx] = True
            in_paragraph = False
            continue

        if not rest.strip(" \t"):
            in_paragraph = False
            continue

        indent, _ = _leading_columns(rest, col)
        if indent <= 3:
            peek, _ = _consume_columns(rest, col, indent)
            if ATX_HEADING.match(peek) or THEMATIC_BREAK.match(peek):
                in_paragraph = False
                continue
        elif not in_paragraph:
            # Indented code block outside a paragraph does not start a paragraph.
            continue

        in_paragraph = True

    close_fence()
    return fences, fenced


def headings(text, *, fenced=None):
    """Yield ATX headings outside fenced examples, using mdBook's heading IDs."""
    if fenced is None:
        _, fenced = scan_fences(text)
    counts = Counter()
    for line, in_fence in zip(text.splitlines(), fenced):
        match = None if in_fence else HEADING_LINE.match(line)
        if match:
            title = HEADING_CLOSING.sub("", match[1])
            explicit = re.fullmatch(r"(.*?)\s*\{#([\w-]+)\}\s*", title)
            if explicit:
                yield HEADING_CLOSING.sub("", explicit[1]), explicit[2]
                continue
            # mdBook keeps Unicode letters in heading IDs; it does not transliterate to ASCII.
            slug = re.sub(r"[^\w\- ]", "", title.lower()).replace(" ", "-")
            n = counts[slug]
            counts[slug] += 1
            yield title, slug + (f"-{n}" if n else "")


def page_title(text, path):
    return next((title for title, _ in headings(text)), path.stem.replace("-", " ").capitalize())


def prose(text, *, fenced=None):
    """`text` without fenced code blocks and inline code spans, whose brackets are not links."""
    if fenced is None:
        _, fenced = scan_fences(text)
    return "\n".join(
        re.sub(r"(`+)(?:(?!\1).)+?\1", "", line)
        for line, in_fence in zip(text.splitlines(), fenced)
        if not in_fence
    )


def validate(text, path, src, contents):
    src = src.resolve()
    _, fenced = scan_fences(text)
    body = prose(text, fenced=fenced)
    for match in chain(LINK.finditer(body), REFERENCE.finditer(body)):
        url = urlsplit(match[2])
        if url.scheme or url.netloc:
            continue
        assert not unquote(url.path).startswith("/"), f"{path}: root-relative link {match[2]}"
        target = (src / path).parent / unquote(url.path) if url.path else src / path
        target = target.resolve()
        if not target.is_relative_to(src):
            raise AssertionError(f"{path}: link outside the book {match[2]}")
        assert target in contents or target.is_file(), f"{path}: missing link target {match[2]}"
        if url.fragment and target.suffix == ".md":
            target_text = contents[target] if target in contents else target.read_text(encoding="utf-8")
            assert unquote(url.fragment) in {a for _, a in headings(target_text)}, f"{path}: missing anchor {match[2]}"
    for kind, arguments in FILE_DIRECTIVE.findall(text):
        # mdBook 0.5.4 takes only the first token for the file. Playground
        # attributes follow it, and quoted filenames vary across versions.
        words = arguments.split(maxsplit=1)
        if not words:
            continue
        name = words[0]
        if name.startswith('"'):
            raise AssertionError(f"{path}: use an unquoted filename for {kind}")
        anchor = ""
        if kind in ("include", "rustdoc_include"):
            name, _, selector = name.partition(":")
            anchor = selector.partition(":")[0]
        target = (src / path).parent / name
        resolved = target.resolve()
        if not resolved.is_relative_to(src) and not (src == SRC and resolved in EXCERPTS):
            raise AssertionError(f"{path}: include outside the book {name}")
        # Windows folds directory/.. before asking the filesystem. Check the
        # directory it skipped so the same include also opens on Linux.
        skipped = (p.parent for p in target.parents if p.name == "..")
        if not all(directory.is_dir() for directory in skipped) or not target.is_file():
            raise AssertionError(f"{path}: missing include {name}")
        if anchor and not anchor[0].isdigit():
            source = target.read_text(encoding="utf-8")
            assert f"ANCHOR: {anchor}" in source, f"{path}: missing include anchor {anchor}"


def chapter(src, relative, number, parents):
    text = (src / relative).read_text(encoding="utf-8")
    title = page_title(text, src / relative)
    return dict(name=title.replace("`", ""), content=text, path=relative, source_path=relative,
                number=number, parent_names=parents, sub_items=[])


def nest(chapter_, src):
    """Gives a chapter whose page has a folder beside it that folder's pages, in file name order."""
    folder = (src / chapter_["path"]).with_suffix("")
    if not folder.is_dir():
        return
    listed = {item["Chapter"]["path"] for item in chapter_["sub_items"] if "Chapter" in item}
    parents = chapter_["parent_names"] + [chapter_["name"]]
    for path in sorted(folder.glob("*.md")):
        relative = path.relative_to(src).as_posix()
        if relative not in listed:
            chapter_["sub_items"].append({"Chapter": chapter(src, relative, [], parents)})
    for item in chapter_["sub_items"]:
        if "Chapter" in item and item["Chapter"]["path"]:
            nest(item["Chapter"], src)
    here = Path(chapter_["path"]).parent
    links = "\n".join(f"- [{c['name']}]({Path(c['path']).relative_to(here).as_posix()})"
                      for c in (i["Chapter"] for i in chapter_["sub_items"] if "Chapter" in i))
    chapter_["content"] = chapter_["content"].replace(SECTION_PAGES, links)


def chapters(items):
    """Every chapter of the book, depth first."""
    for item in items:
        if "Chapter" in item:
            yield item["Chapter"]
            yield from chapters(item["Chapter"]["sub_items"])


def discover(book, src):
    """Adds each page of FOLDERS that SUMMARY.md doesn't list at the end of its part, by title."""
    items = book["sections"]
    listed = {c["path"] for c in chapters(items) if c["path"]}
    for part, folder in FOLDERS.items():
        start = next((i for i, item in enumerate(items) if item.get("PartTitle") == part), None)
        assert start is not None, f"SUMMARY must have a # {part} part"
        end = next((i for i in range(start + 1, len(items)) if "PartTitle" in items[i]), len(items))
        found = [chapter(src, p.relative_to(src).as_posix(), [], [])
                 for p in (src / folder).glob("*.md") if p.relative_to(src).as_posix() not in listed]
        found.sort(key=lambda c: (c["name"].casefold(), c["path"]))
        items[end:end] = [{"Chapter": c} for c in found]


def renumber(items, prefix):
    """Numbers the chapters again as mdBook does: in order, across parts."""
    index = 0
    for item in items:
        chapter_ = item.get("Chapter")
        if chapter_ is None or chapter_.get("number") is None:
            continue
        index += 1
        chapter_["number"] = prefix + [index]
        renumber(chapter_["sub_items"], chapter_["number"])


def unrendered(book, src):
    """The Markdown sources under `src` that no chapter of `book` renders."""
    rendered = {c["path"] for c in chapters(book["sections"]) if c["path"]}
    return sorted(path.relative_to(src).as_posix() for path in src.rglob("*.md")
                  if path.name != "SUMMARY.md" and path.relative_to(src).as_posix() not in rendered)


def refuse_designs(book):
    """Fails on a chapter whose name or first heading reads as a design or a work list."""
    for chapter_ in chapters(book["sections"]):
        if not chapter_["path"]:
            continue
        titles = [chapter_["name"], *(title for title, _ in headings(chapter_["content"]))][:2]
        for title in titles:
            assert not NOT_A_MANUAL.search(title), (
                f"{chapter_['path']}: \"{title}\" reads as a design or a work list; the book documents what "
                "the game does, and designs, plans and trackers live in docs/design/")


def expand(book, src):
    discover(book, src)
    for chapter_ in list(chapters(book["sections"])):
        if chapter_["path"] and (src / chapter_["path"]).is_file():
            nest(chapter_, src)
    renumber(book["sections"], [])
    contents = {(src / c["path"]).resolve(): c["content"] for c in chapters(book["sections"]) if c["path"]}
    for chapter_ in chapters(book["sections"]):
        if chapter_["path"] and chapter_.get("source_path"):
            validate(chapter_["content"], chapter_["path"], src, contents)
    missing = unrendered(book, src)
    assert not missing, f"pages the book doesn't render (list them in SUMMARY.md or put them in a folder): {missing}"
    refuse_designs(book)
    return book


class HtmlLinks(HTMLParser):
    def __init__(self, text):
        super().__init__()
        self.ids, self.links = set(), []
        self.feed(text)

    def handle_starttag(self, tag, attrs):
        attrs = dict(attrs)
        if "id" in attrs:
            self.ids.add(attrs["id"])
        if tag == "a" and "href" in attrs:
            self.links.append(attrs["href"])


def check_html(directory, src=SRC):
    pages = sorted(p.relative_to(src).as_posix() for p in src.rglob("*.md") if p.name != "SUMMARY.md")
    # The generated chapters have no source page.
    pages += [p for p in ("reference/hook-notes.md", "reference/neoforge-counterparts.md")
              if (directory / p).with_suffix(".html").is_file()]
    for page in pages:
        path = directory / Path(page).with_suffix(".html")
        html = HtmlLinks(path.read_text(encoding="utf-8"))
        for link in html.links:
            url = urlsplit(link)
            if url.scheme or url.netloc:
                continue
            assert not unquote(url.path).startswith("/"), f"{page}: root-relative link {link}"
            target = (path.parent / unquote(url.path)).resolve() if url.path else path.resolve()
            assert target.is_relative_to(directory.resolve()) and target.is_file(), (
                f"{page}: missing rendered link {link} (link to repository files with a GitHub URL)")
            if url.fragment:
                ids = HtmlLinks(target.read_text(encoding="utf-8")).ids
                assert unquote(url.fragment) in ids, f"{page}: missing rendered anchor {link}"
    print(f"Rendered relative links and anchors: valid in {len(pages)} chapters")


def main():
    if sys.argv[1:2] == ["supports"]:
        return
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--html", type=Path)
    args = parser.parse_args()
    if args.html:
        check_html(args.html.resolve())
    else:
        context, book = json.load(sys.stdin)
        print(json.dumps(expand(book, Path(context["root"]) / context["config"]["book"]["src"])))


if __name__ == "__main__":
    main()
