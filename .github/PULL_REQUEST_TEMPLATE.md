## What does this change?

<!-- A short description of the change. -->

## Why?

<!-- The problem it solves. Link the issue, e.g. "Fixes #123". -->

## How was it tested?

- [ ] `cargo test --locked --all-targets` passes
- [ ] `fai check-mod` passes (if the Lua mod changed)
- [ ] Tested in a real game (describe below: Factorio version, base game or Space Age, build mode)

<!-- What you ran or played, and what you saw. -->

## Checklist

- [ ] One topic per pull request, with no unrelated reformatting
- [ ] Player builds are never damaged, the mod stays deterministic, and normal play adds no cheats
- [ ] Docs, the tool catalog (`rust/assets/mcp_tools.json`) and `docs/TOOLS.md` are updated if behaviour or tool parameters changed
- [ ] The mod version in `mod/factorio_ai_bridge/info.json` is bumped (if the Lua mod changed)
