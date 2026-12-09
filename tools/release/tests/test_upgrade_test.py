"""Unit tests for the upgrade gate's format checks, probe sentinel, and auto-mode guards. No engine or TUI."""

import argparse
import contextlib
import io
import json
import os
from pathlib import Path
import re
import sqlite3
import stat
import sys
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import upgrade_test as upgrade

V8 = Path(__file__).resolve().parents[3] / 'crates/host-play/src/local_state/version_eight.sql'
SQLITE_RECEIPT = 'bank hints: saved rows=1 why=close path=/home/x/.274bot/state/state.sqlite3\n'
LEGACY_RECEIPT = 'bank hints: saved rows=1 why=close to bank-hints/local-289/alice.json\n'
OPENED = 'bank memory observed rows=1\n'
BANK_ROWS = bytes.fromhex('0000017b00000007')


class ScopedWriterState(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.work = Path(tmp.name)
        self.state = upgrade.fresh_home(self.work)
        path = self.state / upgrade.DATABASE
        path.parent.mkdir()
        (self.state / upgrade.VAULT).write_bytes(b'274VAULT\x02' + b'v' * 80)
        self.db = sqlite3.connect(path)
        self.addCleanup(self.db.close)
        self.db.executescript(V8.read_text())
        self.db.executescript('''
            INSERT INTO server_profile VALUES ('local-289', 'local-289', 0, 289, 'tcp',
                CAST('"served"' AS BLOB), 'vault-289', NULL, 0);
            INSERT INTO import_ledger VALUES ('server-presets', 'local-289', NULL, 'removed', 'none', '');
            INSERT INTO vault_binding VALUES ('local-289', 'vault-289', 'import', 1, 0, 274000001);
            INSERT INTO profile_row VALUES (1, 'local-289', 'alice', 'alice', 1, 'active', 274000001);
            INSERT INTO loadout_head VALUES ('operator-presets', x'0000000000000001', NULL, 0, 0);
        ''')
        self.db.executemany('INSERT INTO profile_setting VALUES (1, ?, ?, ?)', [
            ('', 0, b'{"auto_'), ('', 1, b'login":true}'),
            ('bag:probe', 0, b'{"mode":'), ('bag:probe', 1, b'"saved"}'),
        ])
        self.db.execute('INSERT INTO preference_document VALUES (1, ?)', (json.dumps({
            'nav': {'pause_script_on_manual_walk_abort': False}, 'session_log_file': True,
        }).encode(),))
        self.set_carry(b'{"carry":[["Lobster",7]]}')
        self.db.execute("INSERT INTO operator_script_card VALUES ('file:UpgradeProbe', ?)",
                        (b'{"mode":"shared"}',))
        self.db.execute("INSERT INTO bank_hint (profile, account, revision, content, version, observed_at, rows)"
                        " VALUES ('local-289', 'alice', 289, 'test-content', x'0000000000000001', 101, ?)",
                        (BANK_ROWS,))
        self.db.execute("INSERT INTO script_runtime_settings VALUES"
                        " ('local-289', 'alice', 289, 'test-content', x'0000000000000001', ?, zeroblob(32), 0)",
                        (json.dumps({'rows': [{'namespace': 'UpgradeProbe', 'key': 'sentinel',
                                               'raw': upgrade.RAW}]}).encode(),))
        self.db.commit()
        logs = self.state / 'logs'
        logs.mkdir()
        self.log = logs / 'session-test.log'
        self.log.write_text(OPENED + LEGACY_RECEIPT)

    def set_carry(self, body):
        self.db.execute("DELETE FROM loadout_row")
        self.db.execute("INSERT INTO loadout_row (store, position, chunk, name, body) VALUES ('operator-presets', 0, 0, 'upgrade', ?)", (body,))
        self.db.commit()

    def check_database(self):
        return upgrade.check_database(self.state, 'local-289', 'alice', 100)


class CarryAndBankFormats(ScopedWriterState):
    def test_schema_pairs_and_legacy_objects_both_carry_the_lobster(self):
        for body in (b'{"carry":[["Lobster",7]]}', b'{"carry":[{"item":"Lobster","qty":7}]}'):
            with self.subTest(body=body):
                self.set_carry(body)
                self.assertEqual(self.check_database(), (BANK_ROWS, 101))

    def test_carry_with_wrong_quantity_or_item_is_rejected(self):
        for body in (b'{"carry":[["Lobster",6]]}', b'{"carry":[{"item":"Lobster","qty":6}]}',
                     b'{"carry":[["Shark",7]]}'):
            with self.subTest(body=body):
                self.set_carry(body)
                with self.assertRaisesRegex(upgrade.Failure, 'missing upgrade loadout or carry quantity'):
                    self.check_database()

    def test_shared_card_is_required_only_when_the_operator_sets_it(self):
        self.db.execute('DELETE FROM operator_script_card')
        self.db.commit()
        with self.assertRaisesRegex(upgrade.Failure, 'missing shared card override'):
            self.check_database()
        self.assertEqual(upgrade.check_database(self.state, 'local-289', 'alice', 100, shared_card=False),
                         (BANK_ROWS, 101))

    def test_sqlite_and_legacy_close_receipts_are_both_accepted(self):
        cases = [(OPENED + SQLITE_RECEIPT, (True, True)), (OPENED + LEGACY_RECEIPT, (True, True)),
                 (OPENED, (True, False)), (SQLITE_RECEIPT, (False, True)),
                 (OPENED + LEGACY_RECEIPT.replace('alice', 'bob'), (True, False)),
                 (OPENED + LEGACY_RECEIPT.replace(' why=close ', ' why=open '), (True, False)),
                 (OPENED + 'bank hints: saved rows=1 why=close path=/x/other.sqlite3\n', (True, False))]
        for text, expected in cases:
            with self.subTest(text=text):
                self.assertEqual(upgrade.bank_receipts(text.splitlines(True), 'local-289', 'alice'), expected)

    def test_writer_gate_passes_on_the_sqlite_close_receipt(self):
        self.log.write_text(OPENED + SQLITE_RECEIPT)
        self.assertEqual(upgrade.check_writer(self.state, 'local-289', 'alice', 100, schema=8),
                         'bank hints: loaded rows=1 observed_at_unix=101')
        self.log.write_text(OPENED)
        with self.assertRaisesRegex(upgrade.Failure, 'durable close observation'):
            upgrade.check_writer(self.state, 'local-289', 'alice', 100, schema=8)


class ProbeSentinel(unittest.TestCase):
    def test_gate_reads_the_probe_literal_that_the_probe_seeds(self):
        source = upgrade.PROBE.read_text()
        self.assertEqual(upgrade.probe_sentinel(upgrade.PROBE), upgrade.RAW)
        self.assertRegex(source, r"SettingsStore\.save\('UpgradeProbe', 'sentinel', SENTINEL\)")

    def test_sentinel_must_be_declared_exactly_once(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / 'probe.ts'
            path.write_text("export const SENTINEL = 'a b';\n")
            self.assertEqual(upgrade.probe_sentinel(path), 'a b')
            for text in ("export const SENTINEL = 'a';\nexport const SENTINEL = 'b';\n", 'const x = 1;\n'):
                path.write_text(text)
                with self.assertRaisesRegex(upgrade.Failure, 'exactly one SENTINEL'):
                    upgrade.probe_sentinel(path)

    def test_staged_catalog_carries_the_probe_and_its_registration(self):
        with tempfile.TemporaryDirectory() as tmp:
            home = Path(tmp)
            upgrade.stage_fixtures(home)
            scripts = home / 'upgrade-catalog/src/bot/scripts'
            self.assertEqual((scripts / 'UpgradeProbe.ts').read_bytes(), upgrade.PROBE.read_bytes())
            self.assertEqual((home / 'UpgradeProbe.ts').read_bytes(), upgrade.PROBE.read_bytes())
            self.assertIn("name: 'UpgradeCatalog'", (scripts / 'index.ts').read_text())
            self.assertIn('tick = function', (home / 'BankTouch.luau').read_text())


class AutoArguments(unittest.TestCase):
    BASE = ['auto', '--shipped', 'old-tui', '--candidate', 'new-tui', '--shipped-sha256', 'a' * 64,
            '--cache', 'cache', '--work', 'work']
    VERSIONS = ['--writer-version', '0.3.0', '--reader-version', '0.3.1']

    def test_auto_needs_no_accounts_panel_or_engine_path_on_the_command_line(self):
        args = upgrade.parser().parse_args([*self.BASE, *self.VERSIONS])
        self.assertEqual(args.mode, 'auto')
        self.assertIsNone(args.account_prefix)
        self.assertEqual(args.shipped, Path('old-tui'))
        self.assertFalse(hasattr(args, 'panel_sha256'))

    def test_auto_requires_the_shipped_checksum(self):
        with contextlib.redirect_stderr(io.StringIO()) as stderr, self.assertRaises(SystemExit):
            upgrade.parser().parse_args([arg for arg in [*self.BASE, *self.VERSIONS]
                                         if arg not in ('--shipped-sha256', 'a' * 64)])
        self.assertIn('--shipped-sha256', stderr.getvalue())

    def test_control_and_live_keep_their_arguments(self):
        control = upgrade.parser().parse_args(['control', '--binary', 'b', '--snapshot', 's', '--pass-file', 'p',
                                               '--crc-file', 'c', '--account', 'alice', '--cache', 'k', '--work', 'w'])
        self.assertEqual((control.mode, control.account), ('control', 'alice'))
        live = upgrade.parser().parse_args([
            'live', '--shipped', 'o', '--shipped-panel', 'p', '--candidate', 'n', '--shipped-sha256', 'x',
            '--writer-version', '0.3.0', '--reader-version', '0.3.1',
            '--panel-sha256', 'y', '--account', 'a', '--shared-account', 'b', '--cache', 'k', '--work', 'w'])
        self.assertEqual((live.mode, live.shared_account), ('live', 'b'))


class RecordingPane(upgrade.AutoPane):
    """An AutoPane that records keys instead of driving tmux."""

    def __init__(self, release):
        self.keys = release.keys
        self.sent = []

    def key(self, *keys):
        self.sent.extend(keys)

    def until(self, *unused):
        return ''

    def screen(self):
        return ''

    def type_text(self, text):
        self.sent.append(text)


def sweep(pane):
    return [key for key in pane.sent if re.fullmatch(r'F\d', key)]


class ReleaseKeys(unittest.TestCase):
    PAIRS = (('0.3.0', '0.3.1'), ('0.3.1', '0.3.2'))

    def parse(self, writer, reader):
        return upgrade.parser().parse_args([*AutoArguments.BASE, '--writer-version', writer,
                                            '--reader-version', reader])

    def test_a_pane_presses_the_keys_its_release_binds(self):
        for version, bot, map_ in (('0.3.1', 'F3', 'F4'), ('0.3.2', 'F4', 'F6')):
            with self.subTest(version=version), mock.patch.object(upgrade.time, 'sleep'):
                pane = RecordingPane(upgrade.RELEASES[version])
                upgrade.auto_teleport(pane)
                self.assertEqual(sweep(pane), [bot, map_, bot])
                pane = RecordingPane(upgrade.RELEASES[version])
                pane.saved_ui('Lobster:7')
                pane.script_pane()
                pane.create_profile('alice', 'pw')
                self.assertEqual(sweep(pane), [bot, 'F5', 'F2'])

    def test_writer_and_reader_panes_take_their_own_release_and_the_writer_schema(self):
        for writer, reader in self.PAIRS:
            with self.subTest(writer=writer, reader=reader):
                args = self.parse(writer, reader)
                args.shared_account, args.account = 'bob', 'alice'
                with mock.patch.multiple(upgrade, Pane=mock.DEFAULT, check_preserved=mock.DEFAULT,
                                         saved_snapshot=mock.DEFAULT, check_writer=mock.DEFAULT) as fake, \
                        mock.patch.object(upgrade.subprocess, 'run'):
                    upgrade.writer_phase('sock', args, Path('state'), Path('work'), b'pw', 0)
                    self.assertEqual(fake['Pane'].call_args.kwargs['release'], upgrade.RELEASES[writer])
                    self.assertEqual(fake['check_writer'].call_args.kwargs['schema'], upgrade.RELEASES[writer].schema)
                    upgrade.reader_phase('sock', args, Path('state'), Path('work'), b'pw', hint='h', label='l')
                    self.assertEqual(fake['Pane'].call_args.kwargs['release'], upgrade.RELEASES[reader])
                    self.assertEqual(fake['saved_snapshot'].call_args.args,
                                     (Path('state'), upgrade.RELEASES[writer].schema))

    def test_the_upgrade_from_0_3_1_drives_the_writer_and_the_reader_with_different_sweeps(self):
        args = self.parse('0.3.1', '0.3.2')
        self.assertNotEqual(args.writer.keys, args.reader.keys)
        self.assertEqual((args.writer.keys.bot, args.reader.keys.bot), ('F3', 'F4'))
        self.assertEqual(args.writer.schema, args.reader.schema)

    def test_an_unknown_or_missing_release_is_refused(self):
        for extra in (['--writer-version', '0.2.9', '--reader-version', '0.3.2'], ['--writer-version', '0.3.1']):
            with self.subTest(extra=extra), contextlib.redirect_stderr(io.StringIO()) as stderr:
                with self.assertRaises(SystemExit):
                    upgrade.parser().parse_args([*AutoArguments.BASE, *extra])
                self.assertRegex(stderr.getvalue(), r'unknown release 0\.2\.9|--reader-version')


class ProducerAndEnvironment(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.work = Path(tmp.name)
        self.shipped = self.work / 'shipped'
        self.candidate = self.work / 'candidate'
        self.shipped.write_bytes(b'old release')
        self.candidate.write_bytes(b'new release')
        self.sha = upgrade.digest(self.shipped)

    def args(self, **overrides):
        values = dict(shipped=self.shipped, candidate=self.candidate, shipped_sha256=self.sha,
                      account_prefix=None, work=self.work / 'run')
        values.update(overrides)
        return argparse.Namespace(**values)

    def test_producer_must_match_the_package_checksum_and_candidate_must_differ(self):
        with mock.patch.dict(os.environ, {}, clear=False):
            os.environ.pop('RS2B0T', None)
            self.assertEqual(upgrade.require_producer(self.args())[0], self.sha)
            with self.assertRaisesRegex(upgrade.Failure, 'incorrect producer'):
                upgrade.require_producer(self.args(shipped_sha256='0' * 64))
            self.candidate.write_bytes(b'old release')
            with self.assertRaisesRegex(upgrade.Failure, 'identical candidate'):
                upgrade.require_producer(self.args())

    def test_auto_refuses_before_creating_anything_without_an_engine_dir(self):
        self.candidate.write_bytes(b'new release')
        (self.work / 'run').mkdir()
        with mock.patch.dict(os.environ, {}, clear=False):
            os.environ.pop('ENGINE_DIR', None)
            os.environ.pop('RS2B0T', None)
            with self.assertRaisesRegex(upgrade.Failure, 'set ENGINE_DIR'):
                upgrade.auto(self.args(), self.work / 'run')
        self.assertEqual(list((self.work / 'run').iterdir()), [])

    def test_pane_environment_inherits_engine_dir_only_when_present(self):
        state = self.work / 'home' / '.274bot'
        with mock.patch.dict(os.environ, {'ENGINE_DIR': '/engine/289'}):
            self.assertEqual(upgrade.pane_env(state), [f'HOME={self.work / "home"}', 'ENGINE_DIR=/engine/289'])
        with mock.patch.dict(os.environ, {}):
            os.environ.pop('ENGINE_DIR', None)
            self.assertEqual(upgrade.pane_env(state), [f'HOME={self.work / "home"}'])

    def test_accounts_are_lowercase_and_distinct(self):
        self.assertTrue(upgrade.distinct_accounts('u1a', 'u1b'))
        for first, second in [('u1a', 'u1a'), ('U1a', 'u1b'), ('u1-a', 'u1b'), ('', 'u1b')]:
            with self.subTest(first=first, second=second):
                self.assertFalse(upgrade.distinct_accounts(first, second))


class PanelFailureReporting(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.work = Path(tmp.name)
        self.state = upgrade.fresh_home(self.work)
        self.cache = self.work / 'cache'
        self.cache.mkdir()

    def panel(self, body):
        path = self.work / 'panel'
        path.write_text('#!/bin/sh\n' + body)
        path.chmod(path.stat().st_mode | stat.S_IXUSR)
        return argparse.Namespace(shipped_panel=path, cache=self.cache)

    def test_failed_panel_reports_its_exit_status_and_stderr(self):
        args = self.panel("echo 'profile locked' >&2\nexit 3\n")
        with self.assertRaisesRegex(upgrade.Failure, r'exited 3: profile locked'):
            upgrade.configure_panel(args, self.state, b'pw', 'upgrade-289')

    def test_panel_inherits_engine_dir_from_the_caller(self):
        args = self.panel('printf %s "$ENGINE_DIR" > "$HOME/engine.txt"\n')
        with mock.patch.dict(os.environ, {'ENGINE_DIR': '/engine/289'}):
            upgrade.configure_panel(args, self.state, b'pw', 'upgrade-289')
        self.assertEqual((self.state.parent / 'engine.txt').read_text(), '/engine/289')


if __name__ == '__main__':
    unittest.main()
