"""Private-doc-comment self-tests for `tools/ci/comment_policy.py`."""

from __future__ import annotations

import unittest

from comment_policy import TAGS
from test_comment_policy import violation_lines


class DocTests(unittest.TestCase):
    def test_public_doc_comments_are_allowed(self) -> None:
        source = (
            "/// doc\n//! inner\n/** block doc */\n/*! inner block */\n"
            "/**\n * multi\n */\npub fn f() {}\n"
        )
        self.assertEqual(violation_lines(source), [])

    def test_private_doc_comments_are_flagged(self) -> None:
        self.assertEqual(violation_lines("/// doc\nfn f() {}\n"), [1])
        self.assertEqual(violation_lines("/// doc\nstruct S;\n"), [1])
        self.assertEqual(violation_lines("/// doc\nenum E { A }\n"), [1])
        self.assertEqual(violation_lines("/// doc\nconst X: u8 = 1;\n"), [1])
        self.assertEqual(violation_lines("/// doc\nstatic X: u8 = 1;\n"), [1])
        self.assertEqual(violation_lines("/// doc\ntype T = u8;\n"), [1])
        self.assertEqual(violation_lines("/// doc\nmod m {}\n"), [1])
        self.assertEqual(violation_lines("/// doc\nx: u8,\n"), [1])
        self.assertEqual(violation_lines("/// doc\n"), [1])
        self.assertEqual(violation_lines("/// doc\nuse std::fmt;\n"), [1])
        self.assertEqual(violation_lines("/// doc\nimpl Foo {}\n"), [])
        self.assertEqual(violation_lines("/// doc\nmacro_rules! m {}\n"), [])

    def test_visibility_scopes_are_public(self) -> None:
        for vis in ("pub", "pub(crate)", "pub(super)", "pub(in crate::a)"):
            with self.subTest(vis=vis):
                self.assertEqual(violation_lines(f"/// doc\n{vis} fn f() {{}}\n"), [])

    def test_attributes_between_doc_and_item_are_skipped(self) -> None:
        self.assertEqual(violation_lines("/// doc\n#[allow(dead_code)]\npub fn f() {}\n"), [])
        self.assertEqual(violation_lines("/// doc\n#[allow(dead_code)]\nfn f() {}\n"), [1])
        self.assertEqual(violation_lines("/// doc\n\n\n#[derive(Debug)]\nfn f() {}\n"), [1])

    def test_test_functions_and_test_files_are_flagged(self) -> None:
        self.assertEqual(violation_lines("/// doc\n#[test]\nfn t() {}\n"), [1])
        self.assertEqual(violation_lines("/// doc\nfn t() {}\n", "crates/a/tests/x.rs"), [1])
        self.assertEqual(violation_lines("/// doc\npub fn t() {}\n", "crates/a/tests/x.rs"), [1])
        self.assertEqual(violation_lines("/// SAFETY: ok\nfn t() {}\n", "crates/a/tests/x.rs"), [])

    def test_mandatory_doc_comments_survive_on_private_items(self) -> None:
        for tag in TAGS:
            with self.subTest(tag=tag):
                self.assertEqual(violation_lines(f"/// {tag}: reason\nfn f() {{}}\n"), [])
        self.assertEqual(violation_lines("/// per Foo.ts:12\nfn f() {}\n"), [])
        self.assertEqual(violation_lines("/// see engine/src/x\nfn f() {}\n"), [])

    def test_four_slashes_is_not_doc(self) -> None:
        self.assertEqual(violation_lines("//// banner\n"), [1])

    def test_empty_and_triple_star_block_are_not_doc(self) -> None:
        self.assertEqual(violation_lines("/**/\n"), [1])
        self.assertEqual(violation_lines("/*** banner ***/\n"), [1])

    def test_doc_marker_in_string_is_not_a_comment(self) -> None:
        self.assertEqual(violation_lines('let s = "/// x";\n'), [])

    def test_pub_enum_and_pub_trait_members_are_public(self) -> None:
        pub_enum = (
            "/// outer\n"
            "pub enum E {\n"
            "    /// unit variant\n"
            "    A,\n"
            "    /// struct variant\n"
            "    B {\n"
            "        /// field\n"
            "        x: u8,\n"
            "    },\n"
            "}\n"
        )
        self.assertEqual(violation_lines(pub_enum), [])
        priv_enum = "enum E {\n    /// variant\n    A,\n}\n"
        self.assertEqual(violation_lines(priv_enum), [2])
        pub_trait = (
            "/// outer\n"
            "pub trait T {\n"
            "    /// method\n"
            "    fn f(&self) {\n"
            "        /// inner private\n"
            "        fn inner() {}\n"
            "    }\n"
            "}\n"
        )
        self.assertEqual(violation_lines(pub_trait), [5])
