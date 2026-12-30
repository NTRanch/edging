# edging

Source-material discovery for NTRanch (NSFW source classes, plus gated
`both` sources). One crate, three binaries:

- `edging` — the CLI: metasearch plus the skills-CLI verb set below.
- `edging-mcp` — the rmcp stdio MCP server (nine tools over the core).
- `edging-core` — the headless core CLI (`search`, `serve`,
  `--check-config`, `--check-engines`).

The metasearch core, the typed source registry, and the MCP surface
are modules of this single package (`edging::registry`, `edging::mcp`,
and the core modules at the library root). The core is original estate
code designed from the documented behaviour of its reference; no AGPL
source was consulted.

## Skills CLI

The Vercel `skills` verb set, in edging's own idiom:

```
edging add <source> [-g] [-a <agents>] [-s <skills>] [-l] [--copy] [--rename <name>]
edging find [query] [--owner <owner>]     edging list [-g] [--json]
edging use <source>@<skill>               edging check [-g] [--json]
edging update [-g] [--prune] [--discover] edging remove <names|source> | --all
edging install [--frozen-lockfile]        edging sync [--dry-run] [--no-remote]
edging init [name]                        edging migrate [--dry-run]
edging config [list|get|set|unset|init|path|validate|edit]
edging agents
```

Sources: local paths, GitHub shorthand and URLs (tree URLs included),
any git URL, direct SKILL.md / archive downloads, well-known endpoints,
and npm-bundled skills via `sync`. Installs are tracked in a v2
`skills-lock.json` whose `computedHash` follows the published spec
(all three upstream test vectors reproduced in the test suite), and
target the ~79-agent table (canonical `.agents/skills/` plus per-agent
links or copies).

One deliberate divergence: **every** acquisition path (`add`, `use`,
`install`, `sync`, `update`) gates through the estate `skillscan`
malicious-skill checker **before any write**. A BLOCK verdict refuses
the install outright — there is no bypass flag and no warn-and-install
— and a missing checker fails closed. There is no telemetry. Notion
sources are not built (they ride expiring signed URLs).

## skillscan verbs

`edging skillscan check <dir> [--json]`, `edging skillscan check-url
<url> [--json]`, and `edging skillscan refresh` wrap the estate
`skillscan` binary directly. Skill content is untrusted data: it is
only ever passed to the checker as data, never executed. Verdicts
mirror the checker exit codes — 0 CLEAN, 1 FINDINGS, 2 BLOCK. Binary:
`$SKILLSCAN_BIN` or `skillscan` on PATH. Intel: this app's own cache
at `$XDG_CACHE_HOME/edging/skillscan/intel.json`.

## Config

App config: compiled-in defaults layered under
`$XDG_CONFIG_HOME/edging/config.toml` (overrides only). State paths
are XDG variable-form, never hard-coded. The skills-CLI config verb
manages `skills.config.yaml` (local) and
`$XDG_CONFIG_HOME/skills/config.yaml` (global) separately.

## Ranking

`score = (position + relevance + agreement + text_match + freshness − spam)
× page_factor + authority + language`, weights in config (relevance 4.0,
agreement 0.5, text_match 0.1, authority 8.0). Component definitions are
in the library docs; worked examples are in `tests/core_validation.rs`.
