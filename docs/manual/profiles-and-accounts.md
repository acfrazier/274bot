# Manage your accounts and log in

> **Who this is for:** you run one or more game accounts in 274bot.
> When you finish, your accounts are saved in the vault and you can
> log them in and out. For rs2b0t imports, see the end of this page.

## How 274bot stores your accounts

Each account is a **profile**: username, game password, world and
settings. Profiles live in the **vault**, an encrypted file. Each
server has its own vault file, so an rs2b2t account is not in a local
engine's vault. File names: [Servers and worlds](servers-and-worlds.md#the-built-in-servers).

The **passphrase** opens the vault. It is not your **game password**,
which the vault keeps for you.

## Create, unlock or reset the vault

Panel:

1. In the **profile** area: a new vault shows **new vault
   passphrase** and **Create vault**; an existing one shows
   **vault passphrase**, **Unlock vault** and **Reset vault**.
2. Type the passphrase and click the button. It counts exactly as
   typed, spaces included. A new one needs at least one non-space
   character.
3. The panel then shows **Profiles**. The window shows the same
   prompt while locked.

Wrong passphrase: a red `wrong passphrase` message; nothing is
deleted. Forgot it? **Reset vault** deletes the vault file and every
profile — tick **I understand**, click **Reset**, create a new vault.

Terminal app: `tui-play` asks `Vault passphrase:` for an existing
vault, `New vault passphrase:` then `Repeat the passphrase:` for a
new one, three tries. Input is hidden; Esc or Ctrl-C cancels. A wrong
passphrase ends with `vault <path>: wrong passphrase`.

No terminal? Send the passphrase as the first stdin line with
`--vault-pass-stdin`:

```
printf '%s\n' "$PASS" | ./tui-play --profile rs2b2t --vault-pass-stdin
```

Without a terminal and without that flag, `tui-play` prints
`no terminal to ask for the vault passphrase on; pipe it in and pass --vault-pass-stdin`.

A new vault holds no profile; the terminal app opens **New profile**.
See [Use the terminal app instead](install-and-first-run.md#use-the-terminal-app-instead).

## Add, change or remove a profile

Terminal app: press `N` in Fleet, or **New profile** in the palette.
Type username and password, press Enter. Other options take
defaults; change them later in the panel.

Panel:

1. Click **Profiles**; profiles list under **Vault profiles**.
2. **New profile** to add, **Edit** next to a name to change it.
3. Fill **user** and **pass**; set options (table below).
4. **Save** shows `Saved <name>.` and selects it. Empty username:
   `credentials: username required`, `nothing was saved.` Empty
   password on a new profile: `credentials: password required`.
5. Rename by changing **user** and clicking **Save**.
6. Remove: red **✕** next to the name, tick **I understand** in
   **Delete profile?**, click **Delete**. A running bot stays running.

Leaving a form with unsaved changes offers **Discard** / **Keep editing**.

| Option | Effect | Default |
| --- | --- | --- |
| **Log in automatically** | Logs in at start and after disconnect. | off |
| **world (next slot start)** | World used; shown only for servers with a world list, e.g. rs2b2t. | auto |
| **random events** | On: handled. Off: status shown, not handled or held. | on |
| **Policies** | Answer per hostile random event: **Flee** or **Fight**. Fight works for River troll, Rock golem, Zombie, Shade, Watchman, Tree spirit. | Flee |
| **lamp auto** | Claims genie lamp reward without asking. | on |
| lamp skill | Skill a genie lamp trains. | strength |
| **clue duel partner** | Other account's name, for the Duel Arena crossing in clue 3554. | empty |

**Log in automatically**, **random events**, **Policies**, **lamp
auto** and lamp skill apply at once. **user**, **pass**, **world** and
**clue duel partner** apply on **Save**. A saved password is used at
the next login attempt.

## Log in and log out

- **Log in** logs in the selected bot; dimmed until the vault is
  unlocked and a profile is selected.
- **Log out** works while logged in, queued, or stopped by the repeat
  guard. After it, the bot stays logged out until you click **Log in**.
- Many bots: **Fleet** toolbar **Log in** / **Log out** act on marked
  bots, or every loaded bot the filter shows when none are marked.
  Confirm the listed names. See [Work with many bots](fleet-and-groups.md).
- Terminal app: `i` / `u` on Overview; in Fleet, `m` loads and logs
  in marked bots, `U` logs them out.

With **Log in automatically** off, a bot waits for **Log in** unless
it runs a script. Logins go one at a time, at least 1.2 seconds
apart, selected bot first. At most 29 attempts from your address in
a row; the count restarts after 60 seconds with no attempt.

If the game drops a bot with **Log in automatically** on, or running
a script, 274bot logs it in again. After three unexpected drops
within ten minutes it stops: `logged out (repeat guard: 3 unexpected
logouts in 600s; Log in to retry)`. Click **Log in** to clear it.

## Troubleshooting

## Read the login messages

The banner under the panel title shows state (capital first letter)
with a timer. The **state** line in **status** and the terminal app
show the same text in lower case.

| What you see | What it means | What to do |
| --- | --- | --- |
| `waiting in login queue (2/3)` | Second of three waiting. | Wait. |
| `…: next in line, another bot is logging in` | First; one other login under way. | Wait. |
| `…: next in line, previous login is finishing` | Last login timed out, closing. | Wait. |
| `…: next in line, pacing logins` | Waits out the pause between logins. | Wait. |
| `…: next in line, login rate cooldown (29 attempts), next try in 41 s` | 29 attempts with no quiet minute; a full quiet minute restarts the count. | Wait; text counts down. |
| `…: next in line, login rate cooldown (29 attempts) after the current login` | Same limit, while another login runs. No end time yet. | Wait; countdown appears when it ends. |
| `…: next in line, device login limit` | Same profile logged in several times in a few seconds. | Wait. |
| `…: next in line, server: too many login attempts` | Server refused for going too fast. | Wait; wait grows after each refusal. |
| `logging in…`, `loading scene…` | Login under way. | Wait. |
| `logged out (Log in to connect)` | Logged out. | Click **Log in**. |

## Read the login codes about your account

A final refusal from a 274 or 289 server stops automatic login for
that bot (codes `3`, `4`, `6`, `11`, `12`, `13`, `17`, unsupported).
The bot leaves the queue, keeps its **Log in automatically** setting,
and stays on the title screen until **Log in** or a world switch.
Both the game title screen and the status card show `Login stopped
(code N)` with an explanation, past 15 seconds, until you retry. The
standalone game keeps the original Java title-screen strings.

Retryable codes (`5`, `7`, `8`, `9`, `14`, `16`, `21`) and network
failures retry after a delay. The state line shows `login code N:` or
the connection error. The notice stays at the top of the status for
15 seconds across retries, clears on successful login, and then
stays as `last error` until the bot is in the game.

| What you see | What it means | Retry | What to do |
| --- | --- | --- | --- |
| `Login stopped (code 3): The username or password was rejected. Select Log in to retry.` | Game refused **user** or **pass**. | No | Fix in **Profiles**, **Save**, **Log in**. |
| `Login stopped (code 4): The account is banned. The reply does not give an expiry. Select Log in to retry.` | Active account ban (Java: `Your account has been disabled.` / `Please check your message-centre for details.`). | No | Check the message centre; 274bot does not poll ban expiry. Click **Log in** only after the ban lifts. |
| `login code 5: Try again in 60 secs...` | Account already logged in. | Yes | Close the other session; bot retries after 60 seconds. |
| `login code 9: Too many connections from your address.` | Too many connections from your address. | Yes | Close other game connections from your address. |
| `Login stopped (code 12): The selected world requires membership. Select Log in to retry.` | Members world, non-members account. | No | Pick a free world in **world** ([Choose a world](servers-and-worlds.md#choose-a-world)), or subscribe, then **Log in**. |
| `login code 16: Please wait 1 minute and try again.` | Too many attempts. | Yes | Wait; bot waits longer after each refusal and holds siblings. |
| `Login stopped (code 17): The player is in a members-only area on a free world. Select Log in to retry.` | Standing in a members-only area on a free world. | No | Switch to a members world or move to a free area, then **Log in**. |
| `Your profile will be transferred in: 12 seconds` | Just left another world (response `21`). | Yes | Wait; bot retries when the countdown ends. |

## Read the login codes about the server

| What you see | What it means | Retry | What to do |
| --- | --- | --- | --- |
| `Login stopped (code 6): The server rejected the revision, cache checksums, or RSA key. Select Log in to retry.` | Code `6` (Java: `RuneScape has been updated!` / `Please reload this page.`). Does not distinguish revision, checksums or RSA key. | No | Public server: 274bot marks that world's stored key stale; next **Log in** fetches fresh. Local engine: verify revision, game files and engine RSA key against the selected profile (see [The saved server list](servers-and-worlds.md#the-saved-server-list)). |
| `login code 7: Please use a different world.` | World full. | Yes | See [A full world](#a-full-world). |
| `login code 8: Login server offline.` | Login service not answering. | Yes | Wait. |
| `Login stopped (code 11): The server rejected the session. It may be an IP ban or a player-save refusal. Select Log in to retry.` | IP ban or player-save safety refusal. | No | Check address ban or save rejection before **Log in**. |
| `Login stopped (code 13): The world could not load or admit the player save. Select Log in to retry.` | World could not load or admit the returned player save. | No | Check the server or pick another world, then **Log in**. |
| `login code 14: Please wait 1 minute and try again.` | Server being updated. | Yes | Wait; bot retries after its delay. |
| `Login stopped (code N): The server sent an unsupported login refusal. Select Log in to retry.` | Refusal code with no known retry policy. | No | Check server logs or pick another world, then **Log in**. |
| `login Error connecting to server. (connect: …)` | Could not reach the server. | Yes | Check internet, then wait; wait grows, up to a minute. |
| `login Please try using a different world. (…: connection closed before the server answered)` | Connection closed without an answer. | Yes | Wait; wait grows, up to a minute. |

## A full world

A full world also writes a log line, e.g.
`world full (code 7) on w2 w2.rs2b2t.com:443 (auto world); next attempt w3 w3.rs2b2t.com:443 now, through the login queue`.
**auto** moves to the next world at once; it waits only after every
world was full in one round: `(auto world; every world was full this
round)`. A pinned world stays and waits: `(pinned world)`. To change
a profile's world, see [Choose a world](servers-and-worlds.md#choose-a-world).

## Import accounts from rs2b0t

To copy accounts from rs2b0t, with script and script settings, see
[Import your accounts from rs2b0t](importing-from-rs2b0t.md).
