"""Focused discovery, nesting and link-check regressions for the modding book."""
import copy
import json
import os
import re
from pathlib import Path
import shlex
import subprocess
import sys
import tempfile
import tomllib
import unittest
from unittest.mock import patch

with patch.object(sys, "path", [*sys.path, str(Path(__file__).resolve().parents[1] / "tools")]):
    import modding_concept_pages as pages


class ConceptPages(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.src = Path(self.tmp.name)
        self.book = {"sections": []}
        for part, folder in pages.FOLDERS.items():
            (self.src / folder).mkdir()
            self.book["sections"].append({"PartTitle": part})
        (self.src / "concepts/parts.md").write_text("# Parts\n\n[block](parts/b-block.md#block-parts)\n")
        (self.src / "concepts/parts").mkdir()
        (self.src / "concepts/parts/b-block.md").write_text("# Block parts\n\n## Landing\n")
        (self.src / "concepts/parts/a-item.md").write_text("# Item parts\n")
        self.book["sections"].insert(1, {"Chapter": dict(name="Parts", path="concepts/parts.md",
            source_path="concepts/parts.md", content=(self.src / "concepts/parts.md").read_text(),
            number=[1], parent_names=[], sub_items=[])})

    def expand(self, book=None):
        return pages.expand(copy.deepcopy(book or self.book), self.src)

    def test_book_command_reads_utf8_transport_under_a_legacy_pipe_encoding(self):
        root = Path(__file__).resolve().parents[1]
        config = tomllib.loads((root / "docs/modding/book.toml").read_text(encoding="utf-8"))
        command = shlex.split(config["preprocessor"]["concept-pages"]["command"])
        command[0] = sys.executable
        env = {**os.environ, "PYTHONUTF8": "0", "PYTHONIOENCODING": "cp1252"}
        for folder in ("plain", "résumé"):
            with self.subTest(folder=folder):
                project = self.src / folder
                tools = project / "tools"
                tools.mkdir(parents=True)
                (tools / "modding_concept_pages.py").write_bytes(Path(pages.__file__).read_bytes())
                book_root = project / "docs/modding"
                concepts = book_root / "src/concepts"
                concepts.mkdir(parents=True)
                (concepts / "guide.md").write_text("# Guide\n", encoding="utf-8")
                context = {"root": str(book_root), "config": {"book": {"src": "src"}}}
                book = {"sections": [{"PartTitle": "Concepts"}, {"PartTitle": "How-to"}]}
                protocol = json.dumps([context, book], ensure_ascii=False).encode("utf-8")
                result = subprocess.run(command, cwd=book_root, env=env, input=protocol,
                                        capture_output=True, timeout=20)
                self.assertEqual(result.returncode, 0, result.stderr.decode("cp1252", errors="replace"))
                chapter = json.loads(result.stdout)["sections"][1]["Chapter"]
                self.assertEqual(chapter["path"], "concepts/guide.md")

    def test_a_folder_beside_a_page_gives_its_sub_chapters_in_file_name_order(self):
        parts = self.expand()["sections"][1]["Chapter"]
        self.assertEqual([c["Chapter"]["name"] for c in parts["sub_items"]], ["Item parts", "Block parts"])
        self.assertEqual([c["Chapter"]["number"] for c in parts["sub_items"]], [[1, 1], [1, 2]])
        self.assertEqual(parts["sub_items"][0]["Chapter"]["parent_names"], ["Parts"])

    def test_section_pages_marker_lists_the_sub_chapters(self):
        (self.src / "concepts/parts.md").write_text("# Parts\n\n<!-- section-pages -->\n")
        book = copy.deepcopy(self.book)
        book["sections"][1]["Chapter"]["content"] = (self.src / "concepts/parts.md").read_text()
        parts = self.expand(book)["sections"][1]["Chapter"]
        self.assertIn("- [Item parts](parts/a-item.md)\n- [Block parts](parts/b-block.md)", parts["content"])

    def test_nested_folders_nest_again(self):
        (self.src / "concepts/parts/a-item").mkdir()
        (self.src / "concepts/parts/a-item/tags.md").write_text("# Tag parts\n")
        item = self.expand()["sections"][1]["Chapter"]["sub_items"][0]["Chapter"]
        self.assertEqual([c["Chapter"]["path"] for c in item["sub_items"]], ["concepts/parts/a-item/tags.md"])

    def test_unlisted_page_joins_its_part_by_title_and_is_numbered(self):
        (self.src / "concepts/zeta.md").write_text("# Zeta\n\nLast by title.\n")
        (self.src / "concepts/alpha.md").write_text("# Alpha\n\n[block](parts/b-block.md#landing)\n")
        result = self.expand()
        flat = [(i.get("PartTitle"), i.get("Chapter", {}).get("name"), i.get("Chapter", {}).get("number"))
                for i in result["sections"]]
        self.assertEqual(flat, [("Concepts", None, None), (None, "Parts", [1]), (None, "Alpha", [2]),
                                (None, "Zeta", [3]), ("How-to", None, None)])

    def test_equal_titles_use_filename_order_not_directory_iteration_order(self):
        for name in ("zeta", "alpha"):
            (self.src / f"how-to/{name}.md").write_text("# Same title\n")
        glob = Path.glob

        def reversed_glob(path, *args, **kwargs):
            return iter(sorted(glob(path, *args, **kwargs), reverse=True))
        with patch.object(Path, "glob", reversed_glob):
            result = self.expand()
        found = [c["path"] for c in pages.chapters(result["sections"]) if c["path"].startswith("how-to/")]
        self.assertEqual(found, ["how-to/alpha.md", "how-to/zeta.md"])

    def test_design_page_dropped_into_concepts_fails(self):
        (self.src / "concepts/next.md").write_text("# Design: what comes next\n\nA proposal.\n")
        with self.assertRaisesRegex(AssertionError, "concepts/next.md: .* docs/design/"):
            self.expand()

    def test_design_page_dropped_into_a_group_folder_fails(self):
        (self.src / "concepts/parts/c-plan.md").write_text("# Parts roadmap\n")
        with self.assertRaisesRegex(AssertionError, "concepts/parts/c-plan.md: .* docs/design/"):
            self.expand()

    def test_page_outside_the_discovered_folders_must_be_listed(self):
        (self.src / "reference").mkdir()
        (self.src / "reference/orphan.md").write_text("# Orphan\n")
        with self.assertRaisesRegex(AssertionError, "doesn't render.*reference/orphan.md"):
            self.expand()

    def test_discovered_page_links_are_checked(self):
        (self.src / "how-to/broken.md").write_text("# Broken\n\n[gone](missing.md)\n")
        with self.assertRaisesRegex(AssertionError, "how-to/broken.md: missing link target"):
            self.expand()

    def test_missing_relative_target_or_anchor_fails(self):
        path = self.src / "concepts/parts/a-item.md"
        for target, error in [("missing.md", "missing link target"), ("b-block.md#absent", "missing anchor")]:
            path.write_text(f"# Item parts\n\n[x]({target})\n")
            with self.assertRaisesRegex(AssertionError, error):
                self.expand()

    def test_links_resolve_generated_chapter_and_anchor_without_a_file(self):
        book = copy.deepcopy(self.book)
        book["sections"].append({"Chapter": dict(name="Hook notes", path="reference/hook-notes.md",
            source_path=None, content="# Hook notes\n\n## Example\n", number=[9], parent_names=[], sub_items=[])})
        path = self.src / "concepts/parts/a-item.md"
        path.write_text("# Item parts\n\n[notes](../../reference/hook-notes.md#example)\n")
        self.expand(book)
        path.write_text(path.read_text().replace("#example", "#absent"))
        with self.assertRaisesRegex(AssertionError, "missing anchor"):
            self.expand(book)

    def test_reference_destinations_are_checked(self):
        for target, error in [("missing.md", "missing link target"), ("b-block.md#absent", "missing anchor")]:
            text = f"[x][ref]\n\n[ref]: <{target}>\n"
            with self.assertRaisesRegex(AssertionError, error):
                pages.validate(text, "concepts/parts/a-item.md", self.src, {})

    def test_source_root_relative_links_are_rejected(self):
        for url in ("/missing.html", "%2Fmissing.html"):
            for text in (f"[x]({url})", f"[x][ref]\n\n[ref]: {url}\n"):
                with self.assertRaisesRegex(AssertionError, "root-relative link"):
                    pages.validate(text, "concepts/parts/a-item.md", self.src, {})

    def test_links_in_code_are_not_checked(self):
        text = "```markdown\n[example](missing.md)\n```\n\nInline `[x](gone.md)` code.\n"
        pages.validate(text, "concepts/parts/a-item.md", self.src, {})

    def test_existing_targets_outside_the_book_are_not_linked_or_included(self):
        src = self.src / "book"
        src.mkdir()
        (self.src / "outside.md").write_text("# Outside\n")
        for text in ("[page](%2e%2e/outside.md)", "[ref]: <../outside.md>", "{{#include ../outside.md}}",
                     "{{#rustdoc_include  ../outside.md}}", "{{#playground ../outside.md editable no_run}}",
                     "{{#playpen ../outside.md}}", "{{#include ../outside.md extra}}"):
            with self.subTest(text=text), self.assertRaisesRegex(AssertionError, "outside the book"):
                pages.validate(text, "chapter.md", src, {})

    def test_file_directives_use_the_first_argument_and_the_original_path(self):
        (self.src / "example.rs").write_text("// ANCHOR: demo\n// ANCHOR_END: demo\n")
        (self.src / "folder").mkdir()
        pages.validate("{{#include folder/../example.rs:demo}}", "chapter.md", self.src, {})
        for prefix in ("example.rs/..", "folder/missing/../..", "missing/../folder/.."):
            with self.subTest(prefix=prefix), self.assertRaisesRegex(AssertionError, "missing include"):
                pages.validate("{{#include " + prefix + "/example.rs}}", "chapter.md", self.src, {})
        for directive in ("include example.rs:demo extra", "rustdoc_include example.rs:1:2 extra",
                          "playground example.rs editable no_run", "playpen example.rs ignore"):
            with self.subTest(directive=directive):
                pages.validate("{{#" + directive + "}}", "chapter.md", self.src, {})
                missing = directive.replace("example.rs", "missing/../example.rs")
                with self.assertRaisesRegex(AssertionError, "missing include"):
                    pages.validate("{{#" + missing + "}}", "chapter.md", self.src, {})
        (self.src / "absent.rs extra").touch()
        with self.assertRaisesRegex(AssertionError, "missing include"):
            pages.validate("{{#include absent.rs extra}}", "chapter.md", self.src, {})
        with self.assertRaisesRegex(AssertionError, "unquoted filename"):
            pages.validate('{{#include "example.rs"}}', "chapter.md", self.src, {})

    def test_targets_are_checked_after_following_symlinks(self):
        src = self.src / "book"
        src.mkdir()
        outside = self.src / "outside.md"
        outside.write_text("# Outside\n")
        try:
            (src / "alias.md").symlink_to(outside)
        except OSError as error:
            self.skipTest(str(error))
        for text in ("[link](alias.md)", "{{#include alias.md}}"):
            with self.subTest(text=text), self.assertRaisesRegex(AssertionError, "outside the book"):
                pages.validate(text, "chapter.md", src, {})

    def test_list_indented_fences_hide_code_and_expose_following_prose(self):
        text = (
            "# Real title\n\n"
            "- Item with fence:\n\n"
            "  ```markdown\n"
            "  # Not a heading\n"
            "  [not a link](missing.md)\n"
            "  ```\n\n"
            "- ```toml\n"
            "  # Still not a heading\n"
            "  [also not a link](missing.md)\n"
            "  ```\n\n"
            "1. ```markdown\n"
            "   # Ordered list fake heading\n"
            "   [ordered fake](missing.md)\n"
            "   ```\n\n"
            "## After list\n\n"
            "Inline `[ignored](missing.md)` still ignored.\n"
        )
        self.assertEqual(list(pages.headings(text)), [("Real title", "real-title"), ("After list", "after-list")])
        pages.validate(text, "concepts/parts/a-item.md", self.src, {})
        with self.assertRaisesRegex(AssertionError, "missing link target"):
            pages.validate(text + "\n[broken](missing.md)\n", "concepts/parts/a-item.md", self.src, {})

    def test_list_fence_closes_when_list_container_ends(self):
        text = (
            "- item\n"
            "  ```markdown\n"
            "  [in fence](missing.md)\n"
            "# Real heading after list\n"
        )
        self.assertEqual(list(pages.headings(text)), [("Real heading after list", "real-heading-after-list")])
        pages.validate(text, "concepts/parts/a-item.md", self.src, {})
        with self.assertRaisesRegex(AssertionError, "missing link target"):
            pages.validate(text + "[broken](missing.md)\n", "concepts/parts/a-item.md", self.src, {})

    def test_blockquoted_fences_and_quote_boundaries(self):
        text = (
            "> ```markdown\n"
            "> # Not a heading\n"
            "> [not a link](missing.md)\n"
            ">```\n\n"
            "> - ```markdown\n"
            ">   # Nested fake heading\n"
            ">   [nested fake](missing.md)\n"
            ">   ```\n\n"
            "> ```text\n"
            "> [ends at quote boundary](missing.md)\n"
            "# After quote\n"
        )
        self.assertEqual(list(pages.headings(text)), [("After quote", "after-quote")])
        pages.validate(text, "concepts/parts/a-item.md", self.src, {})
        with self.assertRaisesRegex(AssertionError, "missing link target"):
            pages.validate(text + "\n[broken](missing.md)\n", "concepts/parts/a-item.md", self.src, {})

    def test_nested_and_longer_fences_require_matching_closer(self):
        text = (
            "# Outer\n\n"
            "````markdown\n"
            "```\n"
            "# Inside inner backticks\n"
            "[inside inner](missing.md)\n"
            "```\n"
            "~~~~\n"
            "# After tildes still inside\n"
            "[after tildes](missing.md)\n"
            "````\n\n"
            "~~~markdown\n"
            "```\n"
            "# Inside tilde fence\n"
            "[inside tilde](missing.md)\n"
            "```rust\n"
            "~~~\n\n"
            "```markdown\n"
            "```rust\n"
            "# Closing fence with info string does not close\n"
            "[still fenced](missing.md)\n"
            "```\n\n"
            "## After nested\n"
        )
        self.assertEqual(list(pages.headings(text)), [("Outer", "outer"), ("After nested", "after-nested")])
        pages.validate(text, "concepts/parts/a-item.md", self.src, {})
        with self.assertRaisesRegex(AssertionError, "missing link target"):
            pages.validate(text + "\n[broken](missing.md)\n", "concepts/parts/a-item.md", self.src, {})

    def test_indented_code_and_backtick_info_string_do_not_open_fences(self):
        text = "    ```\n# After indented code\n\n```foo`bar\n## After inline backticks\n"
        self.assertEqual(list(pages.headings(text)),
                         [("After indented code", "after-indented-code"),
                          ("After inline backticks", "after-inline-backticks")])
        with self.assertRaisesRegex(AssertionError, "missing link target"):
            pages.validate(text + "\n[broken](missing.md)\n", "concepts/parts/a-item.md", self.src, {})

    def test_titled_inline_links_are_checked(self):
        pages.validate('[x](b-block.md#landing "Landing")', "concepts/parts/a-item.md", self.src, {})
        with self.assertRaisesRegex(AssertionError, "missing link target"):
            pages.validate('[x](missing.md "Gone")', "concepts/parts/a-item.md", self.src, {})

    def test_heading_slugs_keep_unicode_letters_like_mdbook(self):
        text = "# Café guide\n\n## Rüstung\n\n# Straße\n\n# 東京\n\n# Plain heading\n"
        found = list(pages.headings(text))
        self.assertEqual(found, [
            ("Café guide", "café-guide"),
            ("Rüstung", "rüstung"),
            ("Straße", "straße"),
            ("東京", "東京"),
            ("Plain heading", "plain-heading"),
        ])

    def test_explicit_heading_ids_are_untouched(self):
        self.assertEqual(list(pages.headings("# Café guide {#custom-id}\n")),
                         [("Café guide", "custom-id")])

    def test_atx_closing_hashes_and_indentation_match_mdbook(self):
        for line in ("## Landing", "## Landing ##", "  ## Landing", "   ## Landing   ###   "):
            with self.subTest(line=line):
                self.assertEqual(list(pages.headings(line + "\n")), [("Landing", "landing")])
        # Four spaces is an indented code block, not a heading.
        self.assertEqual(list(pages.headings("    ## Landing\n")), [])
        # A hash inside the title is not a closing sequence; one after whitespace is.
        self.assertEqual(list(pages.headings("## C# notes ##\n## Landing #tag\n## Café ##\n")),
                         [("C# notes", "c-notes"), ("Landing #tag", "landing-tag"), ("Café", "café")])
        # Explicit IDs survive a closing sequence on either side of them.
        self.assertEqual(list(pages.headings("## Landing ## {#custom}\n## Dock {#dock} ##\n")),
                         [("Landing", "custom"), ("Dock", "dock")])
        # Duplicates count across the equivalent forms, and fenced examples stay hidden.
        text = "# Duplicate\n# Duplicate ##\n  # Duplicate\n\n```\n## Fenced ##\n```\n"
        self.assertEqual([slug for _, slug in pages.headings(text)],
                         ["duplicate", "duplicate-1", "duplicate-2"])

    def test_existing_ascii_slugs_are_byte_identical(self):
        text = "# Hello, World!\n\n## foo_bar-baz 42\n\n# Duplicate\n\n# Duplicate\n"
        self.assertEqual([slug for _, slug in pages.headings(text)],
                         ["hello-world", "foo_bar-baz-42", "duplicate", "duplicate-1"])

    def test_unicode_fragment_links_are_accepted_but_folded_ones_rejected(self):
        (self.src / "concepts/parts/b-block.md").write_text("# Café guide\n", encoding="utf-8")
        link = "concepts/parts/a-item.md"
        for fragment in ("café-guide", "caf%C3%A9-guide"):
            pages.validate(f"[x](b-block.md#{fragment})", link, self.src, {})
        with self.assertRaisesRegex(AssertionError, "missing anchor"):
            pages.validate("[x](b-block.md#cafe-guide)", link, self.src, {})

    def test_explicit_heading_ids_are_anchors(self):
        (self.src / "concepts/parts/b-block.md").write_text("# Block parts\n\n## Landing {#custom}\n")
        pages.validate("[x](b-block.md#custom)", "concepts/parts/a-item.md", self.src, {})
        with self.assertRaisesRegex(AssertionError, "missing anchor"):
            pages.validate("[x](b-block.md#landing-custom)", "concepts/parts/a-item.md", self.src, {})

    def test_missing_compiled_include_anchor_fails(self):
        (self.src / "code.rs").write_text("// ANCHOR: present\n// ANCHOR_END: present\n")
        text = "{{#include ../../code.rs:missing}}"
        with self.assertRaisesRegex(AssertionError, "missing include anchor"):
            pages.validate(text, "concepts/parts/a-item.md", self.src, {})

    def test_rendered_unicode_anchor_in_utf8_files(self):
        src = self.src / "source"
        output = self.src / "html"
        src.mkdir()
        output.mkdir()
        (src / "index.md").touch()
        (output / "index.html").write_text('<a href="guide.html#caf%C3%A9">Guide</a>', encoding="utf-8")
        (output / "guide.html").write_text('<h1 id="café">Café</h1>', encoding="utf-8")
        pages.check_html(output, src)

    def test_rendered_links_must_stay_in_the_book(self):
        output = self.src / "html"
        path = output / "concepts/parts.html"
        path.parent.mkdir(parents=True)
        for href, error in [("/missing.html", "root-relative link"),
                            ("%2Fmissing.html", "root-relative link"),
                            ("missing.html", "missing rendered link"),
                            ("../../../outside.html", "missing rendered link"),
                            ("#absent", "missing rendered anchor")]:
            path.write_text(f'<a href="{href}">x</a>')
            with self.assertRaisesRegex(AssertionError, error):
                pages.check_html(output, self.src / "concepts/..")


class BookIncludes(unittest.TestCase):
    """The checked-in book: what a page or a hook note quotes is there and may be quoted."""

    def test_every_page_quotes_what_the_book_accepts(self):
        for page in sorted(pages.SRC.rglob("*.md")):
            quotes = "\n".join(m[0] for m in pages.FILE_DIRECTIVE.finditer(page.read_text(encoding="utf-8")))
            with self.subTest(page=page.name):
                pages.validate(quotes, page.relative_to(pages.SRC).as_posix(), pages.SRC, {})

    def test_every_hook_note_quotes_code_that_exists(self):
        # Notes render as one chapter, reference/hook-notes.md, so their paths start there.
        chapter = pages.SRC / "reference"
        for hook in sorted((pages.ROOT / "crates/horizon-mod-vocab/src/hooks").glob("*.rs")):
            for match in pages.FILE_DIRECTIVE.finditer(hook.read_text(encoding="utf-8")):
                name, _, anchor = match[2].partition(":")
                with self.subTest(hook=hook.name):
                    anchors = re.findall(r"ANCHOR: (\S+)", (chapter / name).read_text(encoding="utf-8"))
                    self.assertIn(anchor, anchors)


if __name__ == "__main__":
    unittest.main()
