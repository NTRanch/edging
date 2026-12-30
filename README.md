# saguri

Source-material discovery for NTRanch (NSFW source classes, plus gated
`both` sources). Phase 2 delivers the clean-room metasearch core
(`saguri-core`), the typed source registry (`saguri-registry`), and a
CLI stub binary (`saguri`) that delegates to the core. The TUI finder
is Phase 3.

The core is original estate code designed from the documented behaviour
of its reference (see the programme DESIGN/CENSUS on hatch); no AGPL
source was consulted.

## Verbs

```
saguri-core --check-config     # validate layered config + registry
saguri-core --check-engines    # probe each enabled engine once
saguri-core search <query> [--json] [--explain]
saguri-core serve              # minimal loopback stub: GET /search?q=...
saguri search <query> [--json] # stub binary delegating to the core
```

Config: compiled-in defaults layered under
`$XDG_CONFIG_HOME/saguri/config.toml` (overrides only). State paths are
XDG variable-form (`$XDG_CONFIG_HOME`, `$XDG_STATE_HOME`,
`$XDG_DATA_HOME`, `$XDG_CACHE_HOME`), never hard-coded.

## Ranking

`score = (position + relevance + agreement + text_match + freshness − spam)
× page_factor + authority + language`, weights in config (relevance 4.0,
agreement 0.5, text_match 0.1, authority 8.0). Component definitions are
in the `saguri-core` crate docs; worked examples are in
`saguri-core/tests/validation.rs`.

## skillscan (malicious-skill checker)

`saguri skillscan check <dir> [--json]`, `saguri skillscan check-url <url> [--json]`, and `saguri skillscan refresh` wrap the estate `skillscan` binary (module `saguri-core::skillscan`). Skill content is untrusted data: it is only ever passed to the checker as data, never executed or installed. Verdicts mirror the checker exit codes — 0 CLEAN, 1 FINDINGS, 2 BLOCK — and a BLOCK is printed with a banner and never exits 0. Binary: `$SKILLSCAN_BIN` or `skillscan` on PATH. Intel: this app's own cache at `$XDG_CACHE_HOME/saguri/skillscan/intel.json` (seeded from the skillscan core worktree's `intel.json`); refresh it in place with `saguri skillscan refresh`.
