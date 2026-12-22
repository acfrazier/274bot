# Write a quest guide for the Quester

> **Who this is for:** you want to write or change a quest guide that the Quester runs. When you finish, you have a guide file that the Quester accepts. To run guides from a folder, see [Quester: run guides from a folder](../manual/built-in-scripts.md#quester-run-guides-from-a-folder).

A quest guide is one JSON file for one quest. It lists what the bot needs before it starts, then the steps for each stage of the quest.

## Quest guide files

Name the file `<id>.json`. The `id` inside the file matches the file name. Unknown keys are rejected. This is the guide for Cook's Assistant:

```json
{
  "id": "cook",
  "display": "Cook's Assistant",
  "varp": "cookquest",
  "complete": 2,
  "items": [
    { "item": "egg", "qty": 1 },
    { "item": "bucket_milk", "qty": 1 },
    { "item": "pot_flour", "qty": 1 }
  ],
  "sequences": [
    {
      "stage": 0,
      "comment": "Accept Cook's Assistant in Lumbridge Castle kitchen",
      "steps": [
        {
          "kind": "talk",
          "npc": "Cook",
          "tile": [3209, 3214, 0],
          "radius": 2,
          "choices": ["What's wrong?", "Yes, I'll help you."]
        }
      ]
    },
    {
      "stage": 1,
      "steps": [
        {
          "kind": "acquire",
          "item": "pot_empty",
          "qty": 1,
          "skip_if": { "has_item": "pot_flour" }
        },
        { "kind": "acquire", "item": "egg", "qty": 1 },
        {
          "kind": "acquire",
          "item": "bucket_empty",
          "qty": 1,
          "skip_if": { "has_item": "bucket_milk" }
        },
        { "kind": "acquire", "item": "bucket_milk", "qty": 1, "method": "craft" },
        { "kind": "acquire", "item": "pot_flour", "qty": 1 },
        { "kind": "talk", "npc": "Cook", "tile": [3209, 3214, 0], "radius": 2 }
      ]
    }
  ]
}
```

Only `id`, `display`, `varp` and `sequences` are required. Item names are the names the game data knows, such as `bucket_milk`.

| Key | What it does |
| --- | --- |
| `complete` | The varp value that means the quest is done. |
| `complete_bit` | The bit of a bit-flag varp that means the quest is done. Use it instead of `complete`. |
| `members` | `true` blocks Start on a free world. |
| `min_qp` | The quest points the bot needs. |
| `prereqs` | Quest ids that must be finished first. |
| `skills` | Rows of `skill` and `level` that the bot needs. |
| `extra_coins` | Coins the quest spends outside the item list, such as fares. |
| `must_keep` | Items the bot never banks or drops. |
| `items` | Items checked before the first step. Each row has `item`, `qty`, `method` and `optional`. |
| `gear` | A combat check with `style`, `locked_slots` and `forbid_slots`. |
| `food_hp` | The hitpoints of food to carry. `reserved_slots` sets the pack slots kept free for quest items. |
| `macros` | Named step lists that a `call` step runs. |

## Stages and steps

Each sequence runs when the quest varp matches its `stage`. Set `stage_max` to cover a range of values. A sequence may carry `journal_markers`: text from the quest journal that lets the Quester resume mid-quest when the varp is not sent.

When a sequence ends and the stage has not changed after about 20 ticks, the Quester runs it again. After three repeats it stops with `stage-did-not-advance`.

Every step has a `kind`, an optional `comment` and an optional `skip_if`. These are the kinds:

| Kind | What it does | Keys |
| --- | --- | --- |
| `talk` | Talks to an NPC and picks the `choices` in order. | `npc` or `npc_id`, `tile`, `radius`, `action`, `continue_only`, `until_dialog`, `until_item` |
| `interact` | Clicks an object, NPC, ground item or item. | `target_kind`, `name` or `id`, `action`, `tile`, `radius`, `choices`, `until_item`, `until_qty`, `until_chat`, `until_in_area`, `until_not_in_area`, `drop_items` |
| `use` | Uses an item on a target. | `item`, `target_kind`, `target` or `target_id`, `tile`, `repeat`, `skip_if_missing` |
| `acquire` | Gets an item from the bank, a shop, the ground, gathering or crafting. | `item`, `qty`, `method` (`auto`, `bank`, `shop`, `ground`, `gather`, `craft`) |
| `equip` | Wears the best gear and packs food. | `style` (`melee`, `ranged`, `magic`, `unarmed`), `locked_slots`, `forbid_slots`, `food_hp`, `min_free_slots`, `unequip_only` |
| `combat` | Fights an NPC with Combat. | `npc` or `npc_id`, `tile`, `radius`, `neural`, `loot`, `kill_count`, `budget_ticks` |
| `walk` | Walks to a tile. | `tile`, `radius`, `direct` |
| `widget` | Clicks an interface component. | `component_id`, `make_slot`, `make_item_id`, `target`, `repeat`, `until_chat` |
| `wait` | Waits for ticks or a chat line. | `ticks`, `until_chat`, `close_modal`, `no_eat` |
| `custom` | Runs a built-in puzzle handler. | `handler`, `args` |
| `repeat` | Runs `steps` again until `until` holds or `max_iters` is reached. | `steps`, `until`, `max_iters` |
| `call` | Runs the macro called `name`. | `name` |

Steps that move the bot also accept `allow_wilderness` and `allow_teleports`. Steps that can fail, such as `talk` and `walk`, accept `rewind_to`: the index of an earlier step to return to when the step is blocked.

## Skip conditions

`skip_if` skips a step that has already been done. Keys in one condition must all hold. `any` is a list of conditions where one is enough. An empty condition never skips.

| Key | The step is skipped when |
| --- | --- |
| `has_item`, `has_qty` | The pack holds the item, at least `has_qty` times. |
| `lacks_item` | The pack does not hold the item. |
| `worn_item` | The bot wears the item. |
| `in_area`, `not_in_area` | The bot is inside or outside `[min_x, min_z, max_x, max_z, level]`. |
| `on_level` | The bot is on that level. |
| `chat_contains` | A chat line since the step began contains the text. |
| `varp_bit_set`, `varp_bit_clear` | That bit of the quest varp is set or clear. |

## Check a guide

Start the Quester on the quest. A bad guide stops the start and names the problem, for example `invalid-quest-doc` with the unknown item, NPC, skill or macro. A missing item stops the run with `preflight-shortage` and lists the shortages.

To check the file shape in an editor or a script, validate it against the JSON Schema in the source tree. [Quest paths for contributors](../dev/quest-paths.md) names the schema and the tests that cover the bundled guides.
