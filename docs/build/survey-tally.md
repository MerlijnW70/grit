# Job: count, bound and fingerprint every small world of a tiled world on the device

Grit (https://github.com/MerlijnW70/grit, branch `main` at commit 88f342c) is a sparse-grid cellular simulation on Vulkan compute, built on the simdr SPIR-V emitter (local F:\simdr at commit 9dec3b7). This job adds a read to worlds with tiles (`docs/law-worlds.md`, section "Tiles: many small worlds in one"). It is job 2 of the batched survey in `docs/design/batched-survey.md`.

## Goal

A world with tiles holds one small world a tile and bit. To tell which of tens of thousands of them died, stood still, repeat or move, the host needs a few numbers for each, without reading cells. This job adds those numbers, computed on the device at the world's current frame: for every tile and bit, the live count, the least and greatest tile-local corner of the live cells, and a fingerprint of the cells relative to that least corner, so that the same shape anywhere in its tile gives the same fingerprint.

## Requirements

- `grit_world_read` takes `form` `"tiles"` on a world with tiles. On the world's current plane (or `plane`, as other reads take it), for every tile `k` and bit `b` with at least one cell whose bit `b` is set, it answers one entry `[tile, bit, count, [x0, y0, z0], [x1, y1, z1], hash]`:
  - `count`: the cells of tile `k` with bit `b` set;
  - `[x0, y0, z0]` and `[x1, y1, z1]`: the least and greatest tile-local coordinate on each axis of those cells (tile-local: the cell's coordinate minus the tile's least corner);
  - `hash`: the wrapping 32-bit sum, over those cells, of `fmix32(dx | dy << 10 | dz << 20)`, where `(dx, dy, dz)` is the cell's tile-local coordinate minus `[x0, y0, z0]`, and `fmix32` is MurmurHash3's finaliser: `h ^= h >> 16; h *= 0x85ebca6b; h ^= h >> 13; h *= 0xc2b2ae35; h ^= h >> 16` on wrapping 32-bit words.
- Tiles and bits with no set cell are not listed. Entries come ascending by tile, then bit. Paging works as the `absorbed` read: `cursor` (tile times 32 plus bit, 0 if left out), `next` when more entries follow, at most 65,536 entries a call, and fewer when their text would pass `limits.absorbed_bytes`. The answer also carries `listed`, the number of tiles and bits with a set cell in the whole world, and `tiles` as the `absorbed` read names it.
- The numbers are computed on the device: the read downloads only the per-tile-and-bit results, never the cells. Its device work follows the held bricks of a sparse world and the cells of a dense one. Two passes are expected (count and bounds, then the hash relative to the least corner), but the design is yours.
- `hash` needs tile sides of at most 1024. `grit_world_create` refuses `tiles_side` for a side above 1024, with `limit` 1024. If 1024 is wider than the world's side, the existing limit stays.
- Correctness. A test in `tests/` builds a parallel B/S law from B6/S3,4,5,9, as `tests/survey_tiles.rs` does, and writes random starts into many tiles on all 32 bits. It covers dense and sparse worlds, and at least two tile sides and walls. It steps a number of frames and compares every entry of the `tiles` read with the same numbers the test computes on the host from the cells of the same world, read back with page or dense reads. The comparison covers every tile and bit, including those that must be absent. It runs at frame 0 and after stepping, so dead, still and moving starts all appear.
- Translation. The 12-cell c/2 ship (below) is written into two tiles at different positions, and into a third tile turned by an axis permutation. After 2 frames, the first two have equal `count` and `hash`, and each tile's box has moved 1 cell along +y. The hash after 2 frames equals the hash at frame 0, for the same tile and bit. The p28 puffer seed (below), in a tile of side 64 with wall 2, after 28 frames, has a box whose y extent grew, and a count other than at frame 0.
- Refusals, each listed by `grit_describe` and documented: `read_form` for `tiles` on a world without tiles, and for `from`, `to`, `since`, `mark`, `bits` or `format` with it; `outside` for a cursor past the entries, as `absorbed` refuses it.
- `docs/law-worlds.md` gets the `tiles` read in the tiles section, written as the `absorbed` read is, with the hash's definition. `grit_describe` lists any new limit.
- Like every read, it is not priced.
- Public behaviour outside the goal is unchanged: every test that passes at the pinned commit still passes, and no test is deleted, ignored or weakened. Pinned tools-list and describe hashes may change, and the commit says why.
- One test fails at the pinned commit and is not this job's: `tests/mcp_transport.rs` `every_published_schema_and_its_validator_agree_on_a_thousand_argument_sets` (the `driven` schemas lack `additionalProperties: false`). It must fail the same way and no other way. Do not fix it here.
- New behaviour comes with a test in `tests/` that fails at the pinned commit and passes with the patch.
- No quick fixes: the numbers are made on the device for dense and sparse worlds, `alternate` and `parallel`. There is no host-side emulation of what this spec puts on the device, no special cases that only make the named tests pass, no disabled or narrowed checks, no hard-coded values and no TODO stubs. What cannot be done properly is said under "Deviations" in `notes.md`.
- Code follows the repository: English throughout, the lints in `Cargo.toml` (`unwrap_used` and `panic` are denied), and no new dependency.
- Every number written into a comment, document or commit message is produced by a command named in the delivery notes.
- Scope: `src/border.rs`, `src/branch.rs`, `src/branch/*.rs`, `src/bricks.rs`, `src/live.rs`, `src/serve3/*.rs`, `docs/law-worlds.md`, new files under `tests/`, and the pinned hash strings of existing tests. Nothing else.

Seeds, as `[x, y, z]` cells; both move along +y under B6/S3,4,5,9:

- p28 puffer: `[[0,0,1],[0,0,2],[0,1,1],[0,1,2],[0,2,1],[0,2,2],[1,2,0],[1,2,3],[1,3,0],[1,3,3],[1,6,0],[1,6,1],[1,6,2],[1,6,3],[2,3,0],[2,3,3],[2,6,0],[2,6,1],[2,6,2],[2,6,3]]`
- c/2 ship: `[[0,0,1],[0,0,2],[1,0,0],[1,0,3],[1,2,0],[1,2,1],[1,2,2],[1,2,3],[2,2,0],[2,2,1],[2,2,2],[2,2,3]]`

## How to work

- Clone both repositories next to each other into your job directory, so that Grit's `simdr = { path = "../simdr" }` resolves:
  - `git clone https://github.com/MerlijnW70/grit grit`, then `git -C grit checkout 88f342c`;
  - `git clone F:\simdr simdr`, then `git -C simdr checkout 9dec3b7`.

  Never change F:\grit or F:\simdr themselves.
- Build and test on Windows with the machine's GPUs (an NVIDIA RTX 4080 with subgroup width 32, and an AMD Radeon iGPU with subgroup width 64, both with Vulkan 1.4). `GRIT_DEVICE=<substring>` picks a device by name, case-insensitive, and a test fails when no device matches it. `GRIT_REQUIRE_DEVICE=1` makes every skip fail.
- A cold release build of the whole test suite at the previous job's pin took 102 min 52 s on this machine, and the full test run on the RTX 4080 took 35 min 48 s with the build warm (the previous job's notes). While you iterate, run `cargo test --release --test <file>` for the files you touch, and the whole suite once at the end.

## Gate

Run in PowerShell from the Grit clone, in this order. Each step must exit 0, except the 4080 test step, whose only failure may be the one named above.

```
cargo fmt --all --check
$env:RUSTFLAGS = "-D warnings"
cargo clippy --all-targets
cargo clippy --no-default-features --all-targets
Remove-Item Env:RUSTFLAGS
$env:RUSTDOCFLAGS = "-D warnings"; cargo doc --no-deps; Remove-Item Env:RUSTDOCFLAGS
$env:GRIT_REQUIRE_DEVICE = "1"
$env:GRIT_DEVICE = "4080"; cmd /c "cargo test --release --no-fail-fast -- --nocapture > gate-4080.log 2>&1"
$env:GRIT_DEVICE = "Radeon"; cmd /c "cargo test --release --no-fail-fast --test <your new test file> --test survey_tiles -- --nocapture > gate-radeon.log 2>&1"
```

- `gate-4080.log` contains no `SKIPPED` line and no failed test but the named one. `--nocapture` is required: `SKIPPED` goes to stderr, which libtest swallows for a passing test. Count with `Select-String -CaseSensitive -Pattern 'SKIPPED' gate-4080.log`.
- `gate-radeon.log` passes in full.

## Deliberate break

The delivery includes `break.patch`: a small change on top of your patches that undoes the essential part of the work and makes at least one named test fail. Examples: the hash taken against the tile's corner instead of the box's least corner, the greatest corner taken as a least, or one bit's count added to its neighbour's. Name the test and paste its failure. The judge also writes a break of their own; if no test fails under it, the job is refused.

## Deliver

In your job directory:

- `patches/`: the work as `git format-patch 88f342c..HEAD -o patches`, one commit per logical step, each with an English message that says what changed and why. The patches must apply with `git am` on a fresh clone at the pinned commit.
- `break.patch`: as above, made with `git diff` on top of the applied patches.
- `notes.md`:
  - what was done and what was not;
  - the gate's commands with their exit codes and wall time;
  - the failing test under `break.patch`, with its output;
  - every number the patches state, with the command that produced it;
  - deviations.
- `gate-4080.log` and `gate-radeon.log`.

Announce the sha256 of a tar of these files to the judge.

## Acceptance

The judge, on a fresh clone at the pinned commit:

1. `git am patches/*.patch` applies cleanly.
2. The gate passes as above, with no `SKIPPED` on the RTX 4080 or the Radeon.
3. `break.patch` applied on top makes the named test fail, and the judge's own break makes a test fail.
4. Every requirement above is met, and every number in the patches reproduces from the command `notes.md` gives for it.
5. Nothing in F:\grit or F:\simdr changed.

The job is refused if any step fails. The judge records why.
