# Security policy

## Supported versions

Security fixes go to the `main` branch and to the latest release. Older versions are not maintained.

## Reporting a vulnerability

Please **do not** open a public issue for security problems.

Report them privately through GitHub: open the repository's **Security** tab and choose
**[Report a vulnerability](https://github.com/saudademjj/factorio-ai-commander-space-age/security/advisories/new)**.
Please include:

- what the problem is and what an attacker could do with it;
- the steps to reproduce it, and the version or commit you tested;
- any ideas you have for a fix.

This is a small project maintained in spare time. You can expect an acknowledgement within a week. Once a fix is
ready we will publish an advisory and credit you, unless you prefer to stay anonymous.

## What is in scope

- The `fai` programs: CLI, MCP server, agent and Windows launcher.
- The `factorio_ai_bridge` mod and its `/fai` command channel.
- Handling of secrets: RCON passwords, model API keys and the launcher's stored credentials.
- Ways for a player in game chat to make the agent do something the server owner did not allow.

Factorio itself, third-party model providers and problems that need an already compromised machine are out of
scope.

## Running it safely

- Keep RCON bound to `127.0.0.1`, or protect it with a firewall or an SSH tunnel. Anyone with the RCON password
  controls the game.
- Keep `server/rcon.pw`, `server/config.toml` and your API keys private, and never commit them.
- On a public server, set `allowed_players` in the `[agent]` config so only trusted players can use `@ai`.
- Set `max_session_tokens` and `max_daily_tokens` to cap model spending.
