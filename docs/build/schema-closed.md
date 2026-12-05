# Job: every published schema agrees with what its tool accepts

Grit (https://github.com/MerlijnW70/grit, branch `main` at commit 2c09b37) serves its tools over MCP; each tool publishes a JSON schema (`src/serve3/schema.rs`, `src/serve3/tools.rs` and the tool modules). The simdr SPIR-V emitter is local at F:\simdr, commit 9dec3b7.

## Goal

`tests/mcp_transport.rs` `every_published_schema_and_its_validator_agree_on_a_thousand_argument_sets` fails at the pinned commit. Its first failure: the `driven` argument of `grit_world_step`, `grit_law_check` (per start) and `grit_law_learn` is an object schema without `properties` or `additionalProperties: false`, so it takes any key ("an object schema that takes any key"). With that fixed, the same test fails on the next disagreement: `grit_world_read` accepts by its schema `{"world":..., "current":true, "mark":true}` without `from`, and the tool refuses it as `malformed` at `$.from` ("from is missing"). There may be more behind it. This job makes the whole test pass by making each schema say exactly what its tool accepts, or each tool accept exactly what its schema says, whichever is right for that argument.

## Requirements

- The test above passes, unchanged.
- `driven` gets one closed schema, shared by the three tools, naming the fields `src/serve3/driven.rs` reads: `plane`, `current`, `cells`, `from`, `to`, `values`, `data`, `format`. `docs/build/schema-closed-start.patch`, committed next to this spec (not present at the pinned commit; take it from the same commit as this spec, for example `git -C F:\grit show ddf4133:docs/build/schema-closed-start.patch`), is a start on this (it compiles; it fixes the first failure only) that you may use, change or drop.
- Every further disagreement the test finds is fixed at its cause, and the commit message names it. A fix narrows a schema to what the tool accepts, or makes the tool accept what the schema says, never both at random. Behaviour of valid calls does not change.
- The pinned tools-list and describe hashes in existing tests change to their new values, and the commit says why.
- No quick fixes: no change to the test, no special cases for the test's argument sets, no loosening of the validator.
- English only. Every number in a commit message or notes.md comes from a command named in notes.md.
- Scope: `src/serve3/*.rs`, `src/serve3/**/*.rs`, `docs/law-worlds.md` and `docs/mcp.md` if a documented field changes, and the pinned hash strings of existing tests.

## How to work

- Clone both repositories next to each other into your job directory:
  - `git clone https://github.com/MerlijnW70/grit grit`, then `git -C grit checkout 2c09b37`;
  - `git clone F:\simdr simdr`, then `git -C simdr checkout 9dec3b7`.

  Never change F:\grit or F:\simdr themselves.
- Windows, PowerShell. Never build the whole test suite: use `--test <file>` only.

## Gate

```
cargo fmt --all --check
$env:RUSTFLAGS = "-D warnings"; cargo clippy --all-targets --release; Remove-Item Env:RUSTFLAGS
$env:GRIT_REQUIRE_DEVICE = "1"; $env:GRIT_DEVICE = "4080"
cmd /c "cargo test --release --no-fail-fast --test mcp_transport --test law_check --test law_driven --test world_pages --test survey_tiles --test survey_tally -- --nocapture > gate-4080.log 2>&1"
```

Every test in `gate-4080.log` passes, with no `SKIPPED` line.

## Deliver

- `patches/`: `git format-patch 2c09b37..HEAD -o patches`, one commit per fix, each message naming the disagreement it removes.
- `notes.md`: each disagreement found, its fix, and the gate's commands with exit codes; deviations.
- `gate-4080.log`.

Announce the sha256 of a tar of these files to the judge.

## Acceptance

The judge applies the patches with `git am` at the pinned commit, reads the diff, runs `cargo clippy --all-targets --release` with `-D warnings`, and runs `cargo test --release --test mcp_transport` on the 4080. The job is refused if any of these fail, if a test was changed other than its pinned hashes, or if anything outside the scope changed.
