# 274bot docs

Find the page for your task. There are three doors: use 274bot, write scripts for
it, or work on its code.

## I want to use 274bot

| I want to… | Read |
| --- | --- |
| Install it and run it for the first time | [Install and first run](manual/install-and-first-run.md) |
| Fix a first-start problem | [Troubleshooting in FIRST-START.md](../FIRST-START.md#troubleshooting) |
| Learn the window and what its buttons do | [Use the panel window](manual/panel.md) |
| Run bots in a terminal, for example on a server | [Terminal app guide](api/tui.md) |
| Add, change or remove accounts | [Manage your accounts and log in](manual/profiles-and-accounts.md) |
| Move accounts over from rs2b0t | [Import your accounts from rs2b0t](manual/importing-from-rs2b0t.md) |
| Understand why a bot waits to log in | [The login messages](manual/profiles-and-accounts.md#read-the-login-messages) |
| Choose a game server, world or revision | [Choose a game server and a world](manual/servers-and-worlds.md) |
| Look up every setting of a server entry | [Server reference](reference/server-profiles.md) |
| Look up the exact login limits or the vault file format | [Login limits](api/login.md) and [Vault](api/vault.md) |
| Start, pause and stop scripts, and set their options | [Run scripts on your bots](manual/running-scripts.md) |
| Learn what the Quester, Gatherer, Grinch and Sherlock do, and their settings | [The built-in scripts](manual/built-in-scripts.md) |
| Control many bots together, walk them as a group, move them to another world | [Work with many bots](manual/fleet-and-groups.md) |
| Look up what each Fleet button does | [Fleet actions](reference/fleet-actions.md) |
| Change the app, walking and script options | [Change the settings](manual/settings.md) |
| Let a neural policy fight for your bots | [Fight with a neural policy](manual/neural-combat.md) |
| Send bots across the map | [Navigation](api/nav.md) |
| Upgrade saved state to 0.3.2 | [Upgrading to 0.3.2](../FIRST-START.md#upgrading-to-032) |
| Upgrade from 0.1.9.1 or read earlier release changes | [Upgrade guide](upgrade-0.2.0.md) |
| See what changed in each release | [CHANGELOG](../CHANGELOG.md) |
| Look up a word | [Glossary](manual/glossary.md) |

Some of these pages are long and mix everyday use with developer detail. Use the
headings to jump to the part you need.

## I want to write scripts

| I want to… | Read |
| --- | --- |
| Write a native Luau script and look up its API | [Writing Luau scripts](api/writing-luau-scripts.md), [Luau API v2](api/luau-api-v2.md), and [type definitions](api/luau-api-v2.d.luau) |
| Study a complete multi-bot Luau boss script | [Kalphite Queen team (`kalphite_queen.luau`)](examples/kalphite_queen.luau) |
| Study a Wilderness neural PvP duel / squad script | [Wilderness PvP Duel (`wildy_pvp_duel.luau`)](examples/wildy_pvp_duel.luau) |
| See which rs2b0t scripts and calls run | [Scripts](api/script.md) |
| Write or load a quest guide for the Quester | [Quest guides](scripting/quest-guides.md) |
| Wrap and tune `api.combat.neural` in a Luau script | [Tuning neural combat scripts](scripting/neural-combat.md) |
| Review compat JS examples | [Example scripts](../crates/script-js/examples/) |
| Test a script against a local game server | [Reusable live harness](dev/harness.md) |
| Write a test scenario as a Luau file | [Luau File scenarios](dev/luau-scenarios.md) |

## I want to work on 274bot

| I want to… | Read |
| --- | --- |
| Build it, test it and send a change | [CONTRIBUTING.md](../CONTRIBUTING.md) |
| Build from source and run the live tests | [Build from source](dev/build-from-source.md) |
| Run it against my own game server, or learn how the cache works | [Cache and local engine](dev/cache-and-local-engine.md) |
| Reproduce the architecture check, or change a crate dependency | [Architecture check in detail](dev/architecture-check.md) |
| Regenerate the game data the app ships with | [Generate the selected game data](dev/selected-data-generation.md) |
| Learn the crates and who owns what | [Architecture](dev/architecture.md) |
| Change navigation generation or the V21 pack format | [Baked reachability contract](dev/baked-reachability.md) |
| Change where the bot stands to use a loc, NPC or ground item | [Reach rules](dev/reach.md) |
| Change the Quester guide format or step handlers | [Quest paths for contributors](dev/quest-paths.md) |
| Train an RL policy against the Gym, export weights, or run policies in pure Rust | [RL Gym and policy inference](dev/rl-gym.md) |
| Learn the terms the code uses | [CONTEXT.md](../CONTEXT.md) |
| Read the Rust API for reading and acting | [Reference pages in `docs/api`](api/README.md) |
| Run end-to-end tests | [Live tests](dev/build-from-source.md#live-tests) |
| Check which saved formats load | [Upgrading to 0.3.2](../FIRST-START.md#upgrading-to-032) and [CHANGELOG](../CHANGELOG.md) |
| See open known issues and not-in-release items | [GitHub issues](https://github.com/acfrazier/274bot/issues?q=label%3Aknown-issue) |
| Write or edit a doc | [Writing docs](dev/writing-docs.md) |

Credits and licenses: [NOTICE.md](../NOTICE.md).
