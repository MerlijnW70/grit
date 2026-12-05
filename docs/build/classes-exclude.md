# classes read: leave out entries of given counts, on the device
Why: a collision search gets thousands of moving entries of ship sizes it already knows; they should never leave the device.

Grit https://github.com/MerlijnW70/grit at the commit that adds this file, simdr F:\simdr at 9dec3b7. The `classes` read is in `src/branch/classes.rs` and `src/serve3/tools.rs`.

## Requirements
R1: `grit_world_read` with `form` `classes` takes an optional `exclude_counts`, a list of 1 to 64 distinct whole numbers from 0 to 2^32-1.
R2: An entry whose count is in `exclude_counts` is not listed. It still counts in `totals`. A new field `excluded` gives the number of wanted entries that were left out because of their count.
R3: The filter runs on the device, inside the classify and compaction passes. The host never receives an excluded entry. Paging, `listed` and `next` count only the entries that are listed.
R4: Refusals: `classes_exclude` for an empty list, more than 64 numbers, a repeated number, or a number out of range. `read_form` for `exclude_counts` with any form but `classes`. Both are listed by `grit_describe`.
R5: Tests, added to `tests/survey_classes.rs`:
- a world whose tiles hold the c/2 ship of B6/S3,4,5,9 at known tiles and bits, plus random starts, read after 40 frames with `want` `["moving"]` and `exclude_counts` `[12]`, lists no entry of count 12, and `excluded` equals the number of moving entries of count 12 in the same read without the filter;
- with the filter, `totals` are equal to those of the unfiltered read;
- a read with a filter that matches nothing lists exactly the unfiltered entries;
- paging with the filter returns the same entries as one large page;
- each refusal in R4.
R6: No comments added in code, and no doc files changed.

## Edge cases
E1: `exclude_counts` together with `want` listing classes whose entries all match the filter → `entries` empty, `excluded` equals their number, no `next`.
E2: count 0 in `exclude_counts` with `want` `["dead"]` → every dead entry left out.

```lightjob-scope
src/branch/classes.rs
src/branch/survey.rs
src/branch.rs
src/serve3/*.rs
tests/survey_classes.rs
tests/law_check.rs
tests/law_driven/pins.rs
tests/world_pages.rs
```

```lightjob-env
RUSTFLAGS=-D warnings
GRIT_REQUIRE_DEVICE=1
GRIT_DEVICE=4080
```

```lightjob-gate
warm: true
keep: target/
sibling: simdr=F:/simdr@9dec3b7
timeout: 2400
cargo fmt --all --check
cargo clippy --all-targets --profile quick
cargo test --profile quick --test survey_classes --test law_check --test law_driven --test world_pages --test mcp_transport
```
