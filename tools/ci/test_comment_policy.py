"""Self-tests for `tools/ci/comment_policy.py`."""

from __future__ import annotations

import contextlib
import io
import tempfile
import unittest
from pathlib import Path

from comment_policy import (
    TAGS,
    LexError,
    collect_rust_files,
    find_violations,
    run_check,
    run_strip,
    scan_comments,
    strip_text,
)


def violation_lines(source: str) -> list[int]:
    return [group.line for group in find_violations(source)]


class LexerTests(unittest.TestCase):
    def test_comment_markers_inside_literals_are_not_comments(self) -> None:
        source = (
            'let a = "// not";\n'
            'let b = "/* not */";\n'
            'let c = b"// not";\n'
            'let d = c"// not";\n'
            'let e = r"// not";\n'
            'let f = r#"// "quoted" /* not"#;\n'
            'let g = br#"// not"#;\n'
            'let h = cr##"// "# not"##;\n'
            "let i = '/';\n"
            "let j = '\\'';\n"
            "let k = b'/';\n"
            "fn l<'a>(x: &'a str) -> &'a str { x }\n"
            'let m = "esc \\" // still string";\n'
            'let n = "multi\nline // still string\n";\n'
        )
        self.assertEqual(scan_comments(source), [])

    def test_comment_after_literals_is_found(self) -> None:
        source = 'let a = "x"; // real\nlet b = \'/\'; // real\nlet c = r#"y"#; // real\n'
        self.assertEqual(violation_lines(source), [1, 2, 3])

    def test_lifetime_does_not_swallow_following_comment(self) -> None:
        source = "fn f<'a>(x: &'a str) {} // trailing\n"
        self.assertEqual(violation_lines(source), [1])

    def test_nested_block_comments(self) -> None:
        source = "/* a /* b */ still comment */ let x = 1; // after\n"
        comments = scan_comments(source)
        self.assertEqual([comment.text for comment in comments][0], "/* a /* b */ still comment */")
        self.assertEqual(len(comments), 2)
        self.assertEqual(violation_lines(source), [1, 1])

    def test_unterminated_block_comment_is_an_error(self) -> None:
        with self.assertRaises(LexError):
            scan_comments("/* open\n")

    def test_crlf_line_comment_excludes_carriage_return(self) -> None:
        comments = scan_comments("let a = 1; // x\r\nlet b = 2;\r\n")
        self.assertEqual(comments[0].text, "// x")


class DocTests(unittest.TestCase):
    def test_doc_comments_are_allowed(self) -> None:
        source = (
            "/// doc\n//! inner\n/** block doc */\n/*! inner block */\n"
            "/**\n * multi\n */\nfn f() {}\n"
        )
        self.assertEqual(violation_lines(source), [])

    def test_four_slashes_is_not_doc(self) -> None:
        self.assertEqual(violation_lines("//// banner\n"), [1])

    def test_empty_and_triple_star_block_are_not_doc(self) -> None:
        self.assertEqual(violation_lines("/**/\n"), [1])
        self.assertEqual(violation_lines("/*** banner ***/\n"), [1])

    def test_doc_marker_in_string_is_not_a_comment(self) -> None:
        self.assertEqual(violation_lines('let s = "/// x";\n'), [])


class MandatoryTests(unittest.TestCase):
    def test_safety_block_with_continuations(self) -> None:
        source = (
            "// SAFETY: the pointer is valid\n"
            "// because the caller checked it\n"
            "// and holds the lock.\n"
            "unsafe { f() }\n"
        )
        self.assertEqual(violation_lines(source), [])

    def test_safety_block_ends_at_blank_line(self) -> None:
        source = "// SAFETY: ok\n\n// narration\nfn f() {}\n"
        self.assertEqual(violation_lines(source), [3])

    def test_narration_directly_above_safety_is_flagged_alone(self) -> None:
        source = "// narrate\n// SAFETY: ok\nunsafe { f() }\n"
        self.assertEqual(violation_lines(source), [1])

    def test_explicit_tags(self) -> None:
        for tag in TAGS:
            with self.subTest(tag=tag):
                self.assertEqual(violation_lines(f"// {tag}: reason\nfn f() {{}}\n"), [])
        self.assertEqual(violation_lines("// TODO: later\n"), [1])
        self.assertEqual(violation_lines("// safety: lowercase\n"), [1])

    def test_engine_file_line_citations(self) -> None:
        for citation in (
            "PlayerOps.ts:448-452",
            "ClientGameProtRepository.ts:108-172",
            "foo.rs2:12",
            "Bar.java:9",
            "x.cs2:1",
            "mod.mjs:3",
        ):
            with self.subTest(citation=citation):
                self.assertEqual(violation_lines(f"// per {citation}\nfn f() {{}}\n"), [])

    def test_citation_in_second_line_of_block(self) -> None:
        source = "// the delay follows the script\n// Player.ts:10 resets it\nfn f() {}\n"
        self.assertEqual(violation_lines(source), [])

    def test_path_references(self) -> None:
        for reference in ("engine/src/x", "content/scripts", "src/lostcity/x", "rs2b0t tests"):
            with self.subTest(reference=reference):
                self.assertEqual(violation_lines(f"// see {reference}\n"), [])
        self.assertEqual(violation_lines("// see vendor/fr-client-rust/src\n"), [])

    def test_file_name_without_line_number_is_not_a_citation(self) -> None:
        self.assertEqual(violation_lines("// see Player.ts for details\n"), [1])

    def test_mandatory_block_comment(self) -> None:
        self.assertEqual(violation_lines("/* SAFETY: ok */\nfn f() {}\n"), [])
        self.assertEqual(violation_lines("/*\n * ENGINE: x\n */\nfn f() {}\n"), [])
        self.assertEqual(violation_lines("/* Player.ts:3 */\nfn f() {}\n"), [])

    def test_trailing_mandatory_comment(self) -> None:
        self.assertEqual(violation_lines("let x = 1; // ENGINE: tick order\n"), [])
        self.assertEqual(violation_lines("let x = f(); // Foo.ts:12\n"), [])


class DisallowedTests(unittest.TestCase):
    def test_narrating_standalone_and_trailing(self) -> None:
        source = "// narrate\nlet x = 1; // trailing\n// more\n// lines\nfn f() {}\n"
        self.assertEqual(violation_lines(source), [1, 2, 3])

    def test_banner_and_inline_block(self) -> None:
        source = "// ---------- section ----------\nlet x = /* inline */ 1;\n/* banner */\n"
        self.assertEqual(violation_lines(source), [1, 2, 3])

    def test_dead_code_and_untagged_todo(self) -> None:
        source = "// let x = 1;\n// TODO fix\n"
        self.assertEqual(violation_lines(source), [1])

    def test_multiline_block_comment_reports_start_line(self) -> None:
        self.assertEqual(violation_lines("fn f() {}\n/*\n narration\n*/\n"), [2])


class StripTests(unittest.TestCase):
    def strip(self, source: str) -> str:
        stripped, _ = strip_text(source)
        self.assertEqual(find_violations(stripped), [])
        self.assertEqual(strip_text(stripped), (stripped, 0))
        return stripped

    def test_standalone_lines_are_removed_cleanly(self) -> None:
        source = "fn a() {}\n\n// narrate\n// more\n\nfn b() {}\n"
        self.assertEqual(self.strip(source), "fn a() {}\n\nfn b() {}\n")

    def test_comment_directly_above_code(self) -> None:
        self.assertEqual(self.strip("// narrate\nfn a() {}\n"), "fn a() {}\n")

    def test_trailing_comment_keeps_code_and_newline(self) -> None:
        self.assertEqual(self.strip("let x = 1; // why\nlet y = 2;\n"), "let x = 1;\nlet y = 2;\n")
        self.assertEqual(self.strip("let x = 1;   // why"), "let x = 1;")

    def test_inline_block_comment_does_not_glue_tokens_or_double_space(self) -> None:
        self.assertEqual(self.strip("let x = /* a */ 1;\n"), "let x = 1;\n")
        self.assertEqual(self.strip("let/* a */x = 1;\n"), "let x = 1;\n")

    def test_multiline_block_comment_removed(self) -> None:
        source = "fn a() {}\n/*\n * banner\n */\nfn b() {}\n"
        self.assertEqual(self.strip(source), "fn a() {}\nfn b() {}\n")

    def test_mandatory_and_doc_comments_survive_verbatim(self) -> None:
        source = (
            "//! crate doc\n"
            "// narrate\n"
            "/// doc\n"
            "fn a() {\n"
            "    // SAFETY: valid\n"
            "    // for the call\n"
            "    unsafe { f() } // trailing\n"
            "    let n = 1; // Foo.ts:9\n"
            "}\n"
        )
        expected = (
            "//! crate doc\n"
            "/// doc\n"
            "fn a() {\n"
            "    // SAFETY: valid\n"
            "    // for the call\n"
            "    unsafe { f() }\n"
            "    let n = 1; // Foo.ts:9\n"
            "}\n"
        )
        self.assertEqual(self.strip(source), expected)

    def test_strings_with_comment_markers_untouched(self) -> None:
        source = 'let a = "// keep"; // drop\nlet b = r#"/* keep */"#;\n'
        self.assertEqual(self.strip(source), 'let a = "// keep";\nlet b = r#"/* keep */"#;\n')

    def test_no_double_blank_lines_and_no_leading_blank(self) -> None:
        self.assertEqual(self.strip("// a\n\nfn a() {}\n"), "fn a() {}\n")
        self.assertEqual(self.strip("fn a() {}\n\n// n\n\nfn b() {}\n"), "fn a() {}\n\nfn b() {}\n")

    def test_crlf_preserved(self) -> None:
        self.assertEqual(self.strip("// n\r\nlet x = 1; // t\r\n"), "let x = 1;\r\n")

    def test_adjacent_line_and_block_comment_groups(self) -> None:
        source = "fn a() {}\n\n// one\n/* two */\n\nfn b() {}\n"
        self.assertEqual(self.strip(source), "fn a() {}\n\nfn b() {}\n")


class CliTests(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        self.addCleanup(self.tmp.cleanup)
        silence = contextlib.redirect_stdout(io.StringIO())
        silence.__enter__()
        self.addCleanup(silence.__exit__, None, None, None)

    def write(self, relpath: str, text: str) -> Path:
        path = self.root / relpath
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8", newline="")
        return path

    def test_check_then_strip_then_check(self) -> None:
        bad = "// narrate\nfn a() {} // t\n// SAFETY: ok\nfn b() {}\n"
        path = self.write("crates/a/src/lib.rs", bad)
        self.assertEqual(run_check(self.root, []), 1)
        self.assertEqual(run_strip(self.root, []), 0)
        self.assertEqual(run_check(self.root, []), 0)
        self.assertEqual(path.read_text(encoding="utf-8"), "fn a() {}\n// SAFETY: ok\nfn b() {}\n")

    def test_skipped_directories_and_explicit_paths(self) -> None:
        bad = "// narrate\nfn a() {}\n"
        self.write("vendor/x/src/lib.rs", bad)
        self.write("crates/a/target/x.rs", bad)
        self.write("crates/script-js/schema/generated/g.rs", bad)
        self.write("crates/script-js/tests/upstream/u.rs", bad)
        self.write("crates/a/src/notes.txt", bad)
        self.write("other/o.rs", bad)
        self.assertEqual(run_check(self.root, []), 0)
        self.write("tools/t/src/main.rs", bad)
        self.assertEqual(run_check(self.root, []), 1)
        self.assertEqual(run_check(self.root, ["crates"]), 0)
        self.assertEqual(run_check(self.root, ["other"]), 1)

    def test_missing_explicit_path_is_an_error(self) -> None:
        with self.assertRaises(FileNotFoundError):
            collect_rust_files(self.root, ["nowhere"])
