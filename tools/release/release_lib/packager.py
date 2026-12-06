"""The map-bundle and staged-package verification shared by package.py:
baking, receipt checks, tree membership, and manifest re-hashing."""

import hashlib
import json
import os
import subprocess
from pathlib import Path

SHIPPED_IMAGES_NAME = '274bot.mapimages.json'
SHIPPED_CATALOGUE_NAME = '274bot.mapcatalogue.json'


def digest(path):
    h = hashlib.sha256()
    with path.open('rb') as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b''):
            h.update(chunk)
    return h.hexdigest()


def nav_build_inputs():
    """Resolve the map-bake inputs from the local generator and snapshot roots."""
    engine = os.environ.get('GAME_DATA_289_ENGINE')
    snapshots = os.environ.get('BOT_NAV_SNAPSHOT_ROOT')
    cache = Path(engine) / 'data/pack/client' if engine else None
    return cache, Path(snapshots) if snapshots else None


def revision_paths(p, flag, values):
    """Parse repeated REV=PATH options into {revision: Path}."""
    paths = {}
    for value in values:
        revision, sep, path = value.partition('=')
        if not sep or not revision or not path:
            p.error(f'{flag} expects REV=PATH, not {value!r}')
        if revision in paths:
            p.error(f'{flag} names revision {revision} twice')
        paths[revision] = Path(path)
    return paths


def ship_map_bundle(p, tool, output, revision, cache, unpack):
    """Bake and verify one revision's release-shipped map catalogue and terrain.
    Returns the descriptions and the files they cover, relative to map/."""
    baked = subprocess.run([str(tool), '--map-bundle', str(output), '--revision', revision,
                            '--cache', str(cache), '--unpack', str(unpack)],
                           check=True, stdout=subprocess.PIPE, text=True)
    shipped = output / 'map' / revision
    images = json.loads((shipped / SHIPPED_IMAGES_NAME).read_text())
    catalogue = json.loads((shipped / SHIPPED_CATALOGUE_NAME).read_text())
    if json.loads(baked.stdout.strip().splitlines()[-1]) != {'images': images,
                                                             'catalogue': catalogue}:
        p.error('tui-play --map-bundle printed other descriptions than it wrote')
    files = verify_map_bundle(p, output / 'map', revision, images, catalogue)
    return images, catalogue, files


def _verify_map_images(p, map_dir, revision, images):
    """One revision's shipped terrain images against its receipt; returns
    those files relative to map_dir."""
    key = images['key']
    image_dir = map_dir / revision / 'images' / key
    data = (image_dir / 'manifest.json').read_bytes()
    if (len(data) != images['manifest']['bytes']
            or hashlib.sha256(data).hexdigest() != images['manifest']['sha256']):
        p.error('shipped map manifest does not match its receipt')
    manifest = json.loads(data)
    if manifest['identity'] != images['identity'] or manifest['key'] != key:
        p.error('shipped map manifest belongs to another image identity')
    expected = {f'{revision}/{SHIPPED_IMAGES_NAME}', f'{revision}/images/{key}/manifest.json'}
    total = 0
    for tile in manifest['tiles']:
        k = tile['key']
        relative = f"terrain/p{k['plane']}/l{k['lod']}/{k['x']}_{k['z']}.png"
        body = (image_dir / relative).read_bytes()
        if (len(body) != tile['payload']['bytes']
                or hashlib.sha256(body).hexdigest() != tile['payload']['sha256']):
            p.error('shipped map tile does not match its receipt: ' + relative)
        expected.add(f'{revision}/images/{key}/{relative}')
        total += len(body)
    if len(manifest['tiles']) != images['tiles'] or total != images['tile_bytes']:
        p.error('shipped map terrain does not match its description totals')
    return expected


def _verify_map_catalogue(p, map_dir, revision, catalogue):
    """One revision's shipped catalogue against its receipt; returns those
    files relative to map_dir."""
    cat_key = catalogue['key']
    catalogue_dir = map_dir / revision / 'catalogues' / cat_key
    data = (catalogue_dir / 'manifest.json').read_bytes()
    if (len(data) != catalogue['manifest']['bytes']
            or hashlib.sha256(data).hexdigest() != catalogue['manifest']['sha256']):
        p.error('shipped catalogue manifest does not match its receipt')
    cat_manifest = json.loads(data)
    if cat_manifest['identity'] != catalogue['identity'] or cat_manifest['key'] != cat_key:
        p.error('shipped catalogue manifest belongs to another catalogue identity')
    payload = (catalogue_dir / 'client-pois.json').read_bytes()
    if (len(payload) != cat_manifest['payload']['bytes']
            or hashlib.sha256(payload).hexdigest() != cat_manifest['payload']['sha256']):
        p.error('shipped catalogue payload does not match its receipt')
    pois = json.loads(payload)
    if (pois['identity'] != catalogue['identity']
            or len(pois['records']) != cat_manifest['record_count']):
        p.error('shipped catalogue payload belongs to another catalogue identity')
    if (cat_manifest['record_count'] != catalogue['records']
            or cat_manifest['payload']['bytes'] != catalogue['payload_bytes']):
        p.error('shipped map catalogue does not match its description totals')
    return {f'{revision}/{SHIPPED_CATALOGUE_NAME}',
            f'{revision}/catalogues/{cat_key}/manifest.json',
            f'{revision}/catalogues/{cat_key}/client-pois.json'}


def verify_map_bundle(p, map_dir, revision, images, catalogue):
    """One revision's shipped files against its receipt, and nothing else under
    map/<revision>/. Returns those files relative to map_dir."""
    expected = _verify_map_images(p, map_dir, revision, images)
    expected |= _verify_map_catalogue(p, map_dir, revision, catalogue)
    actual = {f.relative_to(map_dir).as_posix()
              for f in (map_dir / revision).rglob('*') if f.is_file()}
    if actual != expected:
        p.error('unexpected shipped map files: ' + ', '.join(sorted(actual ^ expected)[:5]))
    return expected


def verify_map_tree(p, map_dir, expected):
    """Nothing under map/ beyond the verified revision bundles."""
    actual = {f.relative_to(map_dir).as_posix() for f in map_dir.rglob('*') if f.is_file()}
    if actual != expected:
        p.error('unexpected files under map/: ' + ', '.join(sorted(actual ^ expected)[:5]))


def verify_staged(p, output, manifest):
    """Re-hash every staged file against release-manifest.json."""
    listed = set(manifest['files']) | {'release-manifest.json'}
    actual = {f.relative_to(output).as_posix() for f in output.rglob('*') if f.is_file()}
    if actual != listed:
        p.error('staged files differ from the release manifest: '
                + ', '.join(sorted(actual ^ listed)[:5]))
    for name, row in manifest['files'].items():
        path = output / name
        if path.stat().st_size != row['bytes'] or digest(path) != row['sha256']:
            p.error('staged file does not match the release manifest: ' + name)