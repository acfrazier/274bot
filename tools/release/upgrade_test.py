"""Exercise released tui-play binaries against disposable state. See README.md."""

import argparse
import hashlib
from contextlib import closing
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import os
from pathlib import Path
import re
import secrets
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time


class Failure(Exception):
    """The release gate lacks an observation that it requires."""


def require(condition, message):
    if not condition:
        raise Failure(message)


def fresh_home(work):
    home = work / 'home'
    home.mkdir(mode=0o700)
    state = home / '.274bot'
    state.mkdir(mode=0o700)
    return state


def tui(binary, state, profile, cache):
    return [str(binary.resolve(strict=True)), '--profile', profile, '--revision', '289',
            '--cache', str(cache.resolve(strict=True)), '--unpack', str(state / 'unpack-289'),
            '--vault-pass-stdin']


def control(args, work):
    # These TUIs negotiate /crc before unlocking even a local vault. Replay
    # only the archived bytes; there is no game service or simulated outcome.
    with args.crc_file.open('rb') as source:
        crc = source.read(41)
    require(len(crc) == 40, 'expected a 40-byte archived /crc response')

    class Archive(BaseHTTPRequestHandler):
        def do_GET(self):
            if self.path != '/crc':
                self.send_error(404)
                return
            self.send_response(200)
            self.send_header('Content-Length', str(len(crc)))
            self.end_headers()
            self.wfile.write(crc)

        def log_message(self, *unused):
            pass

    with HTTPServer(('127.0.0.1', 0), Archive) as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            offline_upgrade(args, work, server.server_port)
        finally:
            server.shutdown()
            thread.join()


DATABASE = Path('state/state.sqlite3')
VAULT = 'vault-289'
APPLICATION_ID = 0x32373453


def database(state):
    path = state / DATABASE
    require(path.is_file() and not path.is_symlink() and not path.parent.is_symlink(),
            'missing private state database')
    for suffix in ('-wal', '-shm'):
        require(not path.with_name(path.name + suffix).is_symlink(), 'SQLite sidecar is a link')
    return sqlite3.connect(path.as_uri() + '?mode=ro', uri=True)


def copy_stores(source, target):
    # SQLite backup includes committed WAL frames but not locks or shared memory.
    path = source / VAULT
    require(path.is_file() and not path.is_symlink(), 'missing sealed vault or vault is a link')
    with closing(database(source)) as old:
        dest = target / DATABASE
        dest.parent.mkdir(mode=0o700)
        with closing(sqlite3.connect(dest)) as new:
            old.backup(new)
            new.execute('PRAGMA journal_mode=DELETE').fetchone()
    shutil.copyfile(path, target / VAULT)


def sealed_image(state):
    path = state / VAULT
    require(path.is_file() and not path.is_symlink(), 'missing sealed vault or vault is a link')
    image = path.read_bytes()
    require(image.startswith(b'274VAULT\x02') and len(image) >= 59, 'expected a 0.3.0 sealed vault')
    return image


def profile_rows(db, version):
    if version == 9:
        return [(server, account, username, uid, json.loads(settings)) for
                server, account, username, uid, settings in db.execute(
                    'SELECT server, account, username, uid, settings FROM profile_row ORDER BY server, account')]
    profiles = []
    for row, server, account, username, uid in db.execute('''
        SELECT p.id, p.server, p.account, p.username, p.uid FROM profile_row p
        JOIN vault_binding b ON b.server=p.server AND b.generation=p.generation
        WHERE p.state='active' ORDER BY p.server, p.account'''):
        parts = {}
        for part, body in db.execute('SELECT part, body FROM profile_setting WHERE row=? ORDER BY part, chunk', (row,)):
            parts.setdefault(part, bytearray()).extend(body)
        settings = json.loads(parts.pop(''))
        settings['script_settings'] = {part.removeprefix('bag:'): json.loads(body) for part, body in parts.items()}
        profiles.append((server, account, username, uid, settings))
    return profiles


PRESERVED_TABLES = (
    'preference_document', 'server_profile', 'server_world', 'bank_hint',
    'loadout_head', 'loadout_row', 'operator_script_head', 'operator_script_card',
    'script_runtime_settings', 'catalogue_head', 'catalogue_piece', 'knowledge_fact',
)


def saved_snapshot(state, version):
    image = sealed_image(state)
    with closing(database(state)) as db:
        require(db.execute('PRAGMA application_id').fetchone()[0] == APPLICATION_ID, 'incorrect SQLite application ID')
        require(db.execute('PRAGMA user_version').fetchone()[0] == version, f'expected SQLite user_version {version}')
        profiles = profile_rows(db, version)
        require(profiles, 'no joined profile settings in the snapshot')
        saved = {table: sorted(db.execute(f'SELECT * FROM {table}').fetchall()) for table in PRESERVED_TABLES}
        saved['vault bindings'] = db.execute(
            'SELECT server, component, absent_ok, uid_high FROM vault_binding ORDER BY server').fetchall()
        saved['profiles'] = profiles
        saved['vault'] = image
        preset_sql = ("SELECT lower(source) FROM import_ledger WHERE domain='server-presets' ORDER BY 1"
                      if version == 8 else 'SELECT key FROM seen_preset ORDER BY key')
        saved['seen presets'] = db.execute(preset_sql).fetchall()
        if version == 8:
            require(db.execute('SELECT count(*) FROM vault_pending').fetchone()[0] == 0,
                    'settle pending vault writes with 0.3.0 before the upgrade gate')
        return saved


def check_preserved(state, before):
    for key, rows in saved_snapshot(state, 9).items():
        require(rows == before[key], f'upgrade changed {key}')


def startup_result(code, out, missing, lane):
    require(code == 1 and f'no profile named {missing} in the vault:' in out,
            f'{lane}: unexpected startup outcome (exit {code}); no compatibility verdict')


def offline_upgrade(args, work, port):
    state = fresh_home(work)
    copy_stores(args.snapshot, state)
    before = saved_snapshot(state, 8)
    for table in ('preference_document', 'server_profile', 'bank_hint', 'loadout_row',
                  'operator_script_card', 'script_runtime_settings'):
        require(before[table], f'use a 0.3.0 writer snapshot populated with {table}')
    users = [row[2] for row in before['profiles'] if row[0] == 'local-289']
    require(args.account in users, 'snapshot does not contain the requested account')
    password = args.pass_file.read_bytes().rstrip(b'\r\n')
    missing = 'absent' + secrets.token_hex(3)
    cmd = tui(args.binary, state, 'local-289', args.cache)
    cmd.extend(['--host', '127.0.0.1', '--port', '1', '--asset-host', '127.0.0.1', '--http-port', str(port)])
    for user in [*users, missing]:
        cmd.extend(['--user', user])
    run = subprocess.run(cmd, env=dict(os.environ, HOME=str(state.parent)), input=password + b'\n',
                         stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=60)
    startup_result(run.returncode, run.stdout.decode(errors='replace'), missing, 'candidate')
    check_preserved(state, before)


def close_server(socket):
    if socket.exists():
        subprocess.run(['tmux', '-S', str(socket), 'kill-server'], capture_output=True, timeout=5)


# Native cards with settings that differ from the shipped defaults.
CARDS = {'Gatherer': 'skill: Mining', 'Grinch': 'radius (1–16): 7',
         'Quester': 'Maximum deaths (0–255): 3', 'Sherlock': 'Allow teleports: On (script opt-in)'}


CATALOG = Path(__file__).resolve().parent / 'fixtures/upgrade-catalog'
PROBE = CATALOG / 'src/bot/scripts/UpgradeProbe.ts'
RAW = '  release:030  '
PROFILE = 'upgrade-289'


def check_writer(state, profile, account, since):
    saved_snapshot(state, 8)
    rows, stamp = check_database(state, profile, account, since)
    opened = closed = False
    for path in (state / 'logs').glob('session-*.log*'):
        with path.open(errors='replace') as log:
            for line in log:
                opened |= 'bank memory observed rows=' in line
                closed |= ('bank hints: saved rows=' in line and ' why=close ' in line
                           and f'bank-hints/{profile}/{account}.json' in line)
    require(opened and closed, 'missing live bank open or durable close observation')
    return f'bank hints: loaded rows={len(rows) // 8} observed_at_unix={stamp}'


def check_database(state, profile, account, since):
    with closing(database(state)) as db:
        require(db.execute('SELECT 1 FROM server_profile WHERE name_key=?', (profile,)).fetchone(),
                'missing server profile')
        parts = db.execute('''SELECT body FROM loadout_row WHERE store='operator-presets'
            AND position=(SELECT position FROM loadout_row WHERE store='operator-presets' AND name='upgrade')
            ORDER BY chunk''').fetchall()
        require(parts and {'item': 'Lobster', 'qty': 7} in json.loads(b''.join(p[0] for p in parts))['carry'],
                'missing upgrade loadout or carry quantity')
        prefs = json.loads(db.execute('SELECT body FROM preference_document WHERE id=1').fetchone()[0])
        require(prefs['nav']['pause_script_on_manual_walk_abort'] is False and prefs['session_log_file'] is True,
                'missing nondefault preference or session logging')
        card = db.execute("SELECT bag FROM operator_script_card WHERE card_key='file:UpgradeProbe'").fetchone()
        require(card and json.loads(card[0]).get('mode') == 'shared', 'missing shared card override')
        hint = db.execute('''SELECT content, observed_at, rows FROM bank_hint WHERE profile=?
                            AND account=? AND revision=289 ORDER BY observed_at DESC LIMIT 1''', (profile, account)).fetchone()
        require(hint and hint[0] and since <= hint[1] <= time.time() and hint[2] and len(hint[2]) % 8 == 0,
                'no scoped bank observation from this run')
        content, stamp, rows = hint
        runtime = db.execute('''SELECT body FROM script_runtime_settings WHERE profile=?
                              AND account=? AND revision=289 AND content=?''', (profile, account, content)).fetchone()
        require(runtime and {'namespace': 'UpgradeProbe', 'key': 'sentinel', 'raw': RAW} in json.loads(runtime[0])['rows'],
                'missing scoped runtime setting')
    return rows, stamp



class Pane:
    def __init__(self, socket, state, binary, profile, account, password, work, phase, cache, archive_port=None):
        self.tmux = ['tmux', '-u', '-f', '/dev/null', '-S', str(socket)]
        self.phase = phase
        self.status = work / (phase + '.exit')
        self.logs = state / 'logs'
        self.previous_logs = set(self.logs.glob('session-*.log*'))
        cmd = tui(binary, state, profile, cache)
        if archive_port is not None:
            cmd.extend(['--host', '127.0.0.1', '--port', '1', '--asset-host', '127.0.0.1', '--http-port', str(archive_port)])
        if account:
            cmd.extend(['--user', account])
        # Paths are separate argv elements, never shell source. Only exit status
        # is retained. No pane contents, typed credentials, or environment dump.
        self.call('new-session', '-d', '-s', phase, '-x', '180', '-y', '60',
                  'env', f'HOME={state.parent}', 'sh', '-c',
                  'status=$1; shift; "$@"; echo $? >"$status"',
                  'upgrade', str(self.status), *cmd)
        self.until(lambda s: 'Vault passphrase:' in s, 'no unlock prompt', 90)
        subprocess.run([*self.tmux, 'load-buffer', '-b', 'unlock', '-'], input=password,
                       check=True, timeout=5)
        self.call('paste-buffer', '-d', '-b', 'unlock', '-t', phase)
        self.key('Enter')
        self.until(lambda s: 'headless' in s.lower(), 'did not reach main screen after unlock', 90)

    def call(self, *args):
        return subprocess.check_output([*self.tmux, *args], text=True, timeout=5, stderr=subprocess.DEVNULL)

    def screen(self):
        require(not self.status.exists(), f'{self.phase}: TUI exited before the required observation')
        screen = self.call('capture-pane', '-p', '-t', self.phase)
        require('Move these files aside' not in screen and 'a format from before' not in screen,
                f'{self.phase}: startup refused saved data')
        return screen

    def key(self, *keys):
        self.call('send-keys', '-t', self.phase, *keys)

    def until(self, predicate, why, seconds=15):
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            screen = self.screen()
            if predicate(screen):
                return screen
            time.sleep(0.1)
        raise Failure(f'{self.phase}: {why}')

    def script_pane(self):
        self.key('F5')
        self.until(lambda s: 'script: idle' in s, 'script pane not idle')

    def select(self, card, badges='[Compiled] [Builtin]'):
        self.key('b')
        self.until(lambda s: '[Compiled] [Builtin]' in s, 'native picker not visible')
        selected = re.compile(r'> ' + re.escape(card) + r'\s+' + re.escape(badges))
        for _ in range(128):
            screen = self.screen()
            if selected.search(screen):
                self.key('Enter')
                self.until(lambda s: 'script — browse' not in s, 'picker did not close')
                return
            last = re.search(r'script: idle\s+sel: (\S+)', screen)
            self.key('Down')
            self.until(lambda s: not last or last.group() not in s, 'picker did not advance')
        raise Failure(f'{self.phase}: missing {badges} card {card}')

    def parameter(self, card, setting):
        self.key('v')
        row = re.compile(r'(?:>|│)\s*' + re.escape(setting) + r'\s*│')
        self.until(lambda s: '┌parameters' in s and row.search(s), f'{card}: missing {setting}')
        self.key('Escape')
        self.until(lambda s: '┌parameters' not in s, 'parameter editor did not close')

    def cards(self):
        self.script_pane()
        for card, setting in CARDS.items():
            self.select(card)
            self.parameter(card, setting)
            idle = re.compile(r'script: idle\s+sel: ' + card + r'\b')
            self.until(idle.search, 'card not idle')
            self.key('t')
            started = re.compile(r'script: (working|waiting)\s+sel: ' + card + r'\b')
            self.until(started.search, f'{card}: start did not reach working or waiting', 45)
            print(f'{self.phase}: {card}: {setting}; start observed', flush=True)
            self.key('e')
            self.until(idle.search, f'{card}: stop did not settle')

    def saved_ui(self, carry, unassigned=None):
        self.key('F3', 'l')
        self.until(lambda s: 'selected: upgrade' in s and f'carry item:qty: {carry}' in s
                   and (not unassigned or f'unassigned: {unassigned}' in s), 'loadout not restored')
        self.key('Escape')
        self.until(lambda s: 'carry item:qty:' not in s, 'loadout editor did not close')
        self.key('o')
        self.until(lambda s: 'random events:' in s, 'settings did not open')
        self.key(*(['Down'] * 11))
        self.until(lambda s: 'Pause script on manual movement: false' in s, 'preference not restored')
        self.key('Escape')

    def logged(self, message):
        def has_line(_screen):
            for path in set(self.logs.glob('session-*.log*')) - self.previous_logs:
                with path.open(errors='replace') as log:
                    if any(message in line for line in log):
                        return True
            return False
        self.until(has_line, f'missing new session-log receipt: {message}', 60)

    def probe(self, mode, raw, *, catalog=False):
        self.script_pane()
        if catalog:
            self.select('UpgradeCatalog', '[Compat] [Catalog]')
        else:
            self.select('UpgradeProbe', '[Compat] [File]')
        self.key('t')
        self.logged(f'UPGRADE_READ mode={mode} raw={raw}')
        self.key('e')
        self.until(lambda s: 'script: idle' in s, 'probe did not stop')

    def quit(self):
        self.key('C-q')
        self.until(lambda s: 'Quit tui-play' in s, 'missing quit confirmation')
        self.key('y')
        end = time.monotonic() + 30
        while time.monotonic() < end:
            if self.status.is_file() and self.status.read_text().strip() == '0':
                return
            time.sleep(.1)
        raise Failure(f'{self.phase}: TUI did not exit cleanly')


def digest(path):
    h = hashlib.sha256()
    with path.open('rb') as stream:
        for chunk in iter(lambda: stream.read(1024*1024), b''):
            h.update(chunk)
    return h.hexdigest()


def require_producer(args):
    # The checksum comes from the selected release package, not a version
    # printed by a build under test. Never run a candidate as the producer.
    shipped = digest(args.shipped)
    candidate = digest(args.candidate)
    require(shipped == args.shipped_sha256 and candidate != shipped, 'incorrect producer or identical candidate')
    require(digest(args.shipped_panel) == args.panel_sha256, 'incorrect producer panel')
    require(all(re.fullmatch(r'[a-z0-9]+', u) for u in (args.account, args.shared_account))
            and args.account != args.shared_account, 'supply two distinct disposable accounts')
    require(not os.environ.get('RS2B0T'), 'unset RS2B0T; only the persisted catalog root may supply the card')
    return shipped, candidate


def register_server(args, state):
    subprocess.run([str(args.shipped.resolve(strict=True)), 'state', 'servers', 'edit',
                    'local-289', '--name', PROFILE], check=True, timeout=60,
                   env=dict(os.environ, HOME=str(state.parent)))
    with closing(database(state)) as db:
        host, port = db.execute('SELECT host, port FROM server_world WHERE profile=? ORDER BY position LIMIT 1', (PROFILE,)).fetchone()
    return f'{PROFILE} · {host}:{port} · revision 289'


def configure_panel(args, state, password, profile):
    # The TUI has no editor for settings without a focused profile.
    # Only the shipped panel can produce this global override.
    subprocess.run(tui(args.shipped_panel, state, profile, args.cache), input=password+b'\n',
                   env=dict(os.environ, HOME=str(state.parent)), stdout=subprocess.DEVNULL,
                   stderr=subprocess.DEVNULL, check=True, timeout=900)


def writer_phase(sock, args, state, work, password, since):
    writer = Pane(sock, state, args.shipped, PROFILE, None, password, work, 'writer', args.cache)
    print('Configure the writer as described in README.md. Detach without quitting.', flush=True)
    subprocess.run([*writer.tmux, 'attach-session', '-t', 'writer'], check=True, timeout=1800)
    writer.probe('profile', json.dumps(RAW))
    writer.cards()
    writer.quit()
    return check_writer(state, PROFILE, args.account, since)


def deferred_phase(sock, args, state, work, password):
    # Import and defer are mutually exclusive. Exercise the real pre-import HOME on a copy.
    deferred_dir = work/'deferred'
    deferred_dir.mkdir()
    deferred = fresh_home(deferred_dir)
    copy_stores(state, deferred)
    before = Pane(sock, deferred, args.candidate, PROFILE, args.shared_account, password,
                  work, 'deferred', args.cache)
    before.script_pane()
    before.key('b')
    before.until(lambda s: '[Import catalog…]' in s, 'catalog defer was lost')
    before.key('Escape')
    before.until(lambda s: 'script — browse' not in s, 'deferred picker did not close')
    before.probe('shared', 'undefined')
    before.quit()
    saved_snapshot(deferred, 9)


def reader_phase(sock, args, state, work, password, *, hint, label):
    saved_snapshot(state, 8)
    reader = Pane(sock, state, args.candidate, PROFILE, args.account, password, work, 'candidate', args.cache)
    reader.until(lambda s: label in s, 'custom server name and endpoint not restored')
    reader.logged(hint)
    reader.saved_ui('Lobster:7')
    reader.probe('profile', json.dumps(RAW))
    reader.probe('default', json.dumps(RAW), catalog=True)
    reader.cards()
    reader.quit()
    saved_snapshot(state, 9)


def live(args, work):
    shipped, candidate = require_producer(args)
    since = int(time.time())
    state = fresh_home(work)
    password = secrets.token_hex(32).encode()
    # Unix socket paths have a small platform limit. Keep this server private.
    with tempfile.TemporaryDirectory(prefix='ug-', dir='/tmp') as socket_dir:
        sock = Path(socket_dir)/'s'
        try:
            label = register_server(args, state)
            print(f'In Browse choose Not now. Load {PROBE}, set global mode=shared, enable logging and quit.', flush=True)
            configure_panel(args, state, password, PROFILE)
            hint = writer_phase(sock, args, state, work, password, since)
            deferred_phase(sock, args, state, work, password)
            print(f'In the shipped panel import catalog {CATALOG}, then quit.', flush=True)
            configure_panel(args, state, password, PROFILE)
            reader_phase(sock, args, state, work, password, hint=hint, label=label)
            print(f'writer_sha256={shipped}\ncandidate_sha256={candidate}')
        finally:
            close_server(sock)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_subparsers(dest='mode', required=True)
    historical = modes.add_parser('control', help='offline 0.3.0 SQLite and sealed vault upgrade')
    for arg in ('binary', 'snapshot', 'pass-file', 'crc-file'):
        historical.add_argument('--'+arg, type=Path, required=True)
    historical.add_argument('--account', required=True)
    gate = modes.add_parser('live', help='operator-assisted release upgrade')
    for arg in ('shipped', 'shipped-panel', 'candidate'):
        gate.add_argument('--'+arg, type=Path, required=True)
    gate.add_argument('--shipped-sha256', required=True)
    gate.add_argument('--panel-sha256', required=True)
    gate.add_argument('--shared-account', required=True)
    gate.add_argument('--account', required=True)
    for mode in (historical, gate):
        mode.add_argument('--cache', required=True, type=Path, help='local revision-289 client cache')
        mode.add_argument('--work', required=True, type=Path, help='new private directory')
    args = parser.parse_args()
    os.umask(0o077)
    try:
        work = args.work.resolve()
        work.mkdir(mode=0o700)
        (control if args.mode == 'control' else live)(args, work)
    except (Failure, OSError, ValueError, KeyError, sqlite3.Error, subprocess.SubprocessError) as error:
        print(f'{args.mode}: FAIL: {error}', file=sys.stderr)
        return 2
    print(f'{args.mode}: PASS')
    return 0


if __name__ == '__main__':
    sys.exit(main())
