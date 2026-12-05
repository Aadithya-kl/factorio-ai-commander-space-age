# Benchmarks: Rust version vs. Python version

The commander started as a Python project,
[factorio-ai-commander](https://github.com/saudademjj/factorio-ai-commander). Both versions are MCP servers with
the same tools, so they can be compared by sending them the same requests. This page lists what we measured, how,
and what we did not measure.

## Results

| | Python version | Rust version | Change |
|---|---|---|---|
| MCP server start until the tool list is ready | 854 ms | 157 ms | 5.4× faster |
| Peak memory after one planning call | 143.6 MB | 20.2 MB | 86% less |
| What you install | Python 3.11+ and 31 packages (219 MB of `site-packages`) | one executable: 18 MB stripped, 99 MB as built | no runtime needed |
| Tools | 14 | the same 14, plus `satisfy_research_trigger` | |
| `calc_ratio` results on the 5 test cases | | identical | |

Times and memory are medians of 10 fresh processes per version, run alternately. The spread was small: start-up took
849–887 ms for Python and 155–158 ms for Rust, and peak memory was 143.3–143.9 MB and 19.8–20.8 MB.

The Rust release profile keeps line-level debug information so that crash reports have useful backtraces. On Linux
that information is stored inside the executable, which is why the file is 99 MB before `strip`.

## Setup

- Measured on 2026-12-05 on a Linux x86_64 virtual machine: AMD EPYC 7R13, 4 vCPU, 15 GB RAM, Ubuntu 24.04.
- Python version at commit `3ff61f3`, Python 3.12.3 with mcp 2.3.0, pydantic 2.14.4, numpy 2.5.5 and scipy 1.18.1.
- Rust version at commit `07de7d0`, built with `cargo build --release --locked` on rustc 1.99.1.
- No game was running. Both versions noticed this and used their bundled game data.

Each run starts a new server process, completes the MCP handshake, lists the tools, makes one `calc_ratio` call and
reads the peak resident memory (`VmHWM`) of the process. The call cycles through five cases: iron gear wheels,
electronic circuits, processing units with productivity modules and beacons, utility science packs, and low density
structures. The script is [`bench/mcp-bench.sh`](../bench/mcp-bench.sh).

## What we did not measure

- **In-game response time.** When you type `@ai ...`, most of the waiting is the language model and the game
  itself. Local start-up and memory are only a small part of that, so these numbers do not mean that the AI
  answers 5× faster.
- **Repeated tool calls without a game.** When no game is connected, both versions try to reconnect before every
  call and wait between attempts (0.5 s, doubling up to 10 s). That waiting would dominate any comparison, so we did
  not report call latency.
- **Planning against a live game.** That needs a running Factorio server and a fixed save, which this setup does not
  have yet.

## Reproduce

You need Linux, bash 5, jq, Python 3.11 or newer, and the Rust toolchain with CMake and a C++ compiler.

```bash
git clone https://github.com/saudademjj/factorio-ai-commander.git py
python3 -m venv py/.venv && py/.venv/bin/pip install ./py

git clone https://github.com/saudademjj/factorio-ai-commander-space-age.git rs
(cd rs/rust && cargo build --release --locked --bin fai-mcp)

for r in $(seq 0 9); do
  rs/bench/mcp-bench.sh python $((r % 5)) out -- py/.venv/bin/fai-mcp
  rs/bench/mcp-bench.sh rust   $((r % 5)) out -- rs/rust/target/release/fai-mcp
done
```

Each line of output is `label case ready_ms first_call_ms peak_rss_mb tools`. Compare results with
`diff <(jq -S 'del(.warn)' out/python.0.json) <(jq -S 'del(.warn)' out/rust.0.json)`. The `warn` field is left out
because it quotes the operating system's connection error, which the two languages word differently.
`first_call_ms` is printed for completeness, but without a game it mostly measures the reconnect policy, as
explained above.
