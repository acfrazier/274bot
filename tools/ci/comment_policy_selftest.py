"""Runs the self-tests for `tools/ci/comment_policy.py`.

    python3 -B tools/ci/comment_policy_selftest.py

Exits 0 when every test passes and 1 otherwise.
"""

from __future__ import annotations

import sys
import unittest

import test_comment_policy
import test_comment_policy_cli
import test_comment_policy_docs


def main() -> int:
    suite = unittest.TestSuite(
        unittest.defaultTestLoader.loadTestsFromModule(module)
        for module in (test_comment_policy, test_comment_policy_cli, test_comment_policy_docs)
    )
    result = unittest.TextTestRunner(verbosity=1).run(suite)
    return 0 if result.wasSuccessful() else 1


if __name__ == "__main__":
    sys.exit(main())
