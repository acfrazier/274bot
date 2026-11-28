#!/usr/bin/env python3
"""Stage release binaries, navigation and the WalkTo map bundle; optionally
Developer-ID sign macOS.

Build first with the local-data wrapper, then cargo build --locked --release
with default features. Every platform ships panel-play and tui-play. The
input must be the Cargo profile directory containing nav/<revision> outputs.
Revision 289 packages also ship the WalkTo map catalogue and terrain: the
staged tui-play bakes them from the local client cache and decoded snapshot
(--map-cache and --map-unpack; by default the GAME_DATA_289_ENGINE cache and
BOT_NAV_SNAPSHOT_ROOT). Revision 377 ships them only with both flags. Further
revisions' bundles come from --extra-map-cache and --extra-map-unpack (REV=PATH).
Each bundle is verified under map/<revision>/. --check stages into a temporary directory,
verifies every staged file against the same-build receipt, prints a summary
and removes it. This tool never publishes a release or uploads to Apple's
notary service.
"""
import argparse
import hashlib
import json
import os
import plistlib
import re
import shutil
import subprocess
import tempfile
from pathlib import Path

SHIPPED_IMAGES_NAME = '274bot.mapimages.json'
SHIPPED_CATALOGUE_NAME = '274bot.mapcatalogue.json'


def run(*args):
    return subprocess.check_output(args, text=True).strip()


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


def verify_map_bundle(p, map_dir, revision, images, catalogue):
    """One revision's shipped files against its receipt, and nothing else under
    map/<revision>/. Returns those files relative to map_dir."""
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
    expected |= {f'{revision}/{SHIPPED_CATALOGUE_NAME}',
                 f'{revision}/catalogues/{cat_key}/manifest.json',
                 f'{revision}/catalogues/{cat_key}/client-pois.json'}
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


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--platform', choices=['macos', 'windows', 'linux'], required=True)
    p.add_argument('--input', type=Path, required=True)
    p.add_argument('--output', type=Path)
    p.add_argument('--build-receipt', type=Path, required=True,
                   help='JSON with host_commit, client_commit, target, rustc, features, built_at')
    p.add_argument('--revision', choices=['274', '289', '377'], default='289')
    p.add_argument('--extra-revision', action='append', choices=['274', '289', '377'], default=[],
                   help='additional nav/<revision> directories to bundle alongside --revision')
    p.add_argument('--app-profile', default='rs2b2t',
                   help='servers.json profile name for Finder launch')
    p.add_argument('--sign-identity', help='Developer ID Application identity SHA-1')
    p.add_argument('--keychain', type=Path, default=os.environ.get('RELEASE_KEYCHAIN'),
                   help='macOS keychain path for identity lookup and signing')
    p.add_argument('--map-cache', type=Path,
                   help='jag directory of the client cache the map bundle is baked from '
                        '(revision 289 default: the nav build\'s engine data/pack/client; '
                        'revision 377 needs it with --map-unpack)')
    p.add_argument('--map-unpack', type=Path,
                   help='snapshot root holding that cache\'s decoded snapshot (revision 289 '
                        'default: the nav build\'s BOT_NAV_SNAPSHOT_ROOT)')
    p.add_argument('--extra-map-cache', action='append', default=[], metavar='REV=PATH',
                   help='client cache for an extra revision\'s map bundle, e.g. 377=DIR; '
                        'pair it with --extra-map-unpack for the same revision')
    p.add_argument('--extra-map-unpack', action='append', default=[], metavar='REV=PATH',
                   help='decoded snapshot root for an extra revision\'s map bundle, e.g. 377=DIR')
    p.add_argument('--check', action='store_true',
                   help='stage into a temporary directory, verify, print a summary and remove it')
    a = p.parse_args()
    root = Path(__file__).resolve().parents[2]
    metadata = json.loads(run('cargo', 'metadata', '--locked', '--no-deps', '--format-version', '1',
                              '--manifest-path', str(root / 'Cargo.toml')))
    version = next(x['version'] for x in metadata['packages'] if x['name'] == 'panel')
    # Public name (e.g. "alpha 3") has one source: the panel's build line.
    build_info = (root / 'crates/panel/src/build_info.rs').read_text()
    release = re.search(r'pub const RELEASE: &str = "([^"]+)";', build_info).group(1).title()
    receipt = json.loads(a.build_receipt.read_text())
    for key in ('host_commit', 'client_commit', 'target', 'rustc', 'features', 'built_at', 'files'):
        if key not in receipt:
            p.error('missing build receipt field: ' + key)
    if receipt['features'] != 'default':
        p.error('release packages require default features')
    if a.platform == 'macos' and not a.app_profile:
        p.error('--app-profile is required for a macOS bundle')
    if a.sign_identity and a.platform != 'macos':
        p.error('--sign-identity is only supported on macOS')
    if a.check and (a.output or a.sign_identity):
        p.error('--check stages into a temporary directory; drop --output and --sign-identity')
    if not a.check and not a.output:
        p.error('--output is required')
    if a.sign_identity:
        identity_args = ['security', 'find-identity', '-v', '-p', 'codesigning']
        if a.keychain:
            identity_args.append(str(a.keychain))
        identities = run(*identity_args)
        matches = [line for line in identities.splitlines()
                   if a.sign_identity in line and 'Developer ID Application:' in line]
        if not matches:
            p.error('a valid Developer ID Application identity is required')
    # Refuse to overwrite an earlier package or mix old and new artifacts.
    if a.output and a.output.exists():
        p.error('output already exists')
    suffix = '.exe' if a.platform == 'windows' else ''
    # Every platform ships the panel beside the TUI. The panel's fonts are
    # compiled in; it reads only the adjacent nav/ and map/ resources.
    names = ['panel-play', 'tui-play']
    nav_revisions = [a.revision]
    for extra in a.extra_revision:
        if extra not in nav_revisions:
            nav_revisions.append(extra)
    # Map bundles: the primary revision's, then each extra revision's. 289 keeps
    # its local-generator defaults; 377 needs its cache and snapshot named.
    default_cache, default_unpack = nav_build_inputs()
    bakes = []
    if a.revision == '289':
        map_cache = a.map_cache or default_cache
        map_unpack = a.map_unpack or default_unpack
        if map_cache is None or map_unpack is None:
            p.error('revision 289 requires --map-cache and --map-unpack (or '
                    'GAME_DATA_289_ENGINE and BOT_NAV_SNAPSHOT_ROOT)')
        bakes.append((a.revision, map_cache, map_unpack))
    elif a.map_cache or a.map_unpack:
        if a.revision != '377':
            p.error('--map-cache and --map-unpack apply to revisions 289 and 377 only')
        if not (a.map_cache and a.map_unpack):
            p.error('a revision 377 map bundle needs both --map-cache and --map-unpack')
        bakes.append((a.revision, a.map_cache, a.map_unpack))
    extra_caches = revision_paths(p, '--extra-map-cache', a.extra_map_cache)
    extra_unpacks = revision_paths(p, '--extra-map-unpack', a.extra_map_unpack)
    if extra_caches.keys() != extra_unpacks.keys():
        p.error('--extra-map-cache and --extra-map-unpack must name the same revisions')
    for rev in extra_caches:
        if rev == a.revision:
            p.error(f'extra map bundle {rev} repeats --revision')
        if rev not in nav_revisions:
            p.error(f'extra map bundle {rev} needs --extra-revision {rev}')
        bakes.append((rev, extra_caches[rev], extra_unpacks[rev]))
    for rev, cache, unpack in bakes:
        if rev not in ('289', '377'):
            p.error(f'map bundles exist for revisions 289 and 377 only, not {rev}')
        for label, path in (('--map-cache', cache), ('--map-unpack', unpack)):
            if not path.is_dir():
                p.error(f'{label} {path} is not a directory (a local map-bake input)')

    nav_names = ['274bot.navpack', '274bot.navflags', '274bot.navreach',
                 '274bot.navcanlight', '274bot.navpois']
    required_nav = [a.input / 'nav' / rev / n for rev in nav_revisions for n in nav_names]
    for path in [a.input / (n + suffix) for n in names] + required_nav:
        if not path.is_file():
            p.error('missing required artifact: ' + str(path))
    for path in [a.input / (n + suffix) for n in names] + required_nav:
        relative = str(path.relative_to(a.input)).replace('\\', '/')
        if receipt['files'].get(relative) != digest(path):
            p.error('artifact does not match build receipt: ' + relative)
    # Inputs are validated: only now does --check create its scratch directory,
    # and the finally below removes it whatever happens next.
    scratch = Path(tempfile.mkdtemp(prefix='274bot-package-check-')) if a.check else None
    output = scratch / 'package' if a.check else a.output
    try:
        output.mkdir(parents=True)
        for name in names:
            shutil.copy2(a.input / (name + suffix), output / (name + suffix))
        for rev in nav_revisions:
            nav = a.input / 'nav' / rev
            nav_out = output / 'nav' / rev
            nav_out.mkdir(parents=True)
            for name in nav_names:
                shutil.copy2(nav / name, nav_out / name)
        # Map bundles: each baked revision lands in map/<revision>/ and is verified
        # there; a package without map inputs ships none.
        map_images = map_catalogue = None
        extra_maps = {}
        map_files = set()
        for rev, cache, unpack in bakes:
            images, catalogue, files = ship_map_bundle(
                p, output / ('tui-play' + suffix), output, rev, cache, unpack)
            map_files |= files
            if rev == a.revision:
                map_images, map_catalogue = images, catalogue
            else:
                extra_maps[rev] = {'map_images': images, 'map_catalogue': catalogue}
        if bakes:
            verify_map_tree(p, output / 'map', map_files)
        for name in ('LICENSE', 'NOTICE.md', 'FIRST-START.md'):
            shutil.copy2(root / name, output / name)
        signed = []
        if a.platform == 'macos':
            app = output / '274bot.app'
            macos = app / 'Contents/MacOS'
            resources = app / 'Contents/Resources'
            macos.mkdir(parents=True)
            resources.mkdir()
            shutil.copy2(a.input / 'panel-play', macos / 'panel-play')
            shutil.copytree(output / 'nav', resources / 'nav')
            if bakes:
                shutil.copytree(output / 'map', resources / 'map')
            info = {
                'CFBundleName': '274bot', 'CFBundleDisplayName': '274bot ' + release,
                'CFBundleIdentifier': 'com.acfrazier.274bot',
                'CFBundleExecutable': 'panel-play', 'CFBundlePackageType': 'APPL',
                'CFBundleShortVersionString': version, 'CFBundleVersion': version,
                'NSHighResolutionCapable': True,
                'LSEnvironment': {'BOT_SERVER_PROFILE': a.app_profile},
            }
            with (app / 'Contents/Info.plist').open('wb') as f:
                plistlib.dump(info, f)
            if a.sign_identity:
                entitlements = root / 'tools/release/macos-entitlements.plist'
                for target in [output / n for n in names] + [app]:
                    sign_command = [
                        'codesign', '--force', '--options', 'runtime', '--timestamp',
                        '--entitlements', str(entitlements),
                    ]
                    if a.keychain:
                        sign_command += ['--keychain', str(a.keychain)]
                    sign_command += ['--sign', a.sign_identity, str(target)]
                    subprocess.run(sign_command, check=True)
                    subprocess.run(['codesign', '--verify', '--strict', '--verbose=2', str(target)],
                                   check=True)
                    signed.append(str(target.relative_to(output)))
        receipt.update(version=version, release=release, platform=a.platform,
                       revision=int(a.revision), app_profile=a.app_profile,
                       signed=signed, notarized=False,
                       status='signed-staging' if signed else 'unsigned-staging')
        if len(nav_revisions) > 1:
            receipt['bundled_revisions'] = [int(rev) for rev in nav_revisions]
        if map_images:
            receipt['map_images'] = map_images
            receipt['map_catalogue'] = map_catalogue
        if extra_maps:
            receipt['extra_map_bundles'] = {rev: extra_maps[rev] for rev in sorted(extra_maps)}
        receipt['files'] = {f.relative_to(output).as_posix(): {'sha256': digest(f),
                                                              'bytes': f.stat().st_size}
                            for f in sorted(output.rglob('*')) if f.is_file()}
        (output / 'release-manifest.json').write_text(json.dumps(receipt, indent=2) + '\n')
        if a.check:
            verify_staged(p, output, receipt)
            summary = {
                'check': 'ok', 'platform': a.platform, 'revision': int(a.revision),
                'files': len(receipt['files']),
                'bytes': sum(row['bytes'] for row in receipt['files'].values()),
                'map_images': map_images, 'map_catalogue': map_catalogue,
            }
            if extra_maps:
                summary['extra_map_bundles'] = receipt['extra_map_bundles']
            print(json.dumps(summary, indent=2))
        else:
            print(output)
    finally:
        if scratch:
            shutil.rmtree(scratch)


if __name__ == '__main__':
    main()
