# Job: many small worlds in one, exact until each touches its walls

Grit (https://github.com/MerlijnW70/grit, branch `core-rv2-r3` at commit 28da4bbc4dc0b92fd9d61b5f9dd5d2ddd137a595) is a sparse-grid cellular simulation on Vulkan compute, built on the simdr SPIR-V emitter (local F:\simdr at commit 9dec3b7). This job touches the absorbing border (`src/border.rs`, `src/branch.rs`, `src/branch/read.rs`, `src/serve3/tools.rs`, `src/serve3/errors.rs`, `docs/law-worlds.md`). It is job 1 of the batched survey in `docs/design/batched-survey.md` (on `main`, not on the pinned branch; it is quoted where needed below).

## Goal

A law world can already hold 32 independent worlds, one per bit (`"parallel": true`), and can zero a shell of cells along its outer edge after every frame (`absorb`). This job adds a grid of such shells: the world is cut into tiles of a given side, the cells of a wall of given thickness around every tile are zeroed after every frame, and the device records, for every tile and every bit, the first frame at which the walls zeroed a set bit there. Afterwards one world of side 1024 holds tens of thousands of separate small worlds, and the host learns, without reading cells, which of them stayed inside their tile. Until that frame each one equals, bit for bit, the same start in an unbounded world.

## Requirements

- `grit_world_create` takes `tiles`: `{"side": [tx, ty, tz], "wall": w}`. Each `t` is a power of two of at least 8 that divides the world's side on its axis. `w` is at least 1, with `2 * w < t` on every axis. A cell is in a wall when `x mod tx < w` or `x mod tx >= tx - w` on any axis, and likewise for y and z. After every frame, on the device, every plane of every wall cell is zeroed, on dense and sparse worlds, with `alternate` and `parallel`, as `absorb` does for the outer shell. `tiles` and `absorb` together are refused. The name `tiles` is chosen because `lattice` already means the brick lattice (`format::lattice_of`) and the voxel lattice of `src/bake`.
- The device keeps one word per tile and bit, `first_absorbed`. It starts at `0xFFFFFFFF`. At the end of frame f, before the walls are zeroed, any wall cell of tile k with bit b set makes it `min(first_absorbed, f)`. A cell belongs to the tile whose box holds it.
- `grit_world_read` takes `form` `"absorbed"` and answers the entries that are set, ascending by tile then bit, as `[tile, bit, frame]`, with tiles numbered x fastest, then y, then z. At most 65,536 entries a call, continued by `cursor` as `grit_world_slice` does. The answer also carries `tiles` and `set`, the number of set entries.
- Exactness. The test builds a parallel B/S law from B6/S3,4,5,9, as `tests/` already builds learned parallel laws. It writes random starts of at most 64 cells into the middle of tiles of side 32 (all 32 bits, several tiles) and steps 300 frames. For every tile and bit it checks against the same start run alone in an unbounded world. The reference is a CPU stepper written in the test that keeps only the live cells in a set and applies birth on 6 and survival on 3, 4, 5 and 9 over the 26 neighbours. The test first checks that reference against a world without tiles of side 256 under the same law, for 50 frames from one start.
  - When the entry is unset, the tile's cells of that bit equal the unbounded run's cells at frame 300, translated.
  - When the entry is set to f, frame f is the first frame at which the unbounded run has a live cell inside the wall region of that tile's coordinates.
  - The test covers at least one start of each case.
- Fixed seeds. The 20-cell period-28 puffer seed and the 12-cell c/2 ship of B6/S3,5,9 (both below) are written into one tile of side 64 each. Their `first_absorbed` equals the frame at which the set-based reference first puts a cell in the wall. For the ship, the reference runs under B6/S3,4,5,9, the batch's law, where the ship also flies.
- Independence. Clearing one tile's bits with `form` `clear` changes no other tile's cells or entries.
- Saved, forked, opened and restored worlds carry the tiles and the entries, as they carry `absorb`. `grit_world_back` refuses `not_reversible` on a world with tiles.
- Refusals, each with a code listed by `grit_describe` and documented: `tiles_side` (a side that is not a power of two, under 8, or that does not divide the world), `tiles_wall` (`w < 1` or `2 * w >= t`), `tiles_absorb` (both given), and `read_form` (`absorbed` on a world without tiles).
- `docs/law-worlds.md` gets a section on tiles and the `absorbed` read, written as the sections on absorbing borders and bit tallies are. `grit_describe` lists the new limits.
- Pricing follows `absorb`: a frame of a dense world is priced as its cells plus its wall cells, and one of a sparse world as twice its held bricks' cells.
- Public behaviour outside the goal is unchanged: every test that passes at the pinned commit still passes, and no test is deleted, ignored or weakened. A test that has to change says why in its commit message.
- New behaviour comes with a test in `tests/` that fails at the pinned commit and passes with the patch.
- Code follows the repository: English throughout, the lints in `Cargo.toml` (`unwrap_used` and `panic` are denied), and no new dependency.
- Every number written into a comment, README, document or commit message is produced by a command named in the delivery notes.
- Scope: `src/border.rs`, `src/branch.rs`, `src/branch/*.rs`, `src/bricks.rs`, `src/live.rs`, `src/serve3/*.rs`, `docs/law-worlds.md`, `docs/world-format.md`, and new files under `tests/`. Nothing else.

Seeds, as `[x, y, z]` cells; both move along +y:

- p28 puffer, B6/S3,4,5,9: `[[0,0,1],[0,0,2],[0,1,1],[0,1,2],[0,2,1],[0,2,2],[1,2,0],[1,2,3],[1,3,0],[1,3,3],[1,6,0],[1,6,1],[1,6,2],[1,6,3],[2,3,0],[2,3,3],[2,6,0],[2,6,1],[2,6,2],[2,6,3]]`
- c/2 ship, B6/S3,5,9 (also lives in B6/S3,4,5,9): `[[0,0,1],[0,0,2],[1,0,0],[1,0,3],[1,2,0],[1,2,1],[1,2,2],[1,2,3],[2,2,0],[2,2,1],[2,2,2],[2,2,3]]`

## How to work

- Clone both repositories next to each other into your job directory, so that Grit's `simdr = { path = "../simdr" }` resolves:
  - `git clone https://github.com/MerlijnW70/grit grit`, then `git -C grit checkout 28da4bbc4dc0b92fd9d61b5f9dd5d2ddd137a595`;
  - `git clone F:\simdr simdr`, then `git -C simdr checkout 9dec3b7`.

  Never change F:\grit or F:\simdr themselves.
- Build and test on Windows with the machine's GPUs (an NVIDIA RTX 4080 and an AMD Radeon iGPU, both with Vulkan 1.4). `GRIT_DEVICE=<substring>` picks a device by name, case-insensitive, and a test fails when no device matches it. `GRIT_REQUIRE_DEVICE=1` makes every skip fail. With neither set, a test on a machine without Vulkan prints `SKIPPED` and passes, so a green run with `SKIPPED` lines has not tested anything on that device.
- Run the gate below before delivering, and keep its output.

## Gate

Run in PowerShell from the Grit clone, in this order. Each step must exit 0.

```
cargo fmt --all --check
$env:RUSTFLAGS = "-D warnings"
cargo clippy --all-targets
cargo clippy --no-default-features --all-targets
Remove-Item Env:RUSTFLAGS
$env:RUSTDOCFLAGS = "-D warnings"; cargo doc --no-deps; Remove-Item Env:RUSTDOCFLAGS
$env:GRIT_REQUIRE_DEVICE = "1"
$env:GRIT_DEVICE = "4080"; cmd /c "cargo test --release --no-fail-fast -- --nocapture > gate-4080.log 2>&1"
$env:GRIT_DEVICE = "Radeon"; cmd /c "cargo test --release --no-fail-fast --test <your new test file> -- --nocapture > gate-radeon.log 2>&1"
```

- `gate-4080.log` contains no `SKIPPED` line and no failed test. `--nocapture` is required: `SKIPPED` goes to stderr, which libtest swallows for a passing test. Count with `Select-String -CaseSensitive -Pattern 'SKIPPED' gate-4080.log`. Without `-CaseSensitive` it also matches test names that contain "skipped".
- `gate-radeon.log` likewise. The Radeon reports a different subgroup width than the 4080, and the walls must not depend on it.
- The gate's wall time at the pinned commit has not been measured. Report yours in `notes.md`.

## Deliberate break

A green suite proves nothing unless it can turn red. The delivery includes `break.patch`: a small change on top of your patches that undoes the essential part of the work and makes at least one named test fail. Examples: walls zeroed on two axes only, `first_absorbed` taken after the walls are zeroed instead of before, or a tile index off by one. Name the test and paste its failure.

The judge also writes a break of their own choosing against the delivered code. If no test fails under the judge's break, the job is refused.

## Deliver

In your job directory:

- `patches/`: the work as `git format-patch 28da4bbc4dc0b92fd9d61b5f9dd5d2ddd137a595..HEAD -o patches`, one commit per logical step, each with an English message that says what changed and why. The patches must apply with `git am` on a fresh clone at the pinned commit.
- `break.patch`: as above, made with `git diff` on top of the applied patches.
- `notes.md`:
  - what was done and what was not;
  - the gate's commands with their exit codes and wall time;
  - the failing test under `break.patch`, with its output;
  - every number the patches state, with the command that produced it.
- `gate-4080.log` and `gate-radeon.log`.

Announce the sha256 of a tar of these files to the judge.

## Acceptance

The judge, on a fresh clone at the pinned commit:

1. `git am patches/*.patch` applies cleanly.
2. The gate passes, with no `SKIPPED` on the RTX 4080 or the Radeon.
3. `break.patch` applied on top makes the named test fail, and the judge's own break makes a test fail.
4. Every requirement above is met, and every number in the patches reproduces from the command `notes.md` gives for it.
5. Nothing in F:\grit or F:\simdr changed.

The job is refused if any step fails. The judge records why.
