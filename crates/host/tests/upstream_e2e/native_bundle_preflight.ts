import { readFileSync } from 'node:fs';

const check = /^const bundleSha256 = await attestBundle\(bundleUrl\)\.catch\(\(error: unknown\) => \{ client\.cleanup\(\); throw error; \}\);$/gm;

/** The native transport has no browser bundle. Keep the report field, but never invent a digest. */
export function nativeBundleSource(path: string) {
    const source = readFileSync(path, 'utf8');
    const matches = source.match(check);
    if (matches?.length !== 1) throw new Error('unrecognized browser-bundle preflight in native test entry');
    return {
        contents: source.replace(check,
            "const bundleSha256 = null; console.info('native transport: browser bundle preflight not applicable');"),
        loader: 'ts' as const,
    };
}
