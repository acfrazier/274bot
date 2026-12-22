# Offline player-save fixture tools

These tools write account save files (`.sav`) for harness preparation without a
running engine. The writer uses the engine's own `Player.save()` and checks the
result with `PlayerLoading.verify` and `PlayerLoading.load`. It never edits the
engine tree.

| File | Role |
| --- | --- |
| `write_player_fixture.ts` | The writer. Flags: `--username NAME` (1–12 letters, digits or underscore), `--output PATH.sav`, `--fixture thiever` (default `thiever`), `--profile main`, `--receipt PATH.json`, `--overwrite`, `--server-root PATH`. Refuses to overwrite an existing save without `--overwrite`. |
| `run_write_player_fixture.sh` | Bundles the writer with `esbuild` from the engine's own `node_modules`, using the stubs in `stubs/` for the `World`, `Environment`, network-player and bzip2 modules, and keeps the real bzip2 wasm for pack loads. Exits 2 when the engine root is missing or lacks the engine sources or `esbuild`. |

## Engine root

One root feeds the source, modules, `data/pack`, bzip2 and the receipt:
`--server-root` on the command line wins over `SERVER_ROOT`, which wins over
`BOT_SERVER_ROOT`. There is no machine default. A missing root, an empty
`--server-root` value or a root without the engine sources exits 2 and names
the variables.

## Example

```sh
./tools/harness/run_write_player_fixture.sh \
  --username fixtest01 \
  --output /tmp/fixtest01.sav \
  --receipt /tmp/fixtest01.receipt.json \
  --fixture thiever \
  --server-root /path/to/engine \
  --overwrite
```
