-- Schema written by 274bot 0.3.0 (v8), before any user rows are saved.
PRAGMA application_id = 0x32373453;
PRAGMA user_version = 8;
CREATE TABLE store_meta (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    epoch BLOB NOT NULL CHECK (length(epoch) = 8),
    sequence BLOB NOT NULL CHECK (length(sequence) = 8)
) STRICT;
CREATE TABLE domain_head (
    domain TEXT PRIMARY KEY,
    version BLOB NOT NULL CHECK (length(version) = 8)
) STRICT;
CREATE TABLE preference_document (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    body BLOB NOT NULL CHECK (length(body) <= 1048576)
) STRICT;
CREATE TABLE recent_commit (
    seq INTEGER PRIMARY KEY,
    epoch BLOB NOT NULL CHECK (length(epoch) = 8),
    request BLOB NOT NULL CHECK (length(request) = 8),
    domain TEXT NOT NULL,
    old_version BLOB NOT NULL CHECK (length(old_version) = 8),
    new_version BLOB NOT NULL CHECK (length(new_version) = 8),
    action TEXT NOT NULL,
    digest BLOB NOT NULL CHECK (length(digest) = 32),
    UNIQUE (epoch, request)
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
CREATE TABLE bank_hint (
    id INTEGER PRIMARY KEY,
    profile TEXT NOT NULL CHECK (length(profile) <= 64),
    account TEXT NOT NULL CHECK (length(account) <= 12),
    revision INTEGER NOT NULL,
    content TEXT NOT NULL CHECK (length(content) <= 128),
    version BLOB NOT NULL CHECK (length(version) = 8),
    observed_at INTEGER NOT NULL,
    rows BLOB NOT NULL CHECK (length(rows) <= 8192 AND length(rows) % 8 = 0),
    omitted INTEGER NOT NULL DEFAULT 0 CHECK (omitted >= 0),
    UNIQUE (profile, account, revision, content)
) STRICT;
CREATE TABLE operator_script_head (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    version BLOB NOT NULL CHECK (length(version) = 8),
    encoded_bytes INTEGER NOT NULL CHECK (encoded_bytes BETWEEN 2 AND 1048576),
    card_count INTEGER NOT NULL CHECK (card_count BETWEEN 0 AND 8192)
) STRICT;
CREATE TABLE operator_script_card (
    card_key TEXT PRIMARY KEY,
    bag BLOB NOT NULL CHECK (length(bag) BETWEEN 2 AND 1048576)
) STRICT, WITHOUT ROWID;
CREATE TABLE script_runtime_settings (
    profile TEXT NOT NULL,
    account TEXT NOT NULL,
    revision INTEGER NOT NULL,
    content TEXT NOT NULL,
    version BLOB NOT NULL CHECK (length(version) = 8),
    body BLOB NOT NULL CHECK (length(body) <= 1048576),
    digest BLOB NOT NULL CHECK (length(digest) = 32),
    omitted INTEGER NOT NULL CHECK (omitted >= 0),
    PRIMARY KEY (profile, account, revision, content)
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
    position INTEGER NOT NULL UNIQUE CHECK (position >= 0),
    revision INTEGER NOT NULL CHECK (revision IN (274, 289, 377)),
    transport TEXT NOT NULL CHECK (transport IN ('tcp', 'wss')),
    login_key BLOB NOT NULL,
    vault TEXT NOT NULL COLLATE NOCASE UNIQUE,
    members INTEGER CHECK (members IN (0, 1)),
    plaintext INTEGER NOT NULL CHECK (plaintext IN (0, 1))
) STRICT;
CREATE TABLE server_world (
    profile TEXT NOT NULL REFERENCES server_profile(name_key),
    position INTEGER NOT NULL CHECK (position >= 0),
    number INTEGER NOT NULL CHECK (number BETWEEN 1 AND 65535),
    host TEXT NOT NULL,
    port INTEGER NOT NULL CHECK (port BETWEEN 1 AND 65535),
    node_id INTEGER NOT NULL CHECK (node_id > 0),
    asset_host TEXT NOT NULL,
    asset_port INTEGER NOT NULL CHECK (asset_port BETWEEN 1 AND 65535),
    PRIMARY KEY (profile, position),
    UNIQUE (profile, number)
) STRICT, WITHOUT ROWID;
CREATE TABLE loadout_head (
    store TEXT PRIMARY KEY CHECK (length(store) <= 256),
    version BLOB NOT NULL CHECK (length(version) = 8),
    digest BLOB CHECK (digest IS NULL OR length(digest) = 32),
    unreadable INTEGER NOT NULL CHECK (unreadable >= 0),
    lossy INTEGER NOT NULL CHECK (lossy >= 0)
) STRICT, WITHOUT ROWID;
CREATE TABLE loadout_row (
    store TEXT NOT NULL REFERENCES loadout_head(store),
    position INTEGER NOT NULL CHECK (position BETWEEN 0 AND 511),
    chunk INTEGER NOT NULL CHECK (chunk >= 0),
    name TEXT CHECK ((chunk = 0 AND name IS NOT NULL) OR (chunk > 0 AND name IS NULL)),
    body BLOB NOT NULL CHECK (length(body) BETWEEN 1 AND 32768),
    PRIMARY KEY (store, position, chunk)
) STRICT, WITHOUT ROWID;
CREATE TABLE knowledge_fact (
    profile TEXT NOT NULL CHECK (length(profile) BETWEEN 1 AND 64),
    account TEXT NOT NULL CHECK (length(account) BETWEEN 1 AND 12),
    revision INTEGER NOT NULL,
    content TEXT NOT NULL CHECK (length(content) BETWEEN 1 AND 128),
    key TEXT NOT NULL CHECK (length(key) BETWEEN 1 AND 128),
    schema INTEGER NOT NULL CHECK (schema = 1),
    provenance INTEGER NOT NULL CHECK (provenance BETWEEN 0 AND 3),
    observed_stamp BLOB NOT NULL CHECK (length(observed_stamp) = 8),
    status INTEGER NOT NULL CHECK (status BETWEEN 0 AND 2),
    revocation INTEGER CHECK (revocation BETWEEN 0 AND 2),
    expected_version BLOB NOT NULL CHECK (length(expected_version) = 8),
    version BLOB NOT NULL CHECK (length(version) = 8),
    transaction_sequence BLOB NOT NULL CHECK (length(transaction_sequence) = 8),
    payload BLOB NOT NULL CHECK (length(payload) <= 4096),
    CHECK (revocation IS NULL OR (status = 2 AND length(payload) = 0)),
    PRIMARY KEY (profile, account, revision, content, key)
) STRICT, WITHOUT ROWID;
CREATE TABLE catalogue_head (
    component INTEGER PRIMARY KEY CHECK (component BETWEEN 0 AND 2),
    version BLOB NOT NULL CHECK (length(version) = 8),
    digest BLOB NOT NULL CHECK (length(digest) = 32),
    bytes INTEGER NOT NULL CHECK (bytes BETWEEN 0 AND 4194304),
    rows INTEGER NOT NULL CHECK (rows BETWEEN 0 AND 190650)
) STRICT;
CREATE TABLE catalogue_piece (
    component INTEGER NOT NULL REFERENCES catalogue_head(component),
    position INTEGER NOT NULL CHECK (position BETWEEN 0 AND 127),
    body BLOB NOT NULL CHECK (length(body) BETWEEN 1 AND 32768),
    PRIMARY KEY (component, position)
) STRICT, WITHOUT ROWID;
INSERT INTO store_meta VALUES (1, x'0000000000000000', x'0000000000000000');
