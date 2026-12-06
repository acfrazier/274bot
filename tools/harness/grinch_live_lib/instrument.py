"""Source-instrumentation patches that add GRINCH receipt logging to scratch copies."""
from __future__ import annotations

import difflib
import hashlib
from pathlib import Path

from grinch_live_lib.core import digest_file, dump


def instrument_obj_lifecycle(engine: Path, directory: Path, canonical: Path | None = None) -> None:
    """Log real static removal/respawn events in owned copies, without altering them."""
    patches = (
        ("src/engine/World.ts",
         "            obj.setLifeCycle(adjustedDuration);\n",
         '            console.log("GRINCH_OBJ_REMOVE " + JSON.stringify({ cycle: this.currentTick, item_id: obj.type, tile: { x: obj.x, z: obj.z, plane: obj.level } }));\n'),
        ("src/engine/entity/Obj.ts",
         "                World.addObj(this, Obj.NO_RECEIVER, 0);\n",
         '                console.log("GRINCH_OBJ_RESPAWN " + JSON.stringify({ cycle: World.currentTick, item_id: this.type, tile: { x: this.x, z: this.z, plane: this.level } }));\n'),
    )
    changes = []
    sources = []
    for relative, anchor, receipt in patches:
        path = engine / relative
        original = path.read_text(encoding="utf-8")
        if "GRINCH_OBJ_" in original or original.count(anchor) != 1:
            raise ValueError(f"scratch lifecycle receipt anchor is absent, repeated or already instrumented: {relative}")
        source_line = original[:original.index(anchor)].count("\n") + 1
        patched = original.replace(anchor, anchor + receipt, 1)
        path.write_text(patched, encoding="utf-8")
        changes.extend(difflib.unified_diff(
            original.splitlines(keepends=True), patched.splitlines(keepends=True),
            fromfile=f"source/{relative}", tofile=f"scratch/{relative}"))
        sources.append({
            "path": relative, "source_line": source_line,
            "source_sha256": hashlib.sha256(original.encode()).hexdigest(),
            "instrumented_sha256": digest_file(path),
        })
    diff = "".join(changes)
    sha256 = hashlib.sha256(diff.encode()).hexdigest()
    destinations = [directory]
    if canonical is not None and canonical != directory:
        destinations.append(canonical)
    for destination in destinations:
        path = destination / "obj-lifecycle-instrumentation.diff"
        if path.exists() and path.read_text(encoding="utf-8") != diff:
            raise ValueError("scratch copies have different lifecycle receipt instrumentation")
        path.write_text(diff, encoding="utf-8")
        (destination / "obj-lifecycle-instrumentation.sha256").write_text(
            sha256 + "  obj-lifecycle-instrumentation.diff\n", encoding="utf-8")
        dump(destination / "obj-lifecycle-instrumentation.json", {
            "scope": "scratch_copy_log_only", "sha256": sha256, "sources": sources,
            "removal_prefix": "GRINCH_OBJ_REMOVE ", "respawn_prefix": "GRINCH_OBJ_RESPAWN ",
        })


def instrument_cycles(engine: Path, directory: Path) -> None:
    """Observe actual scratch phases and packet sequences without changing game logic."""
    path = engine / "src/engine/World.ts"
    original = path.read_text(encoding="utf-8")
    if "GRINCH_CYCLE" in original:
        raise ValueError("scratch World.ts was already instrumented")
    fields = """    private grinchObjectTurn: number = 0;
    private readonly grinchOutputSequences = new Map<string, number>();
    private grinchCycle = {
        cycle: 0,
        object_turn: 0,
        phase_order: [] as string[],
        active_actors: [] as {
            actor: { account_id: string; player_name: string };
            active: boolean;
            player_info_sequence: number;
            tile: { x: number; z: number; plane: number };
        }[],
        player_processing_order: [] as string[]
    };
"""
    replacements = _cycle_replacements(fields)
    patched = original
    for before, after in replacements:
        if patched.count(before) != 1:
            raise ValueError(f"scratch World.ts phase anchor is not unique: {before!r}")
        patched = patched.replace(before, after, 1)
    path.write_text(patched, encoding="utf-8")
    (directory / "cycle-instrumentation.diff").write_text("".join(difflib.unified_diff(
        original.splitlines(keepends=True), patched.splitlines(keepends=True),
        fromfile="source/src/engine/World.ts", tofile="scratch/src/engine/World.ts")),
        encoding="utf-8")
    dump(directory / "cycle-instrumentation.json", {
        "path": "src/engine/World.ts",
        "source_sha256": hashlib.sha256(original.encode()).hexdigest(),
        "instrumented_sha256": digest_file(path),
        "scope": "scratch_copy_log_only",
        "cycle_prefix": "GRINCH_CYCLE ",
        "client_output_prefix": "GRINCH_CLIENT_OUTPUT ",
        "player_info_sequence_origin": 1,
        "active_actor_sequence_field": "player_info_sequence",
        "active_actor_sequence_origin": "grinchOutputSequences_after_processClientsOut",
        "object_turn_origin": "first_completed_processZones_is_1",
        "phase_hook_count": len(replacements),
    })


def _cycle_replacements(fields: str) -> list[tuple[str, str]]:
    return [
        ("    currentTick: number = 0; // the current tick of the game world.\n",
         "    currentTick: number = 0; // the current tick of the game world.\n" + fields),
        ("            const drift: number = Math.max(0, start - this.nextTick);\n",
         """            const drift: number = Math.max(0, start - this.nextTick);
            this.grinchCycle.cycle = this.currentTick;
            this.grinchCycle.phase_order.length = 0;
            this.grinchCycle.player_processing_order.length = 0;
"""),
        ("            this.processPlayers();\n",
         """            this.processPlayers();
            this.grinchCycle.phase_order.push("player_processing");
"""),
        ("            this.processZones();\n",
         """            this.processZones();
            this.grinchCycle.object_turn = ++this.grinchObjectTurn;
            this.grinchCycle.phase_order.push("object_lifecycle");
"""),
        ("            this.processClientsOut();\n",
         """            this.processClientsOut();
            this.grinchCycle.phase_order.push("client_output");
            this.grinchCycle.active_actors = Array.from(this.playerLoop.all(), player => ({
                actor: { account_id: player.username, player_name: player.displayName },
                active: true,
                player_info_sequence: this.grinchOutputSequences.get(player.username) ?? 0,
                tile: { x: player.x, z: player.z, plane: player.level }
            }));
            console.log("GRINCH_CYCLE " + JSON.stringify(this.grinchCycle));
"""),
        ("""    private processPlayers(): void {
        const start: number = Date.now();

        for (const player of this.playerLoop.all()) {
""",
         """    private processPlayers(): void {
        const start: number = Date.now();

        for (const player of this.playerLoop.all()) {
            this.grinchCycle.player_processing_order.push(player.username);
"""),
        ("                player.updatePlayers();\n",
         """                player.updatePlayers();
                const grinchPlayerInfoSequence = (this.grinchOutputSequences.get(player.username) ?? 0) + 1;
                this.grinchOutputSequences.set(player.username, grinchPlayerInfoSequence);
"""),
        ("                player.encodeOut();\n",
         """                player.encodeOut();
                console.log("GRINCH_CLIENT_OUTPUT " + JSON.stringify({
                    cycle: this.currentTick,
                    actor: { account_id: player.username, player_name: player.displayName },
                    player_info_sequence: grinchPlayerInfoSequence
                }));
"""),
    ]


def instrument_take_receipts(engine: Path, directory: Path) -> None:
    """Bind each actual server object-option result to its input-processing cycle."""
    path = engine / "src/network/game/client/handler/OpObjHandler.ts"
    original = path.read_text(encoding="utf-8")
    if "GRINCH_TAKE_RECEIVE" in original:
        raise ValueError("scratch OpObjHandler.ts was already instrumented")
    anchor = "        const { x, z, obj: objId } = message;\n"
    rejected = "            return false;\n"
    accepted = "        return true;\n"
    declaration = "export default class OpObjHandler extends ClientGameMessageHandler<OpObj> {\n"
    if (original.count(anchor) != 1 or original.count(rejected) != 4
            or original.count(accepted) != 1 or original.count(declaration) != 1):
        raise ValueError("scratch OpObjHandler.ts return anchors changed")
    receipt = """        const grinchReceipt = (accepted: boolean, reason: string, action: string | null = null): void => {
            console.log("GRINCH_TAKE_RECEIVE " + JSON.stringify({
                receipt_sequence: ++grinchTakeReceiveSequence,
                cycle: World.currentTick,
                actor: { account_id: player.username, player_name: player.displayName },
                item_id: objId,
                tile: { x, z, plane: player.level },
                option: message.op,
                action,
                accepted,
                reason
            }));
        };
"""
    patched = original.replace(declaration, "let grinchTakeReceiveSequence = 0;\n\n" + declaration, 1)
    patched = patched.replace(anchor, anchor + receipt, 1)
    patched = patched.replace(rejected,
                              '            grinchReceipt(false, "handler_rejected");\n' + rejected)
    patched = patched.replace(accepted,
                              '        grinchReceipt(true, "interaction_armed", type.op[message.op - 1] ?? null);\n' + accepted,
                              1)
    path.write_text(patched, encoding="utf-8")
    (directory / "take-instrumentation.diff").write_text("".join(difflib.unified_diff(
        original.splitlines(keepends=True), patched.splitlines(keepends=True),
        fromfile="source/src/network/game/client/handler/OpObjHandler.ts",
        tofile="scratch/src/network/game/client/handler/OpObjHandler.ts")),
        encoding="utf-8")
    dump(directory / "take-instrumentation.json", {
        "path": "src/network/game/client/handler/OpObjHandler.ts",
        "source_sha256": hashlib.sha256(original.encode()).hexdigest(),
        "instrumented_sha256": digest_file(path),
        "scope": "scratch_copy_log_only",
        "prefix": "GRINCH_TAKE_RECEIVE ",
        "receipt_sequence_origin": 1,
        "rejected_return_hook_count": 4,
        "armed_return_hook_count": 1,
    })