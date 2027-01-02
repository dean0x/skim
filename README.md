# Skim: by far the most advanced context optimization engine

[![CI](https://github.com/dean0x/skim/actions/workflows/ci.yml/badge.svg)](https://github.com/dean0x/skim/actions/workflows/ci.yml)
[![npm](https://img.shields.io/npm/v/rskim.svg)](https://www.npmjs.com/package/rskim)
[![Crates.io](https://img.shields.io/crates/v/rskim.svg)](https://crates.io/crates/rskim)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](https://github.com/dean0x/skim/blob/main/LICENSE)

**Your agent reads less and gets the answer just as right.**

Every file your agent opens and every log it scrolls through eats the context you need for the real work. Skim gives you that room back, across code, docs, search, git history and command output.

The source and tests of [Hono](https://github.com/honojs/hono) are 707,623 tokens. Skim shows your agent the function signatures in **24,280**. And in our agent trials, no tool gave more right answers.

```bash
npm install -g rskim && skim init
```

The package is `rskim`, the command is `skim`. For Claude Code, Codex, Cursor, Gemini, Copilot and more. Try it on your code first, with no install: `npx rskim src --mode signatures --show-stats`

## Top accuracy. The fewest tokens.

| Your agent searches with | Right answers | Tokens per run (average) | Tokens per run (median) |
|---|---|---|---|
| **Skim** | **39 of 42** | **3,030** | **2,997** |
| ripgrep | 39 of 42 | 5,420 | 3,257 |
| ast-grep | 34 of 42 | 10,667 | 8,447 |
| Serena | 33 of 42 | 5,522 | 5,113 |
| Semble | 14 of 42 | 19,915 | 19,033 |

ast-grep, Serena and Semble cost you twice: more tokens, and fewer right answers. On average, ast-grep took 2 times the tokens of plain ripgrep. Semble took 3.7 times.

Claude Sonnet agents, 14 tasks on real Rust and TypeScript projects, three runs each, every answer scored against a fixed answer key. [Method and versions](https://github.com/dean0x/skim/blob/main/docs/performance.md)

## Command output without the scrollback

| Your agent runs | It reads |
|---|---|
| `skim cargo test` | Failures and counts, not a wall of green |
| `skim git log -5 v3.13.0` | 5 commits of this repo: 3,707 tokens become **164** |

Test runners, compilers, linters, git, package managers, and the logs of `docker` and `kubectl`: same command, same pass or fail, only the lines that count.

In Claude Code, your agent types `cargo test`, and Skim does the rest. In auto mode, a failed run stays whole, so your agent sees every line of the failure. Every other agent gets the same power with one word: `skim cargo test`. [All commands](https://github.com/dean0x/skim/blob/main/docs/commands.md)

## See a whole codebase at once

Your agent sees the whole architecture before it opens a single file:

| Codebase | Everything | Outline (`--mode structure`) | Signatures (`--mode signatures`) |
|---|---|---|---|
| Hono 5.0.5, 269 files | 707,623 | 137,713 (**5x smaller**) | 24,280 (**29x smaller**) |
| Zod 4.6.7, 332 files | 866,181 | 219,603 (**4x smaller**) | 36,900 (**23x smaller**) |

Here is one file of Hono, 310 lines long:

```console
$ skim src/utils/jwt/jwt.ts --mode signatures --show-stats

...
export const sign = async (
  payload: JWTPayload,
  privateKey: SignatureKey,
  alg: SignatureAlgorithm = 'HS256'
): Promise<string> =>
...
export const decode = (token: string): { header: TokenHeader; payload: JWTPayload } =>
export const decodeHeader = (token: string): TokenHeader =>

[skim] 2,465 tokens → 267 tokens (89.2% reduction)
```

Every named function, every parameter, every return type. Then your agent opens the one it needs, in full:

```bash
skim src/utils/jwt/jwt.ts --symbol decodeHeader
```

Or set a budget. Give Skim 2,000 tokens, and it goes from the outline down to the richest view that fits:

```bash
skim src/utils/jwt/ --tokens 2000
```

Skim gets this right because it has a real parser for each of **18 languages**: TypeScript, JavaScript, Python, Rust, Go, Java, C, C++, C#, Ruby, SQL, Kotlin, Swift, Bash, Markdown, JSON, YAML and TOML.

## State-of-the-art code search

```console
$ skim search compose

def src/compose.ts:18-80: export const compose = <E extends Env = Env>(
calls: 40 lines in 3 files (line numbers only; --full adds the text)
src/middleware/combine/index.ts:106
src/hono-base.ts:239,390
...
```

The definition first, then every call. **196 tokens, where `rg -n compose .` returns 3,722.** Ready the second you install it, and every answer matches the code you have right now.

## Know what breaks before you touch it

| Command | What your agent learns |
|---|---|
| `skim graph callers decodeHeader --depth 2` | Who calls it, and who calls them |
| `skim graph cycles` | Import cycles in TypeScript, JavaScript and Python |
| `skim heatmap` | The files that change most and break most |
| `skim heatmap src/app.ts` | What to check before you edit this file |

In Hono, the first command goes from `decodeHeader` to `verifyWithJwks` to the JWK middleware, with the file and line of each call. Change `decodeHeader`, and you change the middleware. Your agent knows that before the first edit.

[Graph](https://github.com/dean0x/skim/blob/main/docs/graph.md) · [Heatmap](https://github.com/dean0x/skim/blob/main/docs/usage.md#skim-heatmap)

## Set up your agents

One command, no questions. `skim init` finds your agents and teaches them to read structure without the bodies and to search by definition: Claude Code, Codex, Gemini, Copilot, Crush, Cursor, Kiro, Roo Code, Cline, Augment, Windsurf, Devin CLI and Grok Build.
Skim works in Codex through `AGENTS.md`. For the Cursor desktop app, run `skim init --agent cursor --project` in your project.

**Private by design.** One Rust binary. No account, no telemetry. Run `skim stats` to see how many tokens skim did not send to your agent.

| Install with | Command |
|---|---|
| npm | `npm install -g rskim` |
| Cargo (Rust 1.89 or later) | `cargo install rskim` |
| Homebrew | `brew trust --formula dean0x/tap/skim && brew install dean0x/tap/skim` |

## Go deeper

[Website](https://dean0x.github.io/projects/skim/) · [Usage](https://github.com/dean0x/skim/blob/main/docs/usage.md) · [Modes](https://github.com/dean0x/skim/blob/main/docs/modes.md) · [Search](https://github.com/dean0x/skim/blob/main/docs/search.md) · [Hooks and agent setup](https://github.com/dean0x/skim/blob/main/docs/hooks.md) · [Performance](https://github.com/dean0x/skim/blob/main/docs/performance.md) · [Your token savings](https://github.com/dean0x/skim/blob/main/docs/analytics.md) · [Security](https://github.com/dean0x/skim/blob/main/docs/security.md) · [Contributing](https://github.com/dean0x/skim/blob/main/CONTRIBUTING.md) · [Changelog](https://github.com/dean0x/skim/blob/main/CHANGELOG.md)

Built by [Dean Sharon](https://github.com/dean0x) on [tree-sitter](https://tree-sitter.github.io/). Works great with [Devflow](https://github.com/dean0x/devflow), the meta harness for Claude Code.

MIT license.
