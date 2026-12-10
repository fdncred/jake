# Agents

With **Settings > Features > Agents** on, a coding agent such as Claude
Code runs Nushell in jake's first window. Each call shows there as an Entry
marked **Agent**, drawn as tables with Stages like any other, so you read
what the agent read. Anything that could change something outside jake
waits for you on a card that shows what it would change.

![An Agent Entry, then a card asking to run a pipeline that saves a file, with Run, Edit and Decline and the file it would write](images/agents.png)

## Connecting an agent

Turn on **Settings > Features > Agents**. jake listens on a port only this
computer can reach, and writes the port and a new token to `agent.json`
beside its settings file, readable only by you. A connection without the
token is refused.

Then give the agent `jake mcp` as a stdio MCP server. For Claude Code:

```
claude mcp add jake -- jake mcp
```

Other agents take the same command in their MCP server settings:

```json
{ "mcpServers": { "jake": { "command": "jake", "args": ["mcp"] } } }
```

`jake mcp` only relays between the agent and the window. When jake isn't
running, or Agents is off, it exits saying so.

## What runs at once

The agent has one tool, `evaluate`, named as Nushell's own `nu --mcp` names
it. Source that only reads and computes runs at once, by the same rule that
lets [Stages](stages.md) run without asking. That rule also waits on
`history --clear`, and on a closure the source runs but didn't write, such
as `do $env.config.hooks.pre_prompt.0`, since its code could do anything.
Two more things wait for you, since they outlive the call:

- Definitions: `def`, `alias`, `extern` and `module`. A `def ls` would
  change what your next `ls` does.
- Changes to the environment: writes to `$env` and `hide-env`.
  `$env.config.hooks` and `$env.PROMPT_COMMAND` can hold code that runs at
  the next prompt.

`print` runs at once, and its text shows in the agent's Entry. Calls wait
while anything runs, so each is judged on the Session it will run on.

Reading is not gated. An agent can read any file you can, your
environment and your history, and gets back what it read. Turn Agents on
only for agents you would let read them.

## The card

Anything else waits on a card above the Prompt Editor. It shows the source,
what in it needs you, and, when an [Effect Probe](effects.md) can tell, the
files it would write, delete or move.

- **Run** runs it as the agent sent it.
- **Edit** puts it in the Prompt Editor. Enter runs your version in its
  place, and the agent is told what ran instead.
- **Decline** runs nothing, and the agent gets an error saying you declined.

Later calls wait behind the card, in order. When the agent cancels a call
or disconnects, its card goes away.

## What the agent gets back

Values come back as NUON, and errors, text and Markdown as text, up to
64 KiB. Past that the result is cut, with a note saying so. A call that
fails, or that you stop, comes back as an error.

The agent's Entries don't go into history. The variables it makes show in
the [Scope Panel](scope-panel.md), and you can type in the same Session
between its calls.

## Waiting for you

A call waiting on a card holds the agent's tool call open, and agents give
up on a tool call after a while. For Claude Code, raise the limit with the
`MCP_TOOL_TIMEOUT` environment variable, in milliseconds, when you start it.

## Limits

- Only the first window serves agents. Windows opened with
  [Branch from Here](notebooks.md#branching) don't.
- jake offers only `evaluate`. `nu --mcp` also has `list_commands`,
  `command_help` and a `$history` of past results. With jake,
  `help commands` and `help <name>` run at once instead.
- The relay is the only way in. There is no HTTP transport.
