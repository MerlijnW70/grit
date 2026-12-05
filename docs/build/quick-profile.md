# Job: a build profile for quick test iterations

Grit (https://github.com/MerlijnW70/grit, branch `main` at commit 799cbf1) is a Rust crate on Vulkan compute, built on the simdr SPIR-V emitter (local F:\simdr at commit 9dec3b7). Its tests run in the `release` profile, which has `opt-level = 3` and `lto = "thin"` (`Cargo.toml`). Each of the 169 files in `tests/` is its own binary, linked against the whole crate.

## Goal

One iteration means changing one line in `src/`, rebuilding one test binary, and running it. With the release profile this is slow: in a clone whose release build was warm, a small change in `src/serve3/` followed by `cargo test --release` of 6 test files took `Finished release profile ... in 14m 33s` on this machine. The tests themselves ran in seconds. This job adds a profile that makes one iteration take minutes, and measures by how much.

## Requirements

- `Cargo.toml` gets a profile named `quick`, usable as `cargo test --profile quick --test <file>`. Choose its settings (for example `inherits`, `opt-level`, `lto`, `codegen-units`, `incremental`, `debug`, and per-package overrides such as `[profile.quick.package."*"]`) so that one iteration is as short as you can make it while the GPU tests still pass.
- The `release` profile and every other existing setting stay unchanged.
- Measure, on this machine, with the RTX 4080 (`GRIT_REQUIRE_DEVICE=1`, `GRIT_DEVICE=4080`), from a warm build of each profile:
  - append one comment line to `src/serve3/tools.rs`, then time `cargo test --profile <p> --test survey_tiles` from start to the test result, three times for `release` and three times for `quick`;
  - for each run, note the cargo `Finished ... in` line and the test's `finished in` line.
- The tests in `survey_tiles`, `world_absorb`, `law_check` and `mcp_transport` give the same results under `quick` as under `release`. One test, `mcp_transport` `every_published_schema_and_its_validator_agree_on_a_thousand_argument_sets`, fails under both at the pinned commit; it must fail the same way under both.
- `docs/build/template.md` gets one paragraph under "How to work": for iterations use `cargo test --profile quick --test <file>`, with the measured times.
- English throughout. Every number in a document or commit message comes from a run named in `notes.md`.
- Scope: `Cargo.toml` and `docs/build/template.md`. Nothing else.

## How to work

- Clone both repositories next to each other into your job directory, so that Grit's `simdr = { path = "../simdr" }` resolves:
  - `git clone https://github.com/MerlijnW70/grit grit`, then `git -C grit checkout 799cbf1`;
  - `git clone F:\simdr simdr`, then `git -C simdr checkout 9dec3b7`.

  Never change F:\grit or F:\simdr themselves.
- Build and test on Windows in PowerShell. Never build the whole test suite; use `--test <file>` only.

## Gate

```
cargo fmt --all --check
$env:GRIT_REQUIRE_DEVICE = "1"; $env:GRIT_DEVICE = "4080"
cmd /c "cargo test --profile quick --no-fail-fast --test survey_tiles --test world_absorb --test law_check --test mcp_transport -- --nocapture > gate-quick.log 2>&1"
```

`gate-quick.log` holds no `SKIPPED` line, and its only failing test is the one named above.

## Deliver

In your job directory:

- `patches/`: `git format-patch 799cbf1..HEAD -o patches`, one commit, with an English message that says what changed and why.
- `notes.md`:
  - the profile's settings and why;
  - the six timed runs, as a table of profile, run, cargo `Finished` time, test time and wall time, with the commands;
  - the result counts of each test file under both profiles.
- `gate-quick.log`.

Announce the sha256 of a tar of these files to the judge.

## Acceptance

The judge applies the patch with `git am` on the pinned commit and reads the diff. Then the judge appends a comment line to `src/serve3/tools.rs`, runs `cargo test --profile quick --test survey_tiles` once on the 4080, and checks:

1. the test passes;
2. the cargo `Finished` time is within twice the median `quick` time in `notes.md`;
3. that time is below the median `release` time in `notes.md`.

The job is refused if any check fails, or if anything outside the scope changed.
