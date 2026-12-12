"""The upgrade gate requires committed SQLite data and a sealed vault."""

from contextlib import closing
import json
from pathlib import Path
import sqlite3
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import upgrade_test as upgrade

V9 = Path(__file__).resolve().parents[1] / 'fixtures/version_nine.sql'


class UpgradeEvidence(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.work = Path(tmp.name)
        self.state = upgrade.fresh_home(self.work)
        path = self.state / upgrade.DATABASE
        path.parent.mkdir()
        # A header stands in for the opaque encrypted bytes. The actual
        # release gate requires the candidate binary to authenticate them.
        (self.state / upgrade.VAULT).write_bytes(b'274VAULT\x02' + b'v' * 80)
        self.db = sqlite3.connect(path)
        self.addCleanup(self.db.close)
        self.db.executescript(V9.read_text())
        self.settings = {'auto_login': True, 'script_settings': {'probe': {'mode': 'saved'}}}
        self.db.executescript('''
            INSERT INTO server_profile VALUES ('local-289', 'local-289', 0, 289, 'tcp',
                CAST('"served"' AS BLOB), 'vault-289', NULL, 0);
            INSERT INTO seen_preset VALUES ('local-289');
            INSERT INTO vault_binding VALUES ('local-289', 'vault-289', 0, 274000001, NULL, NULL, NULL);
            INSERT INTO loadout_head VALUES ('operator-presets', x'0000000000000001', NULL, 0, 0);
        ''')
        self.db.execute(
            "INSERT INTO profile_row VALUES ('local-289', 'alice', 'alice', 274000001, ?)",
            (json.dumps(self.settings).encode(),),
        )
        self.db.execute('INSERT INTO preference_document VALUES (1, ?)', (json.dumps({
            'nav': {'pause_script_on_manual_walk_abort': False}, 'session_log_file': True,
        }).encode(),))
        self.db.executemany("INSERT INTO loadout_row VALUES ('operator-presets', 0, ?, ?, ?)", [
            (0, 'upgrade', b'{"carry":[{"item":"Lobster",'), (1, None, b'"qty":7}]}'),
        ])
        self.db.execute("INSERT INTO operator_script_card VALUES ('file:UpgradeProbe', ?)",
                        (b'{"mode":"shared"}',))
        self.db.execute("INSERT INTO bank_hint (profile, account, revision, content, version, observed_at, rows)"
                        " VALUES ('local-289', 'alice', 289, 'test-content', x'0000000000000001', 101, ?)",
                        (bytes.fromhex('0000017b00000007'),))
        self.db.execute("INSERT INTO script_runtime_settings VALUES"
                        " ('local-289', 'alice', 289, 'test-content', x'0000000000000001', ?, zeroblob(32), 0)",
                        (json.dumps({'rows': [{'namespace': 'UpgradeProbe', 'key': 'sentinel',
                                               'raw': upgrade.RAW}]}).encode(),))
        self.db.commit()
        logs = self.state / 'logs'
        logs.mkdir()
        self.log = logs / 'session-test.log'
        self.opened = 'bank memory observed rows=1\n'
        self.closed = 'bank hints: saved rows=1 why=close path=/home/x/.274bot/state/state.sqlite3\n'
        self.log.write_text(self.opened + self.closed)

    def check_writer(self):
        return upgrade.check_writer(self.state, 'local-289', 'alice', 100, schema=9)

    def test_writer_requires_scoped_rows_and_bank_observations(self):
        self.assertEqual(self.check_writer(), 'bank hints: loaded rows=1 observed_at_unix=101')
        for log in ('', self.opened, self.closed, self.opened + self.closed.replace('why=close', 'why=open')):
            self.log.write_text(log)
            with self.assertRaisesRegex(upgrade.Failure, 'durable close observation'):
                self.check_writer()
        self.log.write_text(self.opened + self.closed)
        for name, value in [('observed_at', 99), ('rows', b''), ('account', 'bob'), ('revision', 274)]:
            with self.subTest(name=name):
                self.db.execute(f'UPDATE bank_hint SET {name}=?', (value,))
                self.db.commit()
                with self.assertRaisesRegex(upgrade.Failure, 'no scoped bank observation'):
                    self.check_writer()
                self.db.execute("UPDATE bank_hint SET observed_at=101, rows=?, account='alice', revision=289",
                                (bytes.fromhex('0000017b00000007'),))
                self.db.commit()

    def test_writer_requires_exact_raw_value_and_shared_card(self):
        self.db.execute('UPDATE script_runtime_settings SET body=CAST(replace(body, ?, ?) AS BLOB)',
                        (upgrade.RAW, upgrade.RAW.strip()))
        self.db.commit()
        with self.assertRaisesRegex(upgrade.Failure, 'missing scoped runtime setting'):
            self.check_writer()
        self.db.execute('DELETE FROM operator_script_card')
        self.db.commit()
        with self.assertRaisesRegex(upgrade.Failure, 'missing shared card override'):
            self.check_writer()

    def test_upgrade_comparison_checks_profile_settings_and_non_profile_stores(self):
        before = upgrade.saved_snapshot(self.state, 9)
        self.assertEqual(before['profiles'], [('local-289', 'alice', 'alice', 274000001, self.settings)])
        upgrade.check_preserved(self.state, before)
        for table, diagnostic in [('bank_hint', 'bank_hint'), ('seen_preset', 'seen presets'),
                                  ('profile_row', 'no joined profile settings')]:
            with self.subTest(table=table):
                dest = self.work / table
                dest.mkdir()
                copy = upgrade.fresh_home(dest)
                upgrade.copy_stores(self.state, copy)
                with closing(sqlite3.connect(copy / upgrade.DATABASE)) as db:
                    db.execute(f'DELETE FROM {table}')
                    db.commit()
                with self.assertRaisesRegex(upgrade.Failure, diagnostic):
                    upgrade.check_preserved(copy, before)

    def test_copy_reads_committed_wal_and_rejects_linked_vault(self):
        target = self.work / 'destination'
        target.mkdir()
        copy = upgrade.fresh_home(target)
        self.db.execute('PRAGMA journal_mode=WAL')
        self.db.execute('PRAGMA wal_autocheckpoint=0')
        updated = {'auto_login': True, 'script_settings': {'probe': {'mode': 'changed'}}}
        self.db.execute("UPDATE profile_row SET settings=? WHERE account='alice'",
                        (json.dumps(updated).encode(),))
        self.db.commit()
        upgrade.copy_stores(self.state, copy)
        settings = upgrade.saved_snapshot(copy, 9)['profiles'][0][4]
        self.assertEqual(settings['script_settings'], {'probe': {'mode': 'changed'}})
        image = self.state / upgrade.VAULT
        hidden = image.with_suffix('.sealed')
        image.rename(hidden)
        image.symlink_to(hidden)
        with self.assertRaisesRegex(upgrade.Failure, 'vault is a link'):
            upgrade.copy_stores(self.state, copy)

    def test_older_version_or_vault_cannot_satisfy_the_gate(self):
        self.db.execute('PRAGMA user_version=8')
        with self.assertRaisesRegex(upgrade.Failure, 'expected SQLite user_version 9'):
            upgrade.saved_snapshot(self.state, 9)
        self.db.execute('PRAGMA user_version=9')
        (self.state / upgrade.VAULT).write_bytes(b'274VAULT\x01' + b'x' * 80)
        with self.assertRaisesRegex(upgrade.Failure, 'expected a v2 sealed vault'):
            upgrade.saved_snapshot(self.state, 9)
        for code, message in [(0, 'no profile named absent in the vault:'),
                              (1, 'wrong passphrase'), (1, 'no profile named alice in the vault:')]:
            with self.subTest(code=code, message=message):
                with self.assertRaisesRegex(upgrade.Failure, 'no compatibility verdict'):
                    upgrade.startup_result(code, message, 'absent', 'candidate')

    def test_existing_home_is_never_reused(self):
        with self.assertRaises(FileExistsError):
            upgrade.fresh_home(self.work)
