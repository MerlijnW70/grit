# Job: classify every tile and bit on the device and return only the hits

Grit (https://github.com/MerlijnW70/grit, branch `main` at commit 98d4762) is a sparse-grid cellular simulation on Vulkan compute, built on the simdr SPIR-V emitter (local F:\simdr at commit 9dec3b7). A world made with `"tiles": {"side": ..., "wall": ..., "tail": p}` keeps, on the device, the tiles-read record (count, least and greatest tile-local corner, hash) of every tile and bit for each of its last `p` frames (`docs/law-worlds.md`, "Tiles: many small worlds in one"; `src/branch/survey.rs`), and `first_absorbed` per tile and bit for the wall.

## Goal

A search over millions of small starts needs one answer per start: died, still, oscillating, moving, or reached the wall. Reading every record back costs too much. This job classifies on the device and returns a compacted list of only the starts of the requested classes.

## Requirements

- New read form `grit_world_read` `form` `classes`, on a world with a tail, takes `want`: a non-empty list of class names from `dead`, `still`, `periodic`, `moving`, `wall`, `other`. It answers `[tile, bit, class, period, [dx, dy, dz], count]` for every tile and bit of a wanted class, in tile-then-bit order, with paging (`cursor`, `next`, byte bound) as in the `tiles` read, and a total per class over all tiles and bits.
- Classes, decided on the device from the ring at the current frame `f` (newest slot) and `first_absorbed`, in this order:
  1. `wall`: the wall was reached (`first_absorbed` is set). `period` is 0. `[dx,dy,dz]` is 0. `count` is the newest count.
  2. `dead`: count 0 at frame `f`.
  3. For the least `q` from 1 to `min(p - 1, frames run)` with equal count and hash at `f` and `f - q`: `still` if `q = 1`, or `periodic` with `period q` if the least corner did not move. Otherwise `moving` with `period q` and `[dx,dy,dz]` = least corner at `f` minus at `f - q`.
  4. `other`: none of the above.
- The hash is translation-invariant (relative to the least corner), so equal count and hash with a moved corner is a translated copy. Two different patterns with equal count and hash are possible. The docs must say that a class is a candidate the host must confirm. The `classes` read does not confirm it.
- Compaction runs on the device: one pass classifies and counts per window, a prefix sum gives each hit its place, and a pass writes the hits. Only the totals and the hits come back, never one word per tile and bit for tiles that are not wanted.
- A test builds a world of tiles with a tail of 16. It holds, at known tiles and bits, the c/2 ship of B6/S3,4,5,9 below (expected `moving`, period 2, a move of 1 along one axis), a still life, a start that dies, a start that reaches the wall, and random starts. After 40 frames it checks every listed entry against the host's own classification of the same `tail` read. The totals per class must equal the host's. A read with `want` `["moving"]` must return exactly the moving entries. Run it for dense and sparse worlds.
- Refusals, listed by `grit_describe` and documented: `read_form` (`classes` on a world without a tail, or with box fields, `plane` or `current`), and `classes_want` (an empty list or an unknown class name).
- No quick fixes: classification and compaction run on the device. There is no host-side classification in the server, no special cases for the tests, no disabled checks and no TODOs. What cannot be done properly goes under "Deviations" in `notes.md`.
- English only. Every number in a document or commit message comes from a run named in `notes.md`.
- Scope: `src/branch.rs`, `src/branch/*.rs`, `src/border.rs`, `src/serve3/*.rs`, `docs/law-worlds.md`, a new file under `tests/`, and the pinned hash strings of existing tests.

c/2 ship of B6/S3,4,5,9, moving along +y: `[[0,0,1],[0,0,2],[1,0,0],[1,0,3],[1,2,0],[1,2,1],[1,2,2],[1,2,3],[2,2,0],[2,2,1],[2,2,2],[2,2,3]]`

## How to work

- Clone into your job directory:
  - `git clone https://github.com/MerlijnW70/grit grit`, then `git -C grit checkout 98d4762`;
  - `git clone F:\simdr simdr`, then `git -C simdr checkout 9dec3b7`.

  Never change F:\grit or F:\simdr.
- Windows, PowerShell, RTX 4080 (`GRIT_DEVICE=4080`, `GRIT_REQUIRE_DEVICE=1`).
- Iterate with `cargo test --profile quick --test <file>`. Never build the whole test suite.

## Gate

```
cargo fmt --all --check
$env:RUSTFLAGS = "-D warnings"; cargo clippy --all-targets --profile quick; Remove-Item Env:RUSTFLAGS
$env:GRIT_REQUIRE_DEVICE = "1"; $env:GRIT_DEVICE = "4080"
cmd /c "cargo test --profile quick --no-fail-fast --test <your new test file> --test survey_tail --test survey_tally --test law_check --test law_driven --test world_pages --test schema_conditional --test mcp_transport -- --nocapture > gate-4080.log 2>&1"
```

Every test passes, with no `SKIPPED` line.

## Deliver

- `patches/` (`git format-patch 98d4762..HEAD -o patches`, English commit messages).
- `notes.md` (what was done, the gate's commands and exit codes, the numbers with their commands, deviations).
- `gate-4080.log`.

Announce the sha256 of a tar of these files to the judge.

## Acceptance

The judge applies the patches with `git am` at the pinned commit, reads the diff for shortcuts, runs clippy, and runs your new test file under `--profile quick` on the 4080. The job is refused if any of these fail, or if anything outside the scope changed.
