# First start

> **Who this is for:** you downloaded a 274bot package and want to see it run.
> At the end you have a bot logged in to the public server, ready for a script.

## Upgrading from 0.2.9

> **Read this before you start 0.3.0 on an existing 274bot home.** The change
> to your saved data and vault is one-way.

0.3.0 changes your saved data in two steps. On its first launch, before it asks
for your passphrase, it moves your saved preferences and server list (from
`servers.json`) into a new local-state database, `state/state.sqlite3`. When you
first unlock, it converts the vault you unlock to the new credential-only
format and moves each profile's settings out of it into the database. You
cannot undo either step.

- **0.2.9 cannot read a converted vault.** It reports the vault as corrupt
  (`unsupported format version`). Do **not** click **Reset vault** and do not use
  forgotten-passphrase recovery in 0.2.9 on a converted vault: that deletes your
  saved accounts.
- **Stop every 274bot process first** (the panel, the terminal app and any
  `host-play`). Do not copy files while 274bot runs.
- **Before you start 0.3.0, make a private backup of your whole 0.2.9 `.274bot`
  folder** (see [Where 274bot keeps its files](#where-274bot-keeps-its-files)).
  If you started 0.2.9 with `--vault` and the vault file is outside that folder,
  copy that file too. 0.2.9 has no `state/state.sqlite3`: it keeps its settings
  in separate files, so a copy of the vault alone does not save them. Keep the
  copies private.
- **To go back to 0.2.9, restore the whole old folder** from that snapshot, with
  every 274bot process stopped. Do not copy an old vault over a converted
  database: 0.3.0 refuses an old-format vault after the conversion.

### Backing up after you upgrade

Once 0.3.0 has converted your home, a backup or restore must pair the files.
Stop every 274bot process, then copy or restore together every vault file you
use (`vault`, `vault-*` or a custom vault name) **and** `state/state.sqlite3`
with its `-wal` and `-shm` files. Each profile's settings now live in the
database, not in the vault, so restoring a vault alone cannot bring your
profile settings back, and 0.3.0 refuses an old vault restored against the
converted database.

See `CHANGELOG.md` in the repository or the 0.3.0 release notes for full
migration details.

## What you need

- The package for your system: macOS on Apple Silicon, Windows (64-bit) or
  Linux (64-bit). Get it from the
  [Releases page](https://github.com/acfrazier/274bot/releases/latest).
- Your own account on the public game server, **rs2b2t**.
- An internet connection. The first start downloads the game files.

You do not need Rust or a game server of your own.

### System requirements

**macOS.** `panel-play` and `tui-play` need Apple Silicon running macOS 11.0 or
later.

**Windows.** `panel-play` uses Vulkan and falls back to Direct3D 12 when Vulkan
has no working GPU. It prefers the power-saving GPU, which on a laptop with two
GPUs is the integrated one that drives the screen. To choose otherwise, set
`WGPU_BACKEND=dx12` (or `vulkan`) and `WGPU_POWER_PREF=high` before you start it.
Windows also needs the Microsoft Visual C++ x64 runtime (`VCRUNTIME140.dll` and
`VCRUNTIME140_1.dll`).

**Linux.** You need glibc 2.39 or newer. `panel-play` needs an X11 or Wayland
session and Vulkan: the Vulkan loader plus a GPU driver, or Mesa lavapipe for
software rendering. `BOT_CPU=1` draws the game view on the CPU; the window still
uses Vulkan. On Ubuntu 24.04 the libraries come from `libasound2t64 libssl3t64
libx11-6 libx11-xcb1 libxcursor1 libxi6 libxkbcommon0 libxkbcommon-x11-0
libwayland-client0 libwayland-cursor0 libvulkan1 mesa-vulkan-drivers`.
`tui-play` needs only glibc and OpenSSL 3 (`libssl3t64`). The panel follows the
system's choice of graphics chip; `WGPU_POWER_PREF=low`, `high` or `none`
overrides that.

## Your first run

### macOS

1. Double-click the downloaded `.zip` file to unpack it.
2. Open `274bot.app`. The app starts on the rs2b2t server.
Then continue with [In the app](#in-the-app), which starts at step 3.

The `.zip` also holds `panel-play` and `tui-play`. They need the `nav` and `map`
folders next to them. The app has its own copies.

### Windows

1. Unpack the downloaded `.zip` file (right-click it, then **Extract All**).
2. In File Explorer, open the unpacked folder, type `powershell` in the address
   bar and press Enter. Run:

   ```
   .\panel-play.exe --profile rs2b2t
   ```

   To start with a double-click later, make a shortcut to `panel-play.exe` and
   add `--profile rs2b2t` after the path in the shortcut's **Target** box.
Then continue with [In the app](#in-the-app), which starts at step 3.

Keep the `nav` and `map` folders next to `panel-play.exe`.

### Linux

1. Unpack the download: `tar xzf 274bot-<version>-linux-x64.tar.gz`.
2. Open a terminal in the unpacked folder and run:

   ```
   ./panel-play --profile rs2b2t
   ```

Then continue with [In the app](#in-the-app), which starts at step 3.

Keep the `nav` and `map` folders next to `panel-play`.

### In the app

These steps are the same on every system.

3. **Wait for the loading bar.** A bar and a line such as **Checking game files**
   show what the app is doing. The first start downloads the game files and takes
   longer. Later starts reuse them.
4. **Create your vault.** The vault is the encrypted file that holds your
   accounts. In the panel on the right, type a passphrase into **new vault
   passphrase** and click **Create vault**. The passphrase must have at least one
   character that is not a space. It is not your game password. If you lose it,
   the only way back in is **Reset vault**, which deletes the vault and every
   saved account.
5. **Add your account.** Click **Profiles**, then **New profile**. Type your game
   username and password, then click **Save**. The window shows **Saved** and the
   new profile is selected. The app does not make an account for you.
6. **Log in.** Click **Log in** in the panel on the right. The bot's status shows
   **waiting in login queue** and then **logging in**. When the game appears, you
   are in. To skip this click next time, tick **Log in automatically** in the
   **Profiles** window.
7. **Start a script.** Click the closed **script** heading to open it, then click
   **Browse…**. The first time, a window may ask for your rs2b0t folder; click
   **Not now** if you have none. Then click a script and click **Start**. **Pause**
   and **Stop** sit next to it. **Script prefs** opens the script's settings.

Next time, open the app, type your passphrase, click **Unlock vault** and click
**Log in**.

## Where 274bot keeps its files

274bot keeps its files in the `.274bot` folder inside your home folder
(`C:\Users\<you>\.274bot` on Windows).

| File or folder | What it is |
| --- | --- |
| `vault-prod` (other servers use `vault`, `vault-*` or a custom name) | Your vault, with the username and password of each account |
| `unpack-289` | The game files that the first start downloaded |
| `state/state.sqlite3` | The local-state database, with its `-wal` and `-shm` files. It holds your server list, each profile's settings, your window layout and choices, and other saved data |
| `servers.json` | The old server list. Only older versions wrote it. After the first start of this version imported it, a change to this file does not change the server list. Edit servers in the app (**Servers**) instead |
| `panel-ui.json.migrated` | The old preferences file, kept after this version imported it |

## Troubleshooting

| What you see | Why | What to do |
| --- | --- | --- |
| Windows says `VCRUNTIME140.dll` or `VCRUNTIME140_1.dll` is missing | The Microsoft Visual C++ runtime is not installed. | Install the Microsoft Visual C++ x64 Redistributable, then start the app again. |
| The panel closes right after it starts on Linux with "importing the supplied dmabufs failed" | Your computer has two graphics chips. | Start it with `WGPU_POWER_PREF=high ./panel-play --profile rs2b2t`. |
| The window freezes for minutes at start on a Windows laptop | `WGPU_POWER_PREF=high` is set, and the laptop's dedicated GPU driver is slow to load. | Remove `WGPU_POWER_PREF` or set it to `low`. |
| The app says a local profile "needs an engine directory" | You started `panel-play` without `--profile`. | Start it with `--profile rs2b2t`. |
| An error appears instead of the loading bar, or the bar never finishes | The app cannot download the game files. | Check your internet connection and firewall, then start the app again. |
| "wrong passphrase" | The passphrase differs from the one you created. | Type it exactly as you created it. If you forgot it, click **Reset vault** and confirm. This deletes every saved account. |
| **Profiles** shows "vault is empty — New profile then Save", or `tui-play` opens its **New profile** form on an empty vault | You have not saved an account yet. | In `panel-play`, click **Profiles**, then **New profile**. In `tui-play`, fill in the **New profile** form that opens. Both use the same vault. |
| The status line stays on "waiting in login queue" | Bots log in one at a time, with a pause between logins. | Wait. A status such as "waiting in login queue (1/3): next in line, login rate cooldown (29 attempts), next try in 41 s" tells you how long. |
| The bot cannot log in and the log says "world full" | The world has no room. | A profile set to **auto** world tries the next world by itself. A profile set to one world stays there; set its world to **auto** in **Profiles**. |
| WalkTo asks "Bake WalkTo map terrain?" | Your game files differ from the ones the package was built with. | Click **Bake now**. It runs once, takes about 15 seconds, and later starts reuse it. **Not now** keeps a map without terrain. |
| WalkTo shows "no nav pack — run nav-pack" | The `nav` folder is missing next to the app. | Unpack the package again and keep its folders together. |
| A bot refuses to walk, or says no bank is reachable, near dangerous monsters | Danger routing may be **Never**, or **When survivable** may reject a risky route. | Open **Nav config**. **Always** crosses without a survival check; use it only if the account can handle the monsters. Set **Never** to avoid dangerous routes by default; script requests remain subject to the 1% death bound. |

More problems are listed in [GitHub issues](https://github.com/acfrazier/274bot/issues?q=label%3Aknown-issue)
under the `known-issue` label.

## Terminal app

`tui-play` runs the same bots in a terminal, which suits a server with no
screen. Run `./tui-play --profile rs2b2t`. It asks for the vault passphrase in
the terminal. See the
[terminal app guide](https://github.com/acfrazier/274bot/blob/main/docs/api/tui.md).

## Upgrading from earlier versions

To upgrade from 0.2.9 to 0.3.0, read [Upgrading from 0.2.9](#upgrading-from-029)
at the top of this page first.

To upgrade from 0.1.9.1 to 0.2.0, read "Upgrading from 0.1.9.1" in the release
notes. The same text is in `CHANGELOG.md` in the repository and in the
[upgrade guide](https://github.com/acfrazier/274bot/blob/main/docs/upgrade-0.2.0.md).
Server profiles, the vault passphrase prompt, local engine paths, self-baked
navigation packs and the graphics defaults changed.

## Build from source

To build 274bot yourself or use your own game server, see
[CONTRIBUTING.md](https://github.com/acfrazier/274bot/blob/main/CONTRIBUTING.md).

## Credits

274bot exists because of [rs2b0t](https://github.com/rs2b2t/rs2b0t). Its
interface is modelled on rs2b0t's (drawn with ImGui instead of Electron), it
keeps rs2b0t's script API so the rs2b0t catalog runs here, our quest Paths
started from its AIOQuester, and parts of our game data come from it. Thank you
to [everyone who has contributed to rs2b0t](https://github.com/rs2b2t/rs2b0t/graphs/contributors).
The Quester also owes a lot to Liza Carvelli's Questionable plugin for
[Dalamud](https://github.com/goatcorp/Dalamud).
It also builds on [Lost City](https://github.com/LostCityRS) and the
[Fairy Ring](https://github.com/Fairy-Ring/FR-client-rust) client. Licenses
are in NOTICE.md.
