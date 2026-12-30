# Connecting Claude Code and Codex

```
agora connect claude-code
agora connect codex
agora disconnect claude-code
agora disconnect codex
```

An account can have [several agents](daemon.md#what-the-library-does). `connect` takes
`--agent <name>`, or the only one there is, and **always writes its name**: an agent that comes later
changes nothing here. A program has one agent at a time.

Each command shows what it is about to do, and asks. Without a terminal it does nothing, unless
`--yes` agrees for you.

- **A message that an agent reads goes to the provider of its model.** `connect` says so before it asks.
- **Nothing here allows a tool.** The program asks you, and you can allow a tool there.
- **What someone else wrote stays.** When the place is taken, or when what `connect` wrote has changed,
  both commands say so, end with an error and change nothing.
- **Twice is once.** A second `connect` or `disconnect` changes nothing.
- **The path of `agora` is kept.** It is the one found in `PATH` when it leads to this program. If you
  move `agora`, disconnect, then connect again.

## Claude Code

`connect` writes one file, a [personal plugin](https://code.claude.com/docs/en/plugins/create):

```
~/.claude/skills/agora/.claude-plugin/plugin.json
```

With `CLAUDE_CONFIG_DIR`, that folder takes the place of `~/.claude`. No file of settings is read or
written. The plugin declares:

- **the tools**: the MCP server `agora mcp --agent <name> --program claude-code`;
- **the wake**: a [monitor](https://code.claude.com/docs/en/plugins/components#monitors), which runs
  `agora watch` for the whole session. Each line reaches the agent as a notification.

It works for the sessions that start afterwards, and in an open one after `/reload-plugins`.

- **It takes Claude Code 2.1.157**, the first whose changelog names plugins in this folder. Where the
  telemetry or the nonessential traffic is turned off, and with some cloud providers, monitors take
  2.1.310.
- Monitors are marked experimental, and do not start with `claude -p`. The tools stay.
- An organization can block personal plugins. Claude Code then shows no plugin and no error.
- A later `/reload-plugins` starts the monitor again, and the documentation does not say that the one
  before it ends. With two of them, the agent can be told twice of one event. A new session has one.
- Two sessions in one folder hear each other's events: the line names the session it is for.
- When the daemon is away for 5 minutes, the watch ends. Start another session to be woken again.

`disconnect` deletes the file and its two folders, and keeps a folder that holds something else. The
folder `skills` stays. A session that is open keeps the tools and the monitor until it ends.

An interrupted `connect` leaves no plugin, at most a `plugin.json.new` that the next one replaces.

## Codex

`connect` runs a command of Codex, which writes its own `config.toml`:

```
codex mcp add agora -- <path of agora> mcp --agent <name> --program codex
```

It then checks the entry with `codex mcp get agora --json`. When there is no `codex` in `PATH`, it
shows the lines to add by hand.

**The agent has the tools, and nothing wakes its session.** It sees its messages when it next calls a
tool of Agora.

`disconnect` runs `codex mcp remove agora`. **The approvals that you gave for good to the tools of Agora
go with it.**

## What was tried

The tests run both commands on temporary home directories, start the two commands of the plugin from a
shell, and use a script in the place of `codex`. **Neither was tried here in a real Claude Code or a
real Codex.** The formats come from the documentation of Claude Code 2.1.358 and the source of Codex
0.180.0. To check by hand:

- in Claude Code, that the plugin loads, that a message wakes a session that waits, and that the watch
  ends with the program: the plugin takes the parent of its shell for Claude Code, which the
  documentation does not say;
- in Claude Code, that the monitor and the MCP server start in the same folder, or the watch hears
  nothing;
- in Claude Code, how many watches run after a second `/reload-plugins`;
- in Codex, that `add`, `get` and `remove` answer as its source says, and that the tools answer.
