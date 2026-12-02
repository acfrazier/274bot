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

V8 = Path(__file__).resolve().parents[3] / 'crates/host-play/src/local_state/version_eight.sql'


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
        self.db.executescript(V8.read_text())
        self.db.executescript('''
            CREATE TABLE preference_document (id INTEGER PRIMARY KEY, body BLOB);
            CREATE TABLE loadout_row (store, position, name, chunk, body);
            CREATE TABLE operator_script_card (card_key PRIMARY KEY, bag);
            CREATE TABLE bank_hint (profile, account, revision, content, observed_at, rows);
            CREATE TABLE script_runtime_settings (profile, account, revision, content, body);
            INSERT INTO server_profile VALUES ('local-289', 'local-289', 0, 289, 'tcp',
                'vault-289', 'served', NULL, NULL, NULL, 0);
            UPDATE vault_binding SET server='local-289', component='vault-289';
            UPDATE profile_row SET server='local-289';
        ''')
        for table in ('server_world', 'loadout_head', 'operator_script_head',
                      'catalogue_head', 'catalogue_piece', 'knowledge_fact'):
            self.db.execute(f'CREATE TABLE {table} (id INTEGER PRIMARY KEY)')
        self.settings = {'auto_login': True, 'script_settings': {'probe': {'mode': 'saved'}}}
        self.db.executemany('INSERT INTO profile_setting VALUES (1, ?, ?, ?)', [
            ('', 0, b'{"auto_'), ('', 1, b'login":true}'),
            ('bag:probe', 0, b'{"mode":'), ('bag:probe', 1, b'"saved"}'),
        ])
        self.db.execute('INSERT INTO preference_document VALUES (1, ?)', (json.dumps({
            'nav': {'pause_script_on_manual_walk_abort': False}, 'session_log_file': True,
        }),))
        self.db.executemany('INSERT INTO loadout_row VALUES (\'operator-presets\', 0, \'upgrade\', ?, ?)', [
            (0, b'{"carry":[{"item":"Lobster",'), (1, b'"qty":7}]}'),
        ])
        self.db.execute("INSERT INTO operator_script_card VALUES ('file:UpgradeProbe', '{\"mode\":\"shared\"}')")
        self.db.execute("INSERT INTO bank_hint VALUES ('local-289', 'alice', 289, 'test-content', 101, ?)",
                        (bytes.fromhex('0000017b00000007'),))
        self.db.execute("INSERT INTO script_runtime_settings VALUES ('local-289', 'alice', 289, 'test-content', ?)",
                        (json.dumps({'rows': [{'namespace': 'UpgradeProbe', 'key': 'sentinel',
                                               'raw': upgrade.RAW}]}),))
        self.db.commit()
        logs = self.state / 'logs'
        logs.mkdir()
        self.log = logs / 'session-test.log'
        self.opened = 'bank memory observed rows=1\n'
        self.closed = 'bank hints: saved rows=1 why=close to bank-hints/local-289/alice.json\n'
        self.log.write_text(self.opened + self.closed)

    def check_writer(self):
        return upgrade.check_writer(self.state, 'local-289', 'alice', 100)

    def test_writer_requires_scoped_rows_and_bank_observations(self):
        self.assertEqual(self.check_writer(), 'bank hints: loaded rows=1 observed_at_unix=101')
        for log in ('', self.opened, self.closed, self.opened + self.closed.replace('alice', 'bob')):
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
                self.db.execute('UPDATE bank_hint SET observed_at=101, rows=?, account=\'alice\', revision=289',
                                (bytes.fromhex('0000017b00000007'),))
                self.db.commit()

    def test_writer_requires_exact_raw_value_and_shared_card(self):
        self.db.execute('UPDATE script_runtime_settings SET body=replace(body, ?, ?)',
                        (upgrade.RAW, upgrade.RAW.strip()))
        self.db.commit()
        with self.assertRaisesRegex(upgrade.Failure, 'missing scoped runtime setting'):
            self.check_writer()
        self.db.execute('DELETE FROM operator_script_card')
        self.db.commit()
        with self.assertRaisesRegex(upgrade.Failure, 'missing shared card override'):
            self.check_writer()

    def test_upgrade_comparison_checks_chunked_settings_and_non_profile_stores(self):
        before = upgrade.saved_snapshot(self.state, 8)
        self.assertEqual(before['profiles'], [('local-289', 'alice', 'alice', 274000001, self.settings)])
        self.db.executescript('''
            PRAGMA user_version=9;
            DROP TABLE profile_setting;
            DROP TABLE profile_row;
            CREATE TABLE profile_row (server, account, username, uid, settings);
            CREATE TABLE seen_preset (key TEXT PRIMARY KEY);
            INSERT INTO seen_preset VALUES ('local-289');
        ''')
        self.db.execute("INSERT INTO profile_row VALUES ('local-289', 'alice', 'alice', 274000001, ?)",
                        (json.dumps(self.settings),))
        self.db.commit()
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
        self.db.execute('UPDATE profile_setting SET body=? WHERE part=? AND chunk=1',
                        (b'"changed"}', 'bag:probe'))
        self.db.commit()
        upgrade.copy_stores(self.state, copy)
        settings = upgrade.saved_snapshot(copy, 8)['profiles'][0][4]
        self.assertEqual(settings['script_settings'], {'probe': {'mode': 'changed'}})
        image = self.state / upgrade.VAULT
        hidden = image.with_suffix('.sealed')
        image.rename(hidden)
        image.symlink_to(hidden)
        with self.assertRaisesRegex(upgrade.Failure, 'vault is a link'):
            upgrade.copy_stores(self.state, copy)

    def test_older_version_or_vault_cannot_satisfy_the_gate(self):
        self.db.execute('PRAGMA user_version=7')
        with self.assertRaisesRegex(upgrade.Failure, 'expected SQLite user_version 8'):
            upgrade.saved_snapshot(self.state, 8)
        (self.state / upgrade.VAULT).write_bytes(b'274VAULT\x01' + b'x' * 80)
        with self.assertRaisesRegex(upgrade.Failure, 'expected a 0.3.0 sealed vault'):
            upgrade.saved_snapshot(self.state, 8)
        for code, message in [(0, 'no profile named absent in the vault:'),
                              (1, 'wrong passphrase'), (1, 'no profile named alice in the vault:')]:
            with self.subTest(code=code, message=message):
                with self.assertRaisesRegex(upgrade.Failure, 'no compatibility verdict'):
                    upgrade.startup_result(code, message, 'absent', 'candidate')

    def test_existing_home_is_never_reused(self):
        with self.assertRaises(FileExistsError):
            upgrade.fresh_home(self.work)
