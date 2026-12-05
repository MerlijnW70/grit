# Design: a batched small-world survey

Status: proposal, 2026-12-04. Nothing here is built. Every number below was measured in the session that wrote this, or is a constant quoted from the code with its file.

## The gap

Grit runs few large worlds well: the GL5 period-28 puffer ran 100,128 generations in a 64 x 64 x 65,536 sparse world in 9.1 s (RTX 4080, tallied every 168 generations, 72 tallies equal to the host simulator). Discovery needs the opposite shape: tens of thousands of small, independent starts over a short window, most of which end in nothing. GL5 ran that on the CPU: 63,780 starts of two puffers, 1,200 generations each, took 906 s on 12 threads of `hsim4`, a Rust hash-map simulator outside this repository.

Measured on 3,000 of those starts, sampled at random:

- 33% are dead or settled, and every one of them by generation 64. None settles between 64 and 1,200.
- A settled start never spreads far: the largest side of its box has a median of 9 cells, p90 11 and p99 26.
- 67% are still growing at 1,200 (puffers, c/2 along an axis, so about 600 cells long). The largest population of a start has a median of 2,072 cells and p99 3,636.

So the work is in the growers, and a growth pattern does not fit in a small box. The design has to recognise growth early and pass it on, not run it to the end.

## What exists, and where

On `main` before the merge of `core-rv2-r3` (92acc0d):

- A world is one `Resident` with its own buffers, descriptor set and pipelines (`src/branch.rs:444-460`). Frames go in batches of 64 per command buffer (`src/branch.rs:26`). The server caps a submission at 250 ms (`src/serve3/budget.rs:11-17`).
- The grid is a torus of power-of-two sides, wrapped by masking (`src/geometry.rs:172-185`, `src/halo.rs:126`). The engine is a block automaton on 2 x 2 x 2 octs (`src/sand3.rs:76-98`).
- On `main` a law may look at neighbours only on a plane it never writes (`halo_written`, `src/law/expand.rs:1128`). A synchronous B/S rule cannot be written as a law there.
- The tally is the rule's counts summed over the whole world each frame (`src/live.rs:1732-1745`). `src/question/kernel.rs` and `reduce.rs` hold a device reduction over one box (count, sum, min, max, histogram, moments). It is not reachable over MCP.
- Reads and writes take at most 4,096 cells and a slice at most 65,536 (`READ_MOST`, `SLICE_MOST`, `src/serve3/mod.rs:56-64`).
- The circuit search is the precedent for a crowd. Up to 65,536 candidates (`CROWD`, `src/serve.rs:21`) sit side by side in one binding, one lane per candidate (`src/marking.rs:187-192`). Every 100 rounds the host reads all scores and picks the leader on the host (`src/serve.rs:511,640`). A result that is not solved carries `rounds` and `crowd` (`src/serve.rs:799-805`). Each doubling of the crowd rebuilds the kernels, because sizes are baked in as constants: there are no push constants.
- Stream compaction already makes a list on the device and tells the host its length: `sweep` and `scan` write `GRAND`, `gather` scatters into `DENSE`, `prepare` writes an indirect dispatch (`src/sweep.rs:107-137`, `src/compact.rs:450-838`). The host reads one word, then the list (`src/bin/pour.rs:128`).

From branch `core-rv2-r3`, merged into `main` at 28da4bb (117 commits; the GL4 and GL5 runs used a build of 552419a on it):

- Laws iterate on alternating planes (5b6bfa1), so a synchronous B/S rule runs as a law with `"alternate": [0, 1]`.
- Bit-parallel laws (7e95a11). A law learned on bit 0 with `"parallel": true` acts on all 32 bits at once, so one world carries 32 independent worlds, one per bit. GL4 ran 32 starts per world this way; GL5's `gpuff28.py` used it for one puffer.
- Per-bit counts of a box on the device in one read, count plus box per bit (c98b3cc, 3dd9caf).
- An absorbing border (880286b) and laws that look on sparse worlds (f9232da).
- `grit_law_check` (`src/serve3/check.rs`): up to 256 starts (`STARTS_MOST`), each scored against targets, with a sha256 fingerprint of each end state. Under a wrapped border it shares one dense world among tiles, each with a margin of `(1 + halo) * frames` cells. That margin grows with the window, so it does not scale to 1,200 frames. It checks against a known answer. It does not discover.

This design builds on `main` at 6608d5d, which holds that branch.

## The design

### 1. Packing: tiles times bits

One sparse world holds a lattice of tiles. Each tile holds 32 starts, one per bit.

- A tile has side `T` (a power of two and a whole number of bricks; a brick is 16 x 16 x 8 cells at subgroup 32, `src/bricks.rs:150-175`). Each tile is surrounded by an absorbed shell: cells forced to 0 at every frame. This generalises the absorbing border to a lattice of boxes.
- N starts need `ceil(N / 32)` tiles. 63,780 starts are 1,994 tiles. At `T = 64` that is a lattice of 13 x 13 x 12 tiles, a world of 1,024 x 1,024 x 1,024 cells less the empty corner. Sparse bricks that are all zero hold no slot, so the cost follows the live cells, not the lattice.
- Each start is bit `b` of tile `t`, written once at frame 0 with the existing one-submission write (0eb78be). Starts come from a generator, never as cell lists over MCP: a file in the server directory, a seeded soup, or an enumerated product (object A, object B, phases, orientations, offsets, as `pairs2.py` in GL5 does). A start's index then names it on the host and on the device alike.
- One law per batch: the law and its params are shared, as today.

### 2. Exact until the edge

A tile with an absorbed shell is a bounded world, not an infinite one. It equals an infinite world bit for bit as long as no live cell has come within the law's halo of the shell. The batch records, per tile and bit, `edge`: the first frame at which a live cell enters that ring. Before `edge` the run is exact against an unbounded simulator. At and after `edge` the start is classified `reached_edge`, and the batch stops judging it. This keeps the exactness promise without a margin that grows with the window.

### 3. On-device classification

At the end of the window `W`, plus a tail of `P_MOST` frames before it, one reduction per frame over the tiles writes, per tile and bit: the live count, the box, and a hash of the cells relative to the box's low corner. That makes the hash blind to translation. It extends the per-bit box count of c98b3cc from one box to a lattice of boxes, and it touches only listed bricks.

A small kernel per tile and bit then classifies the start:

| class | test on the device |
|---|---|
| dead | count 0 |
| still | hash and box equal at W and W-1 |
| oscillator p | least p <= P_MOST with hash at W-p equal and box unmoved |
| ship p, d | least p with hash at W-p equal and the box moved by d |
| grows | count series exactly periodic with positive gain over the tail |
| reached_edge | `edge` <= W |
| unresolved | none of the above |

A tile hash sees the whole tile, so a ship next to debris is `unresolved` or `reached_edge`, not `ship`. Splitting into components stays on the host, as `hsim4` does it now.

### 4. Only hits come back

The classes the caller asks for are compacted into a hit list with the existing sweep, scan and gather path. Each record holds start index, class, period, displacement, gain, `edge`, count and a fingerprint. The host reads `GRAND`, then the list, and never a whole world. Totals per class come back in every answer, so a search with no hit still says what it spent: starts, frames, window and the count in every class.

### 5. Second stage and host check

- `reached_edge` and `grows` hits can go into long thin tiles (for example 64 x 64 x 2,048, as `gpuff28.py` used) for growth classification, or into a `grit_world_*` world for long runs and collisions.
- The host re-runs every hit before it leaves the server, on the CPU replay of the law (`OneStep` on the CPU, `src/law.rs:350`), up to the frame the class was judged at, and compares the fingerprint. An answer carries `checked_on_the_host: true` per hit. An independent simulator (`hsim4`, Python sets) stays outside the server, as GL5 used them.

### 6. The MCP tool

A tool, say `grit_law_survey`, runs one batch:

- **Input:** law and params, tile side, window, `P_MOST`, a start generator, the classes wanted, and a budget in ms.
- **Output:** totals per class, the hits, the spent budget, and refusals by code.
- **Limits for `grit_describe`:** most starts, most tile side, most window, most `P_MOST`, and most hits returned.
- **New refusal codes:** too many starts, a tile too small for a start, a window over the budget, and too many hits.

Pricing follows `grit_law_check`: the bricks built, the cells written, and the frames times the held bricks.

## How it is checked

GL5 left a ground truth: `pairs-p6full.json` (ships per start at 1,200 generations) and `pairs-perfull.json` (exact periodic growth per start at 1,500), both made by `hsim4` from 63,780 enumerated starts. A survey of the same starts has to agree with them class for class, on every start judged before `edge`, and its wall time is measured against the 906 s above. No speed-up is promised before it is measured.

## Jobs, in order

Each is a build spec in `docs/build/`, judged on a fresh clone: the gate on the GPU, plus a deliberate break that must fail a named test.

1. **Tiles times bits with an absorbed lattice and `edge`** (`docs/build/survey-tiles.md`, merged at 88f342c). Test: each start of a batch equals its own `grit_world_create` world bit for bit up to its `edge` (fingerprints), on random starts and on the GL5 seeds.
2. **Per-tile, per-bit reduction (count, box, translation-free hash) at the current frame**, as the `tiles` read (`docs/build/survey-tally.md`). Test: equal to the same numbers computed on the host from the read-back states.
3. **A tail of those numbers kept on the device over the last `P_MOST` frames, a classifier over it, plus hit compaction.** Test: the known objects classify as expected. A dead seed is dead, a still life is still. The c/2 ship of B6/S3,5,9 is a ship with p 2 and d (0, 1, 0). The p6 and p28 puffers are `grows` with gains 8 per 6 and 8 per 28, or `reached_edge` in a small tile. The test also checks that only requested classes come back.
4. **The MCP tool,** with generators, limits, refusal codes, budget totals and the host re-check. Test: schema, refusals, and the agreement with the GL5 ground truth on the 2,361 starts of `pairs-per-pilot.json`.
5. **Optional:** the long thin second stage.
6. **Later: a loop over batches.** The hits of one batch seed the next. The host rebuilds each hit from its start index, because generators are deterministic, so no cells are read back. A new generator kind takes a list of hits and makes variants of each: the hit plus a cell, or plus a second object at other phases, orientations and offsets, as GL5 did by hand (two p6 puffers gave the p28 head, which then met everything). `form` `clear` empties single starts between batches. Starting from a hit's end state instead of its seed needs that tile read back, at most 4,096 cells a read. Test: a loop seeded with the p6 puffer finds the p28 head among the variants of a second p6.
