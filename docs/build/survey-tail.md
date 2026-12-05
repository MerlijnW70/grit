# Job: keep the tiles read of the last frames on the device

Grit (https://github.com/MerlijnW70/grit, branch `main` at commit 699392b) is a sparse-grid cellular simulation on Vulkan compute, built on the simdr SPIR-V emitter (local F:\simdr at commit 9dec3b7). A world with tiles holds one small world a tile and bit, and `grit_world_read` `form` `tiles` answers, for each, its count, box and hash at the current frame, made on the device (`docs/law-worlds.md`, section "Tiles: many small worlds in one"; `src/branch/survey.rs`).

## Goal

To tell a still life from an oscillator or a ship, the numbers of several recent frames are needed, and reading them back every frame is slow. This job keeps them on the device: a world made with `"tiles": {"side": ..., "wall": ..., "tail": p}` records the tiles read of each of its last `p` frames into a ring on the device as it steps, and a read answers them for one tile and bit range without stepping again.

## Requirements

- `tiles` takes an optional `tail`, from 1 to 64 (`limits.tiles_tail_most`). Without it nothing changes.
- With `tail` p, after every frame of a step the device writes the frame's record of every tile and bit (the same eight words the `tiles` read makes, on the current plane) into ring slot `frame mod p`. Only the records are written; the host reads nothing while stepping.
- `grit_world_read` `form` `tail` answers, for tiles and bits from `cursor` on, `[tile, bit, [[frame, count, [x0,y0,z0], [x1,y1,z1], hash], ...]]`, with the last `min(p, frames run)` frames in ascending frame order. It leaves out tiles and bits whose count is 0 at every one of those frames. Paging works as the `tiles` read: `cursor`, `next`, and the byte bound.
- The records equal what a `tiles` read made at that frame answers. A test steps a world of random starts and the c/2 ship (seed below) for `p + 5` frames, reading `tiles` after each frame. It then checks that `tail` answers exactly the last `p` of those, for dense and sparse worlds, and for at least two values of `p`.
- Refusals, listed by `grit_describe` and documented: `tiles_tail` (tail outside 1 to 64), and `read_form` (`tail` on a world without a tail, or with box fields).
- The ring is saved and opened with the world (the world-file `TILE` section, or a new section; say which in `docs/world-format.md`), forked and restored. A test checks the ring after a save and open.
- Pricing: a frame of a world with a tail adds the tiles times 32 records to its price, as words written. Say so in the docs.
- No quick fixes: the ring is written on the device every frame. There is no host-side recording, no special cases for the tests, no disabled checks and no TODOs. What cannot be done properly goes under "Deviations" in `notes.md`.
- English only. Every number in a document or commit message comes from a run named in `notes.md`.
- Scope: `src/border.rs`, `src/branch.rs`, `src/branch/*.rs`, `src/serve3/*.rs`, `docs/law-worlds.md`, `docs/world-format.md`, a new file under `tests/`, and the pinned hash strings of existing tests.

c/2 ship of B6/S3,4,5,9, moving along +y: `[[0,0,1],[0,0,2],[1,0,0],[1,0,3],[1,2,0],[1,2,1],[1,2,2],[1,2,3],[2,2,0],[2,2,1],[2,2,2],[2,2,3]]`

## How to work

- Clone both repositories next to each other into your job directory:
  - `git clone https://github.com/MerlijnW70/grit grit`, then `git -C grit checkout 699392b`;
  - `git clone F:\simdr simdr`, then `git -C simdr checkout 9dec3b7`.

  Never change F:\grit or F:\simdr themselves.
- Windows, PowerShell, GPUs RTX 4080 and AMD Radeon (`GRIT_DEVICE=<substring>`, `GRIT_REQUIRE_DEVICE=1`).
- Iterate with `cargo test --profile quick --test <file>`. A rebuild after a one-line change takes seconds. Never build the whole test suite.

## Gate

```
cargo fmt --all --check
$env:RUSTFLAGS = "-D warnings"; cargo clippy --all-targets --profile quick; Remove-Item Env:RUSTFLAGS
$env:GRIT_REQUIRE_DEVICE = "1"; $env:GRIT_DEVICE = "4080"
cmd /c "cargo test --profile quick --no-fail-fast --test <your new test file> --test survey_tally --test survey_tiles --test law_check --test law_driven --test world_pages -- --nocapture > gate-4080.log 2>&1"
```

Every test in `gate-4080.log` passes, with no `SKIPPED` line.

## Deliver

- `patches/`: `git format-patch 699392b..HEAD -o patches`, with English commit messages that say what and why.
- `notes.md`: what was done, the gate's commands and exit codes, the numbers with their commands, and deviations.
- `gate-4080.log`.

Announce the sha256 of a tar of these files to the judge.

## Acceptance

The judge applies the patches with `git am` at the pinned commit, reads the diff for shortcuts, runs clippy, and runs your new test file under `--profile quick` on the 4080. The job is refused if any of these fail, or if anything outside the scope changed.
