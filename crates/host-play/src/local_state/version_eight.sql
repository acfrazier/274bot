-- Relevant tables from the 0.3.0 tag's local_state/{sql,profiles}.rs.
PRAGMA application_id = 0x32373453;
PRAGMA user_version = 8;
CREATE TABLE store_meta (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    epoch BLOB NOT NULL CHECK (length(epoch) = 8),
    sequence BLOB NOT NULL CHECK (length(sequence) = 8)
) STRICT;
CREATE TABLE export_head (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    export_id BLOB NOT NULL CHECK (length(export_id) = 8),
    version BLOB NOT NULL CHECK (length(version) = 8),
    digest BLOB NOT NULL CHECK (length(digest) = 32),
    state TEXT NOT NULL
) STRICT;
CREATE TABLE import_ledger (
    domain TEXT NOT NULL CHECK (length(domain) <= 32),
    source TEXT NOT NULL CHECK (length(source) <= 512),
    digest BLOB CHECK (digest IS NULL OR length(digest) = 32),
    kind TEXT NOT NULL,
    evidence TEXT NOT NULL,
    path TEXT NOT NULL CHECK (length(path) <= 4096),
    PRIMARY KEY (domain, source)
) STRICT, WITHOUT ROWID;
CREATE TABLE vault_binding (
    server TEXT PRIMARY KEY CHECK (length(server) BETWEEN 1 AND 64),
    component TEXT NOT NULL UNIQUE CHECK (length(component) BETWEEN 1 AND 255),
    origin TEXT NOT NULL CHECK (origin IN ('import', 'create', 'reset')),
    generation INTEGER NOT NULL CHECK (generation >= 1),
    absent_ok INTEGER NOT NULL CHECK (absent_ok IN (0, 1)),
    uid_high INTEGER NOT NULL DEFAULT 0 CHECK (uid_high >= 0)
) STRICT, WITHOUT ROWID;
CREATE TABLE vault_pending (
    server TEXT NOT NULL CHECK (length(server) BETWEEN 1 AND 64),
    kind TEXT NOT NULL CHECK (kind IN ('seal', 'rename', 'reset')),
    old_digest BLOB CHECK (old_digest IS NULL OR length(old_digest) = 32),
    new_digest BLOB CHECK (new_digest IS NULL OR length(new_digest) = 32),
    old_row INTEGER,
    new_row INTEGER,
    PRIMARY KEY (server, kind)
) STRICT, WITHOUT ROWID;
CREATE TABLE profile_row (
    id INTEGER PRIMARY KEY,
    server TEXT NOT NULL CHECK (length(server) BETWEEN 1 AND 64),
    account TEXT NOT NULL CHECK (length(account) BETWEEN 1 AND 12),
    username TEXT NOT NULL CHECK (length(username) BETWEEN 1 AND 12),
    generation INTEGER NOT NULL CHECK (generation >= 1),
    state TEXT NOT NULL CHECK (state IN ('active', 'pending', 'retired')),
    uid INTEGER NOT NULL
) STRICT;
CREATE UNIQUE INDEX profile_row_live ON profile_row (server, generation, account)
    WHERE state = 'active';
CREATE INDEX profile_row_server ON profile_row (server, generation, state);
CREATE TABLE profile_setting (
    row INTEGER NOT NULL REFERENCES profile_row (id),
    part TEXT NOT NULL,
    chunk INTEGER NOT NULL CHECK (chunk >= 0),
    body BLOB NOT NULL CHECK (length(body) BETWEEN 1 AND 32768),
    PRIMARY KEY (row, part, chunk)
) STRICT, WITHOUT ROWID;
CREATE TABLE server_profile (
    name_key TEXT PRIMARY KEY,
    display_name TEXT NOT NULL,
    position INTEGER NOT NULL UNIQUE,
    revision INTEGER NOT NULL,
    transport TEXT NOT NULL,
    vault TEXT NOT NULL,
    login_key TEXT NOT NULL,
    login_arg1 TEXT,
    login_arg2 TEXT,
    members INTEGER,
    plaintext INTEGER NOT NULL
) STRICT, WITHOUT ROWID;
INSERT INTO store_meta VALUES (1, x'0000000000000000', x'0000000000000000');
INSERT INTO import_ledger VALUES ('server-presets', 'local-289', NULL, 'removed', 'none', '');
INSERT INTO vault_binding VALUES ('local-274', 'vault', 'import', 1, 0, 274000001);
INSERT INTO profile_row VALUES (1, 'local-274', 'alice', 'alice', 1, 'active', 274000001);
