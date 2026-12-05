use std::collections::BTreeMap;
use std::time::Duration;

use crate::border::{Absorb, Box3, TAIL_MOST, TILE_LEAST, TILE_MOST, Tiles, TilesUnfit};
use crate::branch::World;
use crate::branch::classes::{self, Class, Classified, Hit};
use crate::branch::read::{BITS, MARKS_HELD, Mark, Plane, SET_MOST};
use crate::branch::survey::{self, Recorded, Surveyed};
use crate::host::Host;
use crate::wire::{Json, counted, map, text};

use super::budget::{
    self, BATCH_MOST, BUDGET_MOST_MS, BUDGET_MS, Pace, SUBMIT_MOST_MS, Stop, Work, world_cost,
};
use super::cost::{Cost, Priced};
use super::driven::{self, Driven, Side};
use super::errors::{self, Code, Refusal};
use super::journal::{self, Entry, Ledger, Made};
use super::page::{self, PAGE_WORDS};
use super::schema::{choice, needed_unless, object, property, whole, with, word};
use super::transport::{ANSWER_MOST, DEPTH_MOST, ID_MOST, LINE_MOST, PROTOCOL};
use super::{
    DIGITS, Failed, Listed, Live, PAGE_BYTES, POOL_LEAST_CELLS, READ_MOST, SLICE_MOST, STEP_MOST,
    Server, Status, Tool, rules, rules_on, shaped,
};
use crate::calibrate::Key;

pub const SET_READ: &str = "grit_world_read with form set or changed scans the box on the device in one pass, one lane a cell, and moves 12 bytes plus 8 a listed cell back. Like the dense read it is not priced: no budget is charged for it";

pub const ABSORBED_MOST: usize = 1 << 16;

pub const TILES: &str = "grit_world_create with tiles {side: [tx, ty, tz], wall: w} cuts the world into tiles of that side, each a power of two of at least limits.tiles_side_least that divides the world's side; after every frame, on the device, it zeroes every plane of every cell within w cells of its tile's faces (2 w below every side), and before that lowers first_absorbed of the tile and bit of every set bit in such a cell to the frame; grit_world_read with form absorbed lists the entries that are set, at most limits.absorbed_entries a call";

pub const TILES_READ: &str = "grit_world_read with form tiles on a world made with tiles answers, for every tile and bit with a set cell on the plane read, [tile, bit, count, [x0, y0, z0], [x1, y1, z1], hash]: the cells with that bit set, their least and greatest tile-local corner, and the wrapping 32-bit sum of fmix32(dx | dy << 10 | dz << 20) over them, (dx, dy, dz) a cell's tile-local corner less [x0, y0, z0]. The device makes them, at most limits.tiles_read_window tiles a submission, and moves 32 bytes a tile and bit back, never a cell; ascending by tile then bit, at most limits.absorbed_entries a call and fewer when their text would pass limits.absorbed_bytes. Like every read it is not priced";

pub const TILES_TAIL: &str = "grit_world_create with tiles {side, wall, tail: p}, p from 1 to limits.tiles_tail_most, keeps a ring of the last p frames on the device: after every frame the device writes the tiles read of every tile and bit on the current plane, the same eight words, into slot frame mod p, and the host reads nothing while stepping. grit_world_read with form tail answers, for tiles and bits from cursor on, [tile, bit, [[frame, count, [x0, y0, z0], [x1, y1, z1], hash], ...]] over the last min(p, frames run) frames, ascending by frame, leaving out a tile and bit whose count is 0 at every one of them, paged as tiles. A frame of such a world is priced with the tiles times 32 records it writes added to its cells";

pub const TILES_CLASSES: &str = "grit_world_read with form classes and want, a non-empty list of dead, still, periodic, moving, wall and other, on a world whose tiles keep a tail, classifies every tile and bit on the device at the world's frame f from the ring and first_absorbed: wall when first_absorbed is set; else dead when the count at f is 0; else, for the least q from 1 to min(p - 1, frames run) whose frame f - q the ring holds with the count and hash of f, still when q is 1 and periodic with period q when the least corner did not move, moving with period q and [dx, dy, dz] the least corner at f less that at f - q when it did; else other. It answers [tile, bit, class, period, [dx, dy, dz], count] for every tile and bit of a wanted class from cursor on, ascending by tile then bit and paged as tiles, and totals, the tiles and bits of each class over the whole world. exclude_counts, 1 to 64 distinct whole numbers from 0 to 4294967295, leaves out on the device every wanted entry whose count it names: such an entry still counts in totals, never comes back, and is counted in excluded over the whole world; listed, the paging and next count only the entries listed. An empty list, more than 64, a repeated number or one out of range is refused as classes_exclude, and exclude_counts with another form as read_form. A device pass counts the hits of each window of entries, a prefix sum places them and a last pass writes them, so only the totals and the hits come back. A class is a candidate the host must confirm: two different patterns can share count and hash";

pub const TALLY_READ: &str = "grit_world_read with form tally counts each asked bit over the box on the device in one pass and moves 960 bytes back, whatever the box, plane or bits. Like the dense read it is not priced: no budget is charged for it";

pub const TOOLS: &[Tool] = &[
    Tool {
        name: "grit_world_rules",
        shown: rules_shown,
        run: listed_rules,
    },
    Tool {
        name: "grit_world_create",
        shown: create_shown,
        run: created,
    },
    Tool {
        name: "grit_world_write",
        shown: write_shown,
        run: written,
    },
    Tool {
        name: "grit_world_step",
        shown: step_shown,
        run: stepped,
    },
    Tool {
        name: "grit_world_read",
        shown: read_shown,
        run: read,
    },
    Tool {
        name: "grit_world_slice",
        shown: slice_shown,
        run: sliced,
    },
    Tool {
        name: "grit_world_close",
        shown: close_shown,
        run: closed,
    },
    Tool {
        name: "grit_describe",
        shown: describe_shown,
        run: described,
    },
];

#[cfg(feature = "faults")]
pub mod faults {
    use std::cell::Cell;
    use std::time::Duration;

    use super::{Code, Failed, Refusal};
    use crate::clock::Time;

    thread_local! {
        static BATCH: Cell<Option<u32>> = const { Cell::new(None) };
        static STALL: Cell<Option<(u32, Duration, bool)>> = const { Cell::new(None) };
        static SUBMISSION: Cell<Duration> = const { Cell::new(Duration::ZERO) };
        static CELLS: Cell<Duration> = const { Cell::new(Duration::ZERO) };
    }

    pub fn fail_batch(nth: u32) {
        BATCH.set(Some(nth));
    }

    pub fn stall_batch(nth: u32, by: Duration) {
        STALL.set(Some((nth, by, false)));
    }

    pub fn stall_every(by: Duration) {
        STALL.set(Some((0, by, true)));
    }

    pub fn stall_submission(by: Duration) {
        SUBMISSION.set(by);
    }

    pub fn stall_cells(by: Duration) {
        CELLS.set(by);
    }

    pub(crate) fn cells(time: &dyn Time, count: usize) {
        let by = CELLS.get();
        if !by.is_zero() {
            time.sleep(by.saturating_mul(u32::try_from(count).unwrap_or(u32::MAX)));
        }
    }

    pub(crate) fn stall(time: &dyn Time, frames: u32) {
        let fixed = SUBMISSION.get();
        if !fixed.is_zero() {
            time.sleep(fixed);
        }
        match STALL.get() {
            Some((0, by, every)) => {
                if every {
                    time.sleep(by.saturating_mul(frames));
                } else {
                    STALL.set(None);
                    time.sleep(by);
                }
            }
            Some((nth, by, every)) => STALL.set(Some((nth - 1, by, every))),
            None => {}
        }
    }

    pub fn disarm() {
        BATCH.set(None);
        STALL.set(None);
        SUBMISSION.set(Duration::ZERO);
        CELLS.set(Duration::ZERO);
    }

    pub(in crate::serve3) fn batch() -> Result<(), Failed> {
        match BATCH.get() {
            Some(0) => {
                BATCH.set(None);
                Err(Box::new(Refusal::new(
                    Code::Device,
                    "$",
                    "an armed fault failed this batch of frames before it was submitted".to_owned(),
                )))
            }
            Some(nth) => {
                BATCH.set(Some(nth - 1));
                Ok(())
            }
            None => Ok(()),
        }
    }
}

#[cfg(not(feature = "faults"))]
pub(crate) mod faults {
    use super::Failed;

    pub(in crate::serve3) const fn batch() -> Result<(), Failed> {
        Ok(())
    }

    pub(crate) fn stall(_: &dyn crate::clock::Time, _: u32) {}

    pub(crate) fn cells(_: &dyn crate::clock::Time, _: usize) {}
}

pub(super) fn refused(code: Code, field: &str, message: String) -> Failed {
    Box::new(Refusal::new(code, field, message))
}

pub(super) fn limited(code: Code, field: &str, message: String, limit: Json) -> Failed {
    Box::new(Refusal::new(code, field, message).limited(limit))
}

pub(super) fn unread(key: &str) -> Failed {
    refused(
        Code::Malformed,
        &format!("$.{key}"),
        format!("{key} did not reach the tool as its schema names it"),
    )
}

fn whole_of(one: &Json) -> Option<u32> {
    one.int().and_then(|one| u32::try_from(one).ok())
}

pub fn int(held: &Json, key: &str) -> Result<u32, Failed> {
    held.get(key).and_then(whole_of).ok_or_else(|| unread(key))
}

pub(super) fn ints(one: &Json, key: &str) -> Result<Vec<u32>, Failed> {
    one.list()
        .ok_or_else(|| unread(key))?
        .iter()
        .map(|one| whole_of(one).ok_or_else(|| unread(key)))
        .collect()
}

fn corner(held: &Json, key: &str) -> Result<[u32; 3], Failed> {
    let got = ints(held.get(key).ok_or_else(|| unread(key))?, key)?;
    <[u32; 3]>::try_from(got.as_slice()).map_err(|_| unread(key))
}

pub(super) fn words_of<'held>(held: &'held Json, key: &str) -> Result<&'held str, Failed> {
    held.get(key)
        .and_then(Json::text)
        .ok_or_else(|| unread(key))
}

pub(super) fn sized(held: [u32; 3]) -> Json {
    Json::List(held.iter().map(|one| counted(*one)).collect())
}

fn largest(size: [u32; 3]) -> Json {
    sized(size.map(|side| side.saturating_sub(1)))
}

fn inside(size: [u32; 3], at: [u32; 3], what: &str, field: &str) -> Result<(), Failed> {
    if at.iter().zip(size).all(|(one, side)| *one < side) {
        return Ok(());
    }
    Err(limited(
        Code::Outside,
        field,
        format!(
            "{what} {at:?} is outside the world of {} by {} by {} cells",
            size[0], size[1], size[2]
        ),
        largest(size),
    ))
}

pub(super) fn world_number() -> Json {
    whole(
        "the number grit_world_create answered with",
        1,
        i64::from(u32::MAX),
    )
}

fn corner_shown(what: &str) -> Json {
    map(vec![
        ("type", text("array")),
        ("items", word()),
        ("description", text(what)),
        ("minItems", Json::Int(3)),
        ("maxItems", Json::Int(3)),
    ])
}

fn budget_shown() -> Json {
    with(
        whole(
            &format!("milliseconds this call may take; {BUDGET_MS} if left out"),
            1,
            i64::try_from(BUDGET_MOST_MS).unwrap_or(i64::MAX),
        ),
        vec![(
            "default",
            Json::Int(i64::try_from(BUDGET_MS).unwrap_or(i64::MAX)),
        )],
    )
}

pub(super) fn tool(
    name: &str,
    what: &str,
    mut properties: Vec<(&str, Json)>,
    required: &[&str],
) -> Json {
    properties.push(("budget_ms", budget_shown()));
    map(vec![
        ("name", text(name)),
        ("description", text(what)),
        ("inputSchema", object(properties, required)),
    ])
}

fn rules_shown() -> Json {
    tool(
        "grit_world_rules",
        "Name the rules a world can follow and how many parameters each reads.",
        Vec::new(),
        &[],
    )
}

fn names() -> Vec<String> {
    rules().iter().map(|one| one.name().to_owned()).collect()
}

fn create_shown() -> Json {
    let side = |what: &str| whole(what, 0, i64::from(u32::MAX));
    let names = names();
    let named: Vec<&str> = names.iter().map(String::as_str).collect();
    tool(
        "grit_world_create",
        "Open a solid world of wide by deep by tall cells, each side rounded up to a power of two, every cell 0, under a rule or a law. Returns its number.",
        vec![
            ("wide", side("cells along x")),
            ("deep", side("cells along y, which is down")),
            ("tall", side("cells along z; at least 2")),
            (
                "rule",
                choice("a name grit_world_rules lists; give this or law", &named),
            ),
            (
                "law",
                property(
                    "string",
                    "the JSON text of a law, as tests/law/*.law.json; give this or rule. The answer names its hash and quiet class: proved steps listed octs, whole steps every oct and only dense. A law that looks (halo 1) runs dense or sparse",
                ),
            ),
            (
                "alternate",
                map(vec![
                    ("type", text("array")),
                    (
                        "items",
                        whole("a plane", 0, i64::from(crate::law::limits::CHANNELS - 1)),
                    ),
                    ("minItems", Json::Int(2)),
                    ("maxItems", Json::Int(2)),
                    (
                        "description",
                        text(
                            "with law: [a, b] makes the law iterate on the device. Even frames run it as written, looking at a and writing b; odd frames swap a and b. The current generation is on a at an even frame and on b at an odd one. For a grit_law_learn answer give [the read's plane, the write's plane]",
                        ),
                    ),
                ]),
            ),
            (
                "sparse",
                with(
                    property(
                        "boolean",
                        "hold only bricks that are not all one word; false if left out",
                    ),
                    vec![("default", Json::Bool(false))],
                ),
            ),
            (
                "slots",
                whole(
                    "for a sparse world, how many bricks it may hold; if left out, a quarter of them, but never fewer than hold 2097152 cells",
                    1,
                    i64::from(u32::MAX),
                ),
            ),
            (
                "absorb",
                map(vec![
                    ("type", text("array")),
                    ("items", whole("cells", 0, i64::from(u32::MAX))),
                    ("minItems", Json::Int(3)),
                    ("maxItems", Json::Int(3)),
                    (
                        "description",
                        text(
                            "[x, y, z]: after every frame, on the device, zero every plane of every cell within that many cells of the world's edge on that axis, so what flies out never comes back. 0 leaves an axis wrapped, as when left out. The answer names it",
                        ),
                    ),
                ]),
            ),
            (
                "tiles",
                with(
                    object(
                        vec![
                            (
                                "side",
                                map(vec![
                                    ("type", text("array")),
                                    ("items", whole("cells", 0, i64::from(u32::MAX))),
                                    ("minItems", Json::Int(3)),
                                    ("maxItems", Json::Int(3)),
                                    (
                                        "description",
                                        text(
                                            "[tx, ty, tz]: each a power of two of at least 8 that divides the world's side on its axis",
                                        ),
                                    ),
                                ]),
                            ),
                            (
                                "wall",
                                whole(
                                    "cells of the wall inside each face of every tile; at least 1, and twice it below every side",
                                    0,
                                    i64::from(u32::MAX),
                                ),
                            ),
                            (
                                "tail",
                                whole(
                                    "keep the tiles read of each of the last tail frames in a ring on the device, written after every frame (grit_world_read form tail); 1 to 64, none if left out",
                                    0,
                                    i64::from(u32::MAX),
                                ),
                            ),
                        ],
                        &["side", "wall"],
                    ),
                    vec![(
                        "description",
                        text(
                            "cut the world into tiles of side cells; after every frame, on the device, zero every plane of every cell within wall cells of its tile's faces, and record for every tile and bit the first frame such a cell held that bit set (grit_world_read form absorbed). Not with absorb. The answer names it",
                        ),
                    )],
                ),
            ),
            (
                "planes",
                whole(
                    "with neither rule nor law: a data-only world of this many planes, which holds examples, starts and targets and runs nothing; grit_describe says more under limits.data_world",
                    1,
                    i64::from(crate::law::limits::CHANNELS),
                ),
            ),
            (
                "pages",
                map(vec![
                    ("type", text("array")),
                    (
                        "items",
                        object(
                            vec![
                                (
                                    "plane",
                                    whole(
                                        "the plane the page fills",
                                        0,
                                        i64::from(crate::law::limits::CHANNELS - 1),
                                    ),
                                ),
                                ("format", format_shown("the page's format")),
                                (
                                    "data",
                                    property(
                                        "string",
                                        "every cell of the world as answered, x fastest, as one page: base64 of little-endian words",
                                    ),
                                ),
                            ],
                            &["plane", "data"],
                        ),
                    ),
                    ("minItems", Json::Int(1)),
                    (
                        "maxItems",
                        Json::Int(i64::from(crate::law::limits::CHANNELS)),
                    ),
                    (
                        "description",
                        text(
                            "planes to fill once the world is made, each a page of the whole world at the size it answers, each plane once; written, priced and journaled as grit_world_write with form page. The answer adds pages, each plane's written cells",
                        ),
                    ),
                ]),
            ),
            (
                "params",
                map(vec![
                    ("type", text("array")),
                    ("items", word()),
                    (
                        "description",
                        text(
                            "exactly as many words as the rule or law reads; heat reads ignition, chance out of 16, flare",
                        ),
                    ),
                    ("default", Json::List(Vec::new())),
                ]),
            ),
        ],
        &["wide", "deep", "tall"],
    )
}

fn write_shown() -> Json {
    tool(
        "grit_world_write",
        &format!(
            "Set cells of one plane between frames and wake them, so the next frame steps them. At most {READ_MOST} cells a call; the last write to a cell wins. Form clear zeroes bits of a box instead."
        ),
        vec![
            ("world", world_number()),
            ("plane", plane_shown()),
            ("current", current_shown()),
            (
                "form",
                with(
                    choice(
                        "cells: set the cells listed; clear: zero the bits named in bits of every cell of the box from to to, corners included, on the planes named in planes (every plane if left out, the current one with current true), and wake what changed. A box whose from is past its to on an axis wraps across the world's seam there. page: set every cell of the box from to to, corners included, from data, as writing all of them as cells does. cells if left out",
                        &["cells", "clear", "page"],
                    ),
                    vec![("default", text("cells"))],
                ),
            ),
            (
                "from",
                corner_shown("for form clear or page: the box's first corner, [x, y, z]"),
            ),
            (
                "to",
                corner_shown("for form clear or page: the box's last corner, [x, y, z]"),
            ),
            ("format", format_shown("for form page")),
            (
                "data",
                property(
                    "string",
                    "for form page: the box's cells as one page, base64 of little-endian words; grit_describe names the format and the most cells under limits.page",
                ),
            ),
            (
                "planes",
                with(
                    property(
                        "array",
                        "for form clear: the planes to clear, each named once; every plane if left out",
                    ),
                    vec![("items", word()), ("minItems", Json::Int(1))],
                ),
            ),
            (
                "bits",
                with(
                    property(
                        "array",
                        "for form clear: the bits to zero, each from 0 to 31 and named once; all 32 if left out",
                    ),
                    vec![
                        ("items", word()),
                        ("minItems", Json::Int(1)),
                        ("maxItems", Json::Int(i64::from(BITS))),
                    ],
                ),
            ),
            (
                "cells",
                map(vec![
                    ("type", text("array")),
                    (
                        "items",
                        map(vec![
                            ("type", text("array")),
                            ("items", word()),
                            ("minItems", Json::Int(4)),
                            ("maxItems", Json::Int(4)),
                        ]),
                    ),
                    (
                        "description",
                        text("each [x, y, z, word]; with form cells, the default"),
                    ),
                    (
                        "maxItems",
                        Json::Int(i64::try_from(READ_MOST).unwrap_or(i64::MAX)),
                    ),
                ]),
            ),
        ],
        &["world"],
    )
}

fn step_shown() -> Json {
    tool(
        "grit_world_step",
        &format!(
            "Run frames, 1 to {STEP_MOST}. Returns the frame count so far, the rule's tally words of the last frame and how many octs it lists for the next."
        ),
        vec![
            ("world", world_number()),
            (
                "frames",
                with(
                    whole("how many frames; 1 if left out", 1, i64::from(STEP_MOST)),
                    vec![("default", Json::Int(1))],
                ),
            ),
            (
                "driven",
                driven::schema(&format!(
                    "{}; plane 0, or current true on an iterating law, if neither is given. Refused: driven_frames, driven_length, driven_written, outside, page_limit",
                    driven::DRIVEN
                )),
            ),
        ],
        &["world"],
    )
}

fn read_shown() -> Json {
    let shown = tool(
        "grit_world_read",
        &format!(
            "Read the cells of a box, corners included, x fastest, then y, then z, and count them by kind. At most {READ_MOST} cells."
        ),
        vec![
            ("world", world_number()),
            (
                "from",
                corner_shown(
                    "the least corner, [x, y, z]; needed unless form is absorbed, tiles, tail or classes",
                ),
            ),
            (
                "to",
                corner_shown(
                    "the greatest corner, [x, y, z]; needed unless form is absorbed, tiles, tail or classes",
                ),
            ),
            ("plane", read_plane_shown()),
            ("current", current_shown()),
            (
                "form",
                with(
                    choice(
                        &format!(
                            "dense: every cell's word, at most {READ_MOST} cells; set: only the cells whose word is not 0, as [x, y, z, word]; changed: only the cells whose word differs from the mark since names, the same way; tally: for each bit bits names, the count of cells with that bit set and the least and greatest corner of those cells; page: every cell's word as one page in data, base64 of little-endian words, at most {PAGE_WORDS} words; absorbed: on a world made with tiles, the set first_absorbed entries as [tile, bit, frame], ascending by tile then bit, at most {ABSORBED_MOST} a call and fewer when their text would pass {ABSORBED_BYTES} bytes, without from and to; tiles: on a world made with tiles, for every tile and bit with a set cell, [tile, bit, count, [x0, y0, z0], [x1, y1, z1], hash] made on the device, ascending by tile then bit and paged as absorbed, without from and to; tail: on a world whose tiles keep a tail, for every tile and bit with a set cell at one of the last frames the ring holds, [tile, bit, [[frame, count, [x0, y0, z0], [x1, y1, z1], hash], ...]] ascending by frame, paged as tiles, without from, to, plane and current; classes: on a world whose tiles keep a tail, every tile and bit classified on the device as limits.tiles_classes says, answering [tile, bit, class, period, [dx, dy, dz], count] for those of a class want names and totals of every class, paged as tiles, without from, to, plane and current. A set, changed or tally box may be any size; at most {SET_MOST} cells are listed. dense if left out"
                        ),
                        &[
                            "dense", "set", "changed", "tally", "page", "absorbed", "tiles",
                            "tail", "classes",
                        ],
                    ),
                    vec![("default", text("dense"))],
                ),
            ),
            ("format", format_shown("for form page")),
            (
                "since",
                property(
                    "string",
                    "for form changed: a mark an earlier set or changed read of this world answered, with the same from, to and plane or current",
                ),
            ),
            (
                "mark",
                property(
                    "boolean",
                    "for form set or changed: record the box as this read sees it and answer its id as mark, for a later since",
                ),
            ),
            (
                "bits",
                with(
                    property(
                        "array",
                        "for form tally: the bits to count, each from 0 to 31 and named once; all 32 if left out",
                    ),
                    vec![
                        ("items", word()),
                        ("minItems", Json::Int(1)),
                        ("maxItems", Json::Int(i64::from(BITS))),
                    ],
                ),
            ),
            (
                "cursor",
                whole(
                    "for form absorbed, tiles, tail or classes: the entry the answer starts at, tile times 32 plus bit; 0 if left out. An answer that stops before the last entry names the entry to ask for next as next",
                    0,
                    i64::from(u32::MAX),
                ),
            ),
            (
                "want",
                with(
                    property(
                        "array",
                        "for form classes, and needed with it: the classes to list, a non-empty list of dead, still, periodic, moving, wall and other; an empty list or another name is refused as classes_want",
                    ),
                    vec![("items", map(vec![("type", text("string"))]))],
                ),
            ),
            (
                "exclude_counts",
                property(
                    "array",
                    "for form classes: counts whose wanted entries are left out on the device, 1 to 64 distinct whole numbers from 0 to 4294967295; they still count in totals and are counted in excluded. An empty list, more than 64, a repeated number or one out of range is refused as classes_exclude, and the key with another form as read_form",
                ),
            ),
        ],
        &["world"],
    );
    match shown {
        Json::Map(held) => Json::Map(
            held.into_iter()
                .map(|(key, one)| match key.as_str() {
                    "inputSchema" => (
                        key,
                        needed_unless(
                            one,
                            "form",
                            &["absorbed", "tiles", "tail", "classes"],
                            &["from", "to"],
                        ),
                    ),
                    _ => (key, one),
                })
                .collect(),
        ),
        other => other,
    }
}

fn slice_shown() -> Json {
    tool(
        "grit_world_slice",
        &format!(
            "Read one layer across an axis as rows. Kinds are one hex digit a cell, + past 15; words are numbers. At most {SLICE_MOST} cells."
        ),
        vec![
            ("world", world_number()),
            (
                "axis",
                with(
                    choice("x, y or z; z if left out", &["x", "y", "z"]),
                    vec![("default", text("z"))],
                ),
            ),
            (
                "at",
                whole("which layer along the axis", 0, i64::from(u32::MAX)),
            ),
            (
                "as",
                with(
                    choice("kinds or words; kinds if left out", &["kinds", "words"]),
                    vec![("default", text("kinds"))],
                ),
            ),
            (
                "cursor",
                with(
                    whole(
                        "the row the answer starts at; 0 if left out. An answer that stops before the last row names the row to ask for next as next",
                        0,
                        i64::from(u32::MAX),
                    ),
                    vec![("default", Json::Int(0))],
                ),
            ),
            ("plane", plane_shown()),
            ("current", current_shown()),
        ],
        &["world", "at"],
    )
}

fn read_plane_shown() -> Json {
    whole(
        "which plane of a law world's words, below its channels; 0 if left out, but for form tiles the current plane of a world made with alternate",
        0,
        i64::from(crate::law::limits::CHANNELS - 1),
    )
}

fn plane_shown() -> Json {
    with(
        whole(
            "which plane of a law world's words, below its channels; 0 if left out",
            0,
            i64::from(crate::law::limits::CHANNELS - 1),
        ),
        vec![("default", Json::Int(0))],
    )
}

fn format_shown(what: &str) -> Json {
    choice(
        &format!(
            "{what}: bits, one bit a cell, each 0 or 1, 32 cells a word; words, one 32-bit word a cell. words if left out"
        ),
        &["bits", "words"],
    )
}

fn current_shown() -> Json {
    property(
        "boolean",
        "true names the current plane of a world made with alternate: a at an even frame, b at an odd one; leave plane out. The answer names plane",
    )
}

fn current(held: &Json) -> bool {
    matches!(held.get("current"), Some(Json::Bool(true)))
}

fn marking(held: &Json) -> bool {
    matches!(held.get("mark"), Some(Json::Bool(true)))
}

fn plane_of(held: &Json, world: &World<'_>) -> Result<u32, Failed> {
    let plane = match held.get("plane") {
        Some(_) => int(held, "plane")?,
        None => 0,
    };
    if current(held) {
        let Some(alternating) = world.current() else {
            return Err(refused(
                Code::NotIterating,
                "$.current",
                "the world was not made with alternate, so it has no current plane".to_owned(),
            ));
        };
        if plane != 0 {
            return Err(refused(
                Code::PlaneOrCurrent,
                "$.plane",
                "give plane or current, not both".to_owned(),
            ));
        }
        return Ok(alternating);
    }
    let planes = world.planes();
    if plane >= planes {
        return Err(limited(
            Code::Outside,
            "$.plane",
            format!("plane {plane} is past the world's {planes} planes"),
            counted(planes.saturating_sub(1)),
        ));
    }
    Ok(plane)
}

fn close_shown() -> Json {
    tool(
        "grit_world_close",
        "Close a world and free its memory on the device. Its number is never used again.",
        vec![("world", world_number())],
        &["world"],
    )
}

fn describe_shown() -> Json {
    tool(
        "grit_describe",
        "Name every refusal code with what to do about it, every limit, every tool, the device and the build features of this server.",
        Vec::new(),
        &[],
    )
}

fn listed_rules(_: &mut Server<'_>, _: &Json) -> Result<Json, Failed> {
    Ok(map(vec![("rules", super::known_rules())]))
}

pub(super) fn reported(
    live: &mut Live<'_>,
    mut answer: Vec<(&'static str, Json)>,
) -> Result<Json, Failed> {
    if let Some(used) = live.world.pool_use()? {
        answer.push(("sparse", Json::Bool(true)));
        answer.push(("pool_use", super::pooled(used)));
    }
    Ok(map(answer))
}

pub(super) fn admitted(
    server: &Server<'_>,
    host: &Host,
    sizes: &[usize],
    what: &str,
) -> Result<u64, Failed> {
    host.limits().admits(sizes, None)?;
    let bytes = world_cost(sizes);
    server.book.memory.admits(bytes, what)?;
    host.limits()
        .admits_on(sizes, None, host.heap())
        .map_err(|why| match why {
            crate::host::Error::TooMuchMemory { bytes, heap } => Box::new(budget::Short {
                asked: bytes,
                held: server.book.memory.held(),
                allowed: heap,
                what: format!("{what}, on a device of {heap} bytes,"),
            }) as Failed,
            other => Box::new(other) as Failed,
        })?;
    Ok(bytes)
}

pub(super) fn first_pace(world: &World<'_>) -> Pace {
    let cells = world.pool().map_or_else(
        || world.size().iter().map(|&side| u64::from(side)).product(),
        |bricks| u64::from(bricks.capacity()) * bricks.cells() as u64,
    );
    Pace::first(cells)
}

pub(super) fn chosen(server: &Server<'_>, held: &Json) -> Result<Box<dyn Listed>, Failed> {
    match (held.get("rule"), held.get("law")) {
        (Some(_), None) if held.get("alternate").is_some() => Err(refused(
            Code::RuleOrLaw,
            "$.alternate",
            "alternate makes a law iterate: give it with law, not with rule".to_owned(),
        )),
        (Some(_), None) => {
            let mut known = rules_on(server.host);
            let asked = words_of(held, "rule")?;
            let at = known
                .iter()
                .position(|one| one.name() == asked)
                .ok_or_else(|| unread("rule"))?;
            Ok(known.swap_remove(at))
        }
        (None, Some(_)) => {
            let law = match held.get("alternate") {
                None => super::law::compiled(words_of(held, "law")?)?,
                Some(pair) => {
                    let pair = <[u32; 2]>::try_from(ints(pair, "alternate")?.as_slice())
                        .map_err(|_| unread("alternate"))?;
                    super::law::alternated(words_of(held, "law")?, pair)?
                }
            };
            Ok(Box::new(super::law::Lawful::new(
                law,
                crate::law::quiet::Class::Proved,
            )))
        }
        (given, _) => Err(refused(
            Code::RuleOrLaw,
            "$",
            if given.is_some() {
                "give a rule or a law, and not both".to_owned()
            } else {
                "give a rule, a name grit_world_rules lists, or a law, the JSON text of one"
                    .to_owned()
            },
        )),
    }
}

fn data_chosen(held: &Json) -> Result<Option<Box<dyn Listed>>, Failed> {
    if held.get("planes").is_none() {
        return Ok(None);
    }
    if let Some(key) = ["rule", "law", "alternate"]
        .iter()
        .find(|key| held.get(key).is_some())
    {
        return Err(refused(
            Code::RuleOrLaw,
            "$.planes",
            format!(
                "planes makes a data-only world, which runs no rule or law; give planes or {key}, not both"
            ),
        ));
    }
    let law = super::law::compiled(&page::data_law(int(held, "planes")?))?;
    Ok(Some(Box::new(super::law::Lawful::new(
        law,
        crate::law::quiet::Class::Proved,
    ))))
}

fn rule_planes(rule: &dyn Listed) -> u32 {
    rule.lawful().map_or(1, |lawful| lawful.law().channels())
}

fn pages_checked(held: &Json, planes: u32, size: [u32; 3]) -> Result<(), Failed> {
    let Some(listed) = held.get("pages").and_then(Json::list) else {
        return Ok(());
    };
    let cells = size.iter().map(|side| u64::from(*side)).product::<u64>();
    let mut seen = 0_u32;
    for (at, one) in listed.iter().enumerate() {
        let plane = int(one, "plane")?;
        let field = format!("$.pages[{at}]");
        if plane >= planes {
            return Err(limited(
                Code::Outside,
                &format!("{field}.plane"),
                format!("plane {plane} is past the world's {planes} planes"),
                counted(planes.saturating_sub(1)),
            ));
        }
        if seen & (1 << plane) != 0 {
            return Err(refused(
                Code::Malformed,
                &format!("{field}.plane"),
                format!("plane {plane} is named twice"),
            ));
        }
        seen |= 1 << plane;
        let format = page::format_of(one, &format!("{field}.format"))?;
        page::limit_checked(format, cells, &field)?;
        page::words_from(one, format, cells, &format!("{field}.data"))?;
    }
    Ok(())
}

fn pages_written(server: &mut Server<'_>, id: u32, held: &Json) -> Result<Option<Json>, Failed> {
    let Some(listed) = held.get("pages").and_then(Json::list) else {
        return Ok(None);
    };
    let size = server.world_at(id, "$.pages")?.world.size();
    let mut told = Vec::with_capacity(listed.len());
    for one in listed {
        let plane = int(one, "plane")?;
        let asked = map(vec![
            ("world", counted(id)),
            ("plane", counted(plane)),
            ("form", text("page")),
            ("from", sized([0; 3])),
            ("to", largest(size)),
            (
                "format",
                one.get("format").cloned().unwrap_or_else(|| text("words")),
            ),
            ("data", one.get("data").cloned().unwrap_or(Json::Null)),
        ]);
        let answer = written(server, &asked)?;
        let mut entry = vec![("plane", counted(plane))];
        for key in ["written", "stopped", "asked"] {
            if let Some(value) = answer.get(key) {
                entry.push((key, value.clone()));
            }
        }
        let stopped = answer.get("stopped").is_some();
        told.push(map(entry));
        if stopped {
            break;
        }
    }
    Ok(Some(Json::List(told)))
}

fn created(server: &mut Server<'_>, held: &Json) -> Result<Json, Failed> {
    let data = data_chosen(held)?;
    let rule = match data {
        Some(rule) => rule,
        None => chosen(server, held)?,
    };
    let params = ints(
        held.get("params").ok_or_else(|| unread("params"))?,
        "params",
    )?;
    if params.len() != rule.params() {
        return Err(limited(
            Code::Params,
            "$.params",
            format!(
                "{} {} reads {} parameters, and {} were given",
                if rule.lawful().is_some() {
                    "law"
                } else {
                    "rule"
                },
                rule.name(),
                rule.params(),
                params.len()
            ),
            counted(u32::try_from(rule.params()).unwrap_or(u32::MAX)),
        ));
    }
    let wide = int(held, "wide")?;
    let deep = int(held, "deep")?;
    let tall = int(held, "tall")?;
    let sparse = matches!(held.get("sparse"), Some(Json::Bool(true)));
    let rule: Box<dyn Listed> = match rule.lawful() {
        None => rule,
        Some(lawful) => {
            let law = lawful.law().clone();
            let class = super::law::background_class(&law, &params);
            if sparse && !class.proved() {
                return Err(super::law::quiet_refused(&law, &class, "$.sparse"));
            }
            Box::new(super::law::Lawful::new(law, class))
        }
    };
    let host = server.host.ok_or(crate::host::Error::NoComputeDevice)?;
    let slots = match held.get("slots") {
        None => None,
        Some(_) => Some(int(held, "slots")?),
    };
    let mut made = Made {
        rule: rule.name().to_owned(),
        params: params.clone(),
        size: [wide, deep, tall],
        sparse,
        slots,
    };
    let (grid, sizes) = shaped(host, rule.as_ref(), &made)?;
    made.size = [grid.wide, grid.deep, grid.tall];
    let absorb = match tiles_of(held, made.size)? {
        Some(tiles) => Some(Absorb::tiled(tiles)),
        None => absorb_of(held, made.size)?,
    };
    pages_checked(held, rule_planes(rule.as_ref()), made.size)?;
    let (entries, records, ring) = match absorb.and_then(|absorb| absorb.tiles()) {
        Some(tiles) => (
            Some(usize::try_from(tiles.entries(made.size))?),
            Some(survey::words_for(tiles, made.size)),
            tiles.tail().map(|_| {
                [
                    survey::tail_words_for(tiles, made.size),
                    classes::words_for(tiles, made.size),
                ]
            }),
        ),
        None => (None, None, None),
    };
    let held_words: Vec<usize> = sizes
        .iter()
        .copied()
        .chain(entries)
        .chain(records)
        .chain(ring.into_iter().flatten())
        .collect();
    let bytes = admitted(server, host, &held_words, "the world")?;
    server.fits(Work::build(sparse), bytes, "building the world")?;
    let began = server.now();
    server.slowly(Work::build(sparse));
    let world = match rule.lawful() {
        None => World::create_absorbing(host, &made.branch(), absorb)?,
        Some(lawful) => World::create_law_absorbing(
            host,
            lawful.law(),
            &made.branch(),
            super::law::stepping_of(lawful.class(), sparse),
            absorb,
        )?,
    };
    let took = server.since(began);
    server.book.rates.measure(Work::build(sparse), bytes, took);
    server.sampled(
        &Key::Build { sparse },
        Cost {
            units: bytes,
            submits: 1,
            ..Cost::none(Priced::Build)
        },
        took,
        None,
    );
    server.priced(build_cost(bytes));
    let id = server.number()?;
    let pace = first_pace(&world);
    let law = rule
        .lawful()
        .map(|lawful| std::sync::Arc::from(lawful.law().canonical()));
    let mut live = super::Live { world, rule };
    let listed = live.world.listed()?;
    let cells = u64::from(grid.wide) * u64::from(grid.deep) * u64::from(grid.tall);
    let mut answer = vec![
        ("world", counted(id)),
        ("rule", text(live.rule.name())),
        (
            "params",
            Json::List(params.iter().map(|one| counted(*one)).collect()),
        ),
        ("size", sized(live.world.size())),
        ("cells", Json::Int(i64::try_from(cells)?)),
        ("frame", counted(live.world.frame())),
        ("listed", counted(listed)),
    ];
    if let Some(lawful) = live.rule.lawful() {
        answer.extend(lawful.told());
    }
    if held.get("planes").is_some() {
        answer.push(("data", Json::Bool(true)));
        answer.push(("planes", counted(live.world.planes())));
    }
    if let Some(absorb) = absorb {
        answer.push(border_shown(absorb));
    }
    if let Some(used) = live.world.pool_use()? {
        answer.push(("sparse", Json::Bool(true)));
        answer.push(("pool_use", super::pooled(used)));
    }
    let ledger = Ledger::created(made).with_law(law).with_absorb(absorb);
    if let Some(note) = server.adopt(id, live, ledger, bytes, pace) {
        answer.push(("journal", note));
    }
    if let Some(pages) = pages_written(server, id, held)? {
        answer.push(("pages", pages));
    }
    Ok(map(answer))
}

#[must_use]
pub fn absorb_shown(absorb: Absorb) -> Json {
    sized(absorb.cells())
}

#[must_use]
pub fn tiles_shown(tiles: Tiles) -> Json {
    let mut shown = vec![
        ("side", sized(tiles.side())),
        ("wall", counted(tiles.wall())),
    ];
    if let Some(tail) = tiles.tail() {
        shown.push(("tail", counted(tail)));
    }
    map(shown)
}

#[must_use]
pub fn border_shown(absorb: Absorb) -> (&'static str, Json) {
    match absorb.tiles() {
        Some(tiles) => ("tiles", tiles_shown(tiles)),
        None => ("absorb", absorb_shown(absorb)),
    }
}

pub(super) fn tiles_of(held: &Json, size: [u32; 3]) -> Result<Option<Tiles>, Failed> {
    let Some(given) = held.get("tiles") else {
        return Ok(None);
    };
    if held.get("absorb").is_some() {
        return Err(refused(
            Code::TilesAbsorb,
            "$.absorb",
            "tiles and absorb are given together; tiles already zero a wall around every tile"
                .to_owned(),
        ));
    }
    let side = <[u32; 3]>::try_from(
        ints(
            given.get("side").ok_or_else(|| unread("tiles.side"))?,
            "tiles.side",
        )?
        .as_slice(),
    )
    .map_err(|_| unread("tiles.side"))?;
    let wall = given
        .get("wall")
        .and_then(Json::int)
        .and_then(|one| u32::try_from(one).ok())
        .ok_or_else(|| unread("tiles.wall"))?;
    if let Some(axis) = side.iter().position(|&tile| tile > TILE_MOST) {
        let world = size.get(axis).copied().unwrap_or_default();
        if world >= TILE_MOST {
            let tile = side.get(axis).copied().unwrap_or_default();
            return Err(limited(
                Code::TilesSide,
                &format!("$.tiles.side[{axis}]"),
                format!(
                    "a tile side of {tile} cells on axis {axis} is past the {TILE_MOST} cells the tiles read's hash takes"
                ),
                counted(TILE_MOST),
            ));
        }
    }
    let tail = match given.get("tail") {
        None => None,
        Some(held) => Some(
            held.int()
                .and_then(|one| u32::try_from(one).ok())
                .ok_or_else(|| unread("tiles.tail"))?,
        ),
    };
    match Tiles::fitted(side, wall, size) {
        Ok(tiles) => match tail {
            None => Ok(Some(tiles)),
            Some(slots) => tiles.with_tail(slots).map(Some).ok_or_else(|| {
                limited(
                    Code::TilesTail,
                    "$.tiles.tail",
                    format!(
                        "a tail of {slots} frames is not 1 to the {TAIL_MOST} frames a ring keeps"
                    ),
                    counted(TAIL_MOST),
                )
            }),
        },
        Err(TilesUnfit::Side { axis }) => {
            let world = size.get(axis).copied().unwrap_or_default();
            let tile = side.get(axis).copied().unwrap_or_default();
            Err(limited(
                Code::TilesSide,
                &format!("$.tiles.side[{axis}]"),
                format!(
                    "a tile side of {tile} cells on axis {axis} is not a power of two of at least {TILE_LEAST} that divides the world's side of {world} cells"
                ),
                counted(world),
            ))
        }
        Err(TilesUnfit::Wall { axis }) => {
            let least = side.iter().copied().min().unwrap_or(TILE_LEAST);
            let tile = side.get(axis).copied().unwrap_or_default();
            Err(limited(
                Code::TilesWall,
                "$.tiles.wall",
                format!(
                    "a wall of {wall} cells leaves no inside in a tile side of {tile} cells on axis {axis}, or is under 1 cell"
                ),
                counted((least / 2).saturating_sub(1)),
            ))
        }
    }
}

pub(super) fn absorb_of(held: &Json, size: [u32; 3]) -> Result<Option<Absorb>, Failed> {
    let Some(given) = held.get("absorb") else {
        return Ok(None);
    };
    let cells =
        <[u32; 3]>::try_from(ints(given, "absorb")?.as_slice()).map_err(|_| unread("absorb"))?;
    let absorb = Absorb::new(cells);
    if let Some(axis) = absorb.and_then(|absorb| absorb.too_wide(size)) {
        let side = size.get(axis).copied().unwrap_or(2);
        return Err(limited(
            Code::AbsorbWide,
            &format!("$.absorb[{axis}]"),
            format!(
                "absorbing {} cells at both ends of axis {axis} leaves no inside in its side of {side} cells",
                cells.get(axis).copied().unwrap_or_default()
            ),
            counted((side / 2).saturating_sub(1)),
        ));
    }
    Ok(absorb)
}

const CLEARING: [&str; 4] = ["from", "to", "planes", "bits"];

fn clearing(held: &Json) -> bool {
    held.get("form").and_then(Json::text) == Some("clear")
}

const PAGING: [&str; 2] = ["format", "data"];

fn paging(held: &Json) -> bool {
    held.get("form").and_then(Json::text) == Some("page")
}

fn page_form_refused(held: &Json) -> Option<Failed> {
    if let Some(key) = ["cells", "planes", "bits"]
        .iter()
        .find(|key| held.get(key).is_some())
    {
        return Some(refused(
            Code::WriteForm,
            &format!("$.{key}"),
            format!(
                "{key} does not go with form page; a page sets every cell of its box from data"
            ),
        ));
    }
    ["from", "to", "data"]
        .iter()
        .find(|key| held.get(key).is_none())
        .map(|key| {
            refused(
                Code::WriteForm,
                &format!("$.{key}"),
                format!("form page needs {key}: from and to name the box, data its cells"),
            )
        })
}

fn paged_cells(held: &Json, size: [u32; 3]) -> Result<Vec<([u32; 3], u32)>, Failed> {
    let from = corner(held, "from")?;
    let to = corner(held, "to")?;
    inside(size, from, "from", "$.from")?;
    inside(size, to, "to", "$.to")?;
    if from.iter().zip(to).any(|(one, other)| *one > other) {
        return Err(refused(
            Code::Reversed,
            "$.to",
            format!("the box from {from:?} to {to:?} has its first corner past its last"),
        ));
    }
    let format = page::format_of(held, "$.format")?;
    let cells = page::box_cells(from, to);
    page::limit_checked(format, cells, "$.to")?;
    let words = page::words_from(held, format, cells, "$.data")?;
    Ok(page::box_points(from, to).into_iter().zip(words).collect())
}

fn listed_cells(held: &Json, size: [u32; 3]) -> Result<Vec<([u32; 3], u32)>, Failed> {
    let list = held
        .get("cells")
        .and_then(Json::list)
        .ok_or_else(|| unread("cells"))?;
    let mut points = Vec::with_capacity(list.len());
    for (at, one) in list.iter().enumerate() {
        let got = ints(one, "cells")?;
        let [x, y, z, word] = <[u32; 4]>::try_from(got.as_slice()).map_err(|_| unread("cells"))?;
        inside(
            size,
            [x, y, z],
            &format!("cell {at} at"),
            &format!("$.cells[{at}]"),
        )?;
        points.push(([x, y, z], word));
    }
    Ok(points)
}

fn written(server: &mut Server<'_>, held: &Json) -> Result<Json, Failed> {
    if clearing(held) {
        return cleared(server, held);
    }
    let paged = paging(held);
    if paged {
        if let Some(why) = page_form_refused(held) {
            return Err(why);
        }
    } else {
        if let Some(key) = CLEARING
            .iter()
            .chain(&PAGING)
            .find(|key| held.get(key).is_some())
        {
            let form = if PAGING.contains(key) {
                "form page"
            } else {
                "form clear"
            };
            return Err(refused(
                Code::WriteForm,
                &format!("$.{key}"),
                format!("{key} belongs to {form}; form cells takes cells"),
            ));
        }
        if held.get("cells").is_none() {
            return Err(refused(
                Code::WriteForm,
                "$.cells",
                "form cells needs cells, each [x, y, z, word]; form clear zeroes a box".to_owned(),
            ));
        }
    }
    let number = int(held, "world")?;
    let live = server.world(held)?;
    let size = live.world.size();
    let plane = plane_of(held, &live.world)?;
    let mut points = if paged {
        paged_cells(held, size)?
    } else {
        listed_cells(held, size)?
    };
    let owed = server.owed(number)?;
    let sparse = server.world(held)?.world.pool().is_some();
    let total = points.len();
    let mut done = 0_usize;
    let mut spent = Duration::ZERO;
    let mut stopped = None;
    let mut failure: Option<Failed> = None;
    while done < total {
        if done > 0
            && let Some(stop) = server.stop()
        {
            stopped = Some(stop);
            break;
        }
        let per_cell = server
            .book
            .rates
            .estimate(Work::Write, 16)
            .max(Duration::from_nanos(1));
        let room = server.clock.left().min(AIM_WRITE);
        let fits = usize::try_from(room.as_nanos() / per_cell.as_nanos()).unwrap_or(usize::MAX);
        let probing = server.book.rates.observed(Work::Write) < budget::PADDED;
        let chunk = if sparse {
            total
        } else if probing {
            1
        } else {
            fits.clamp(1, total - done)
        };
        let piece = points.get(done..done + chunk).unwrap_or_default();
        let began = server.now();
        faults::cells(server.time(), piece.len());
        let ran = server.world(held)?.world.write_plane(plane, piece);
        let took = server.since(began);
        if let Err(why) = ran {
            failure = Some(why);
            break;
        }
        server
            .book
            .rates
            .measure(Work::write(sparse), 16 * chunk as u64, took);
        server.sampled(
            &Key::Write { sparse },
            Cost {
                units: u64::try_from(chunk).unwrap_or(u64::MAX),
                submits: 1,
                ..Cost::none(Priced::Write)
            },
            took,
            None,
        );
        spent = spent.saturating_add(took);
        done += chunk;
    }
    let written = u32::try_from(done)?;
    let journal = if done > 0 {
        points.truncate(done);
        let entry = if plane == 0 {
            Entry::Write(points)
        } else {
            Entry::WritePlane(plane, points)
        };
        server
            .journaled(number, entry, spent, write_cost(done, sparse))
            .or(owed)
    } else {
        owed
    };
    if let Some(why) = failure {
        let (mut refusal, _) = super::refused_with(why.as_ref());
        refusal.message = format!(
            "{}; {done} of the {total} cells were written before it",
            refusal.message
        );
        if super::lost_device(why.as_ref()) {
            refusal.code = Code::DeviceLost;
            return Err(Box::new(Lost(refusal)));
        }
        return Err(Box::new(refusal));
    }
    let snapshot = server.settle(number);
    let live = server.world(held)?;
    let listed = live.world.listed()?;
    let frame = live.world.frame();
    let mut answer = vec![
        ("world", counted(number)),
        ("written", counted(written)),
        ("frame", counted(frame)),
        ("listed", counted(listed)),
    ];
    if plane > 0 || current(held) {
        answer.insert(1, ("plane", counted(plane)));
    }
    if paged {
        answer.insert(1, ("form", text("page")));
    }
    if let Some(used) = live.world.pool_use()? {
        answer.push(("sparse", Json::Bool(true)));
        answer.push(("pool_use", super::pooled(used)));
    }
    if let Some(stop) = stopped {
        answer.push(("stopped", text(stop.name())));
        answer.push(("asked", counted(u32::try_from(total)?)));
        answer.push(("hint", text(stop.code().hint())));
    }
    if let Some(note) = journal.or(snapshot) {
        answer.push(("journal", note));
    }
    Ok(map(answer))
}

fn cleared_planes(held: &Json, world: &World<'_>) -> Result<u32, Failed> {
    let planes = world.planes();
    match (held.get("planes"), current(held)) {
        (Some(_), true) => Err(refused(
            Code::WriteForm,
            "$.current",
            "give planes or current true, not both".to_owned(),
        )),
        (None, true) => Ok(1 << plane_of(held, world)?),
        (None, false) => Ok(u32::try_from((1_u64 << planes) - 1).unwrap_or(u32::MAX)),
        (Some(named), false) => {
            let mut seen = 0_u32;
            for (at, &plane) in ints(named, "planes")?.iter().enumerate() {
                if plane >= planes {
                    return Err(limited(
                        Code::Outside,
                        &format!("$.planes[{at}]"),
                        format!("plane {plane} is past the world's {planes} planes"),
                        counted(planes.saturating_sub(1)),
                    ));
                }
                if seen & (1 << plane) != 0 {
                    return Err(refused(
                        Code::Malformed,
                        &format!("$.planes[{at}]"),
                        format!("plane {plane} is named twice"),
                    ));
                }
                seen |= 1 << plane;
            }
            Ok(seen)
        }
    }
}

fn bit_list(mask: u32) -> Json {
    Json::List(
        (0..BITS)
            .filter(|bit| mask & (1 << bit) != 0)
            .map(counted)
            .collect(),
    )
}

fn cleared(server: &mut Server<'_>, held: &Json) -> Result<Json, Failed> {
    let number = int(held, "world")?;
    if held.get("cells").is_some() {
        return Err(refused(
            Code::WriteForm,
            "$.cells",
            "form clear zeroes a box and takes no cells; give from and to".to_owned(),
        ));
    }
    if let Some(key) = PAGING.iter().find(|key| held.get(key).is_some()) {
        return Err(refused(
            Code::WriteForm,
            &format!("$.{key}"),
            format!("{key} belongs to form page; form clear zeroes a box"),
        ));
    }
    if let Some(key) = ["from", "to"].iter().find(|key| held.get(key).is_none()) {
        return Err(refused(
            Code::WriteForm,
            &format!("$.{key}"),
            format!("form clear needs {key}, a corner of the box it zeroes"),
        ));
    }
    let from = corner(held, "from")?;
    let to = corner(held, "to")?;
    let live = server.world(held)?;
    let size = live.world.size();
    inside(size, from, "from", "$.from")?;
    inside(size, to, "to", "$.to")?;
    if int(held, "plane")? != 0 {
        return Err(refused(
            Code::WriteForm,
            "$.plane",
            "form clear takes planes, a list, or current true".to_owned(),
        ));
    }
    let planes = cleared_planes(held, &live.world)?;
    let bits = asked_bits(held)?
        .iter()
        .fold(0_u32, |mask, bit| mask | (1 << bit));
    let owed = server.owed(number)?;
    let began = server.now();
    let done = server.world(held)?.world.clear(from, to, planes, bits);
    let spent = server.since(began);
    let done = match done {
        Ok(done) => done,
        Err(why) => {
            let (refusal, _) = super::refused_with(why.as_ref());
            if super::lost_device(why.as_ref()) {
                let mut refusal = refusal;
                refusal.code = Code::DeviceLost;
                return Err(Box::new(Lost(refusal)));
            }
            return Err(Box::new(refusal));
        }
    };
    let window = Box3::spanning(from, to, size);
    let entry = Entry::Clear {
        from,
        to,
        planes,
        bits,
    };
    let journal = server
        .journaled(number, entry, spent, clear_cost(window.cells()))
        .or(owed);
    let snapshot = server.settle(number);
    let mut answer = vec![
        ("world", counted(number)),
        ("form", text("clear")),
        ("from", sized(from)),
        ("to", sized(to)),
        ("planes", bit_list(planes)),
        ("bits", bit_list(bits)),
        (
            "cleared",
            Json::Int(i64::try_from(done.words).unwrap_or(i64::MAX)),
        ),
    ];
    let live = server.world(held)?;
    if let Some(used) = live.world.pool_use()? {
        answer.push(("sparse", Json::Bool(true)));
        answer.push(("pool_use", super::pooled(used)));
    }
    if let Some(note) = journal.or(snapshot) {
        answer.push(("journal", note));
    }
    Ok(map(answer))
}

#[must_use]
pub fn clear_cost(cells: u64) -> Cost {
    Cost {
        units: cells,
        submits: 1,
        ..Cost::none(Priced::Write)
    }
}

const AIM_WRITE: Duration = Duration::from_millis(budget::SUBMIT_MOST_MS / 2);

#[must_use]
pub const fn build_cost(bytes: u64) -> Cost {
    Cost {
        units: bytes,
        submits: 1,
        ..Cost::none(Priced::Build)
    }
}

#[must_use]
pub fn write_cost(cells: usize, sparse: bool) -> Cost {
    let chunks = if sparse {
        cells.min(1)
    } else {
        cells.div_ceil(journal::WRITE_CHUNK)
    };
    Cost {
        units: u64::try_from(cells).unwrap_or(u64::MAX),
        submits: u32::try_from(chunks).unwrap_or(u32::MAX),
        ..Cost::none(Priced::Write)
    }
}

#[must_use]
pub fn frame_cells(size: [u32; 3], bricks: Option<(u32, usize)>) -> u64 {
    match bricks {
        Some((held, per)) => u64::from(held).saturating_mul(u64::try_from(per).unwrap_or(u64::MAX)),
        None => size
            .iter()
            .fold(1_u64, |all, side| all.saturating_mul(u64::from(*side))),
    }
}

#[must_use]
pub fn world_frame_cells(world: &World<'_>) -> u64 {
    let bricks = world
        .pool()
        .zip(world.bricks_seen())
        .map(|(pool, held)| (held, pool.cells()));
    let cells = frame_cells(world.size(), bricks);
    cells
        .saturating_add(absorb_cells(world.size(), world.absorb(), bricks))
        .saturating_add(tail_records(world.size(), world.absorb()))
}

/// The records a frame writes into the ring of a world whose tiles keep a
/// tail, the tiles times 32, which its price adds as words written; 0 for
/// any other world.
#[must_use]
pub fn tail_records(size: [u32; 3], absorb: Option<Absorb>) -> u64 {
    absorb
        .and_then(|absorb| absorb.tiles())
        .filter(|tiles| tiles.tail().is_some())
        .map_or(0, |tiles| tiles.entries(size))
}

#[must_use]
pub fn absorb_cells(size: [u32; 3], absorb: Option<Absorb>, bricks: Option<(u32, usize)>) -> u64 {
    match (absorb, bricks) {
        (None, _) => 0,
        (Some(_), Some(_)) => frame_cells(size, bricks),
        (Some(absorb), None) => absorb.shell(size),
    }
}

#[must_use]
pub fn by_fallback(world: &World<'_>) -> bool {
    world.pool().is_some() && world.bricks_seen().is_none()
}

pub(super) fn frame_key(live: &super::Live<'_>) -> Key {
    let sparse = live.world.pool().is_some();
    match live.rule.lawful() {
        Some(lawful) => Key::law(lawful.law().canonical(), sparse),
        None => Key::rule(live.rule.name(), sparse),
    }
}

struct Sound {
    needed: bool,
    total: Option<Duration>,
}

impl Sound {
    fn of(host: Option<&Host>, needed: bool) -> Self {
        Self {
            needed: needed && host.is_some_and(crate::calibrate::times),
            total: Some(Duration::ZERO),
        }
    }

    fn after(&mut self, world: &World<'_>, frames: u32) {
        let measured = crate::calibrate::scripted_sound()
            .unwrap_or_else(|| world.on_device().map(|frame| frame * frames));
        self.total = self.total.zip(measured).map(|(all, one)| all + one);
    }

    const fn taken(&self) -> Option<Duration> {
        if self.needed { self.total } else { None }
    }
}

#[must_use]
pub const fn frames_cost(cells: u64, frames: u32) -> Cost {
    Cost {
        kind: Priced::Frame,
        units: cells.saturating_mul(frames as u64),
        frames,
        submits: frames.div_ceil(BATCH_MOST),
    }
}

#[cfg(feature = "faults")]
pub(super) fn wedged_after(server: &Server<'_>, batch: u32) -> bool {
    let armed = server
        .book
        .faults
        .lock()
        .map(|mut faults| {
            if faults.wedge_after_batch == Some(batch) {
                faults.wedge_after_batch = None;
                true
            } else {
                false
            }
        })
        .unwrap_or(false);
    if armed && let Some(host) = server.host {
        host.wedge();
    }
    armed
}

#[cfg(not(feature = "faults"))]
pub(super) const fn wedged_after(_: &Server<'_>, _: u32) -> bool {
    false
}

#[cfg(feature = "faults")]
fn forgotten(server: &mut Server<'_>, held: &Json) -> Result<(), Failed> {
    let armed = server
        .book
        .faults
        .lock()
        .map(|mut faults| std::mem::take(&mut faults.forget_bricks))
        .unwrap_or(false);
    if armed {
        server.world(held)?.world.forget_bricks();
    }
    Ok(())
}

#[cfg(not(feature = "faults"))]
const fn forgotten(_: &mut Server<'_>, _: &Json) -> Result<(), Failed> {
    Ok(())
}

fn stepped(server: &mut Server<'_>, held: &Json) -> Result<Json, Failed> {
    let number = int(held, "world")?;
    let frames = int(held, "frames")?;
    page::lawful_checked(&server.world(held)?.world, number, "$.world")?;
    let driving = driven_asked(server, held, frames)?;
    forgotten(server, held)?;
    let cells = world_frame_cells(&server.world(held)?.world);
    let sparse = server.world(held)?.world.pool().is_some();
    let (key, fallback) = {
        let live = server.world(held)?;
        (frame_key(live), by_fallback(&live.world))
    };
    let mut sound = Sound::of(server.host, server.knows(&key));
    let mut ran = Duration::ZERO;
    let owed = server.owed(number)?;
    let mut pace = server
        .book
        .held
        .get(&number)
        .map(|held| held.pace)
        .ok_or("the world has no journal")?;
    let mut done = 0_u32;
    let mut pending = 0_u32;
    let mut spent = Duration::ZERO;
    let mut stopped = None;
    let mut failure: Option<Failed> = None;
    let mut journal = owed;
    let mut batch = 0_u32;
    while done < frames {
        if let Some(stop) = server.stop() {
            stopped = Some(stop);
            break;
        }
        let step = if driving.is_some() {
            1
        } else if batch == 0 {
            pace.opening(frames - done, server.clock.left())
        } else {
            pace.batch(frames - done, server.clock.left())
        };
        if step == 0 {
            stopped = Some(Stop::Budget);
            break;
        }
        if let Err(why) = faults::batch() {
            failure = Some(why);
            break;
        }
        if let Some(one) = &driving {
            if pending > 0 {
                journal = server
                    .journaled(
                        number,
                        Entry::Step(pending),
                        spent,
                        frames_cost(cells, pending),
                    )
                    .or(journal);
                pending = 0;
                spent = Duration::ZERO;
            }
            match drive_once(server, held, (number, one, done), sparse) {
                Ok(note) => journal = note.or(journal),
                Err(why) => {
                    failure = Some(why);
                    break;
                }
            }
        }
        let began = server.now();
        faults::stall(server.time(), step);
        let stepped = server.world(held)?.world.step(step);
        let took = server.since(began);
        if let Err(why) = stepped {
            failure = Some(why);
            break;
        }
        sound.after(&server.world(held)?.world, step);
        ran = ran.saturating_add(took);
        if wedged_after(server, batch) {
            failure = Some(Box::new(crate::host::Error::Wedged { after: took }));
            break;
        }
        pace.ran(step, took);
        let stats = &mut server.book.stats;
        stats
            .batches
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if took > stats.longest {
            stats.longest = took;
            stats.longest_frames = step;
        }
        spent = spent.saturating_add(took);
        done += step;
        pending += step;
        batch += 1;
        if done < frames && server.overdue(number, spent) {
            if server.far_overdue(number, spent) {
                server.wait_write();
            }
            let fits =
                server.clock.left() >= server.snapping(number) && !server.snap_waiting(number);
            if !fits && !server.far_overdue(number, spent) {
                continue;
            }
            journal = server
                .journaled(
                    number,
                    Entry::Step(pending),
                    spent,
                    frames_cost(cells, pending),
                )
                .or(journal);
            pending = 0;
            spent = Duration::ZERO;
            if !fits {
                stopped = Some(Stop::Budget);
                break;
            }
            match server.snap_now(number) {
                Ok(note) => journal = note.or(journal),
                Err(why) => {
                    if super::lost_device(why.as_ref()) {
                        failure = Some(why);
                        break;
                    }
                    journal = Some(text(&format!(
                        "the snapshot could not be taken: {}",
                        super::refused_with(why.as_ref()).0.message
                    )));
                }
            }
        }
    }
    if let Some(held) = server.book.held.get_mut(&number) {
        held.pace = pace;
    }
    if done > 0 && failure.is_none() && !fallback {
        server.sampled(
            &key,
            Cost {
                units: cells.saturating_mul(u64::from(done)),
                frames: done,
                submits: batch,
                ..Cost::none(Priced::Frame)
            },
            ran,
            sound.taken(),
        );
    }
    if pending > 0 {
        journal = server
            .journaled(
                number,
                Entry::Step(pending),
                spent,
                frames_cost(cells, pending),
            )
            .or(journal);
    }
    let frame = server
        .book
        .held
        .get(&number)
        .map_or(0, |held| held.ledger.frame);
    if let Some(why) = failure {
        let (mut refusal, _) = super::refused_with(why.as_ref());
        refusal.message = format!(
            "{}; {done} of the {frames} frames ran before it, and the world is at frame {frame}",
            refusal.message
        );
        if super::lost_device(why.as_ref()) {
            refusal.code = Code::DeviceLost;
            return Err(Box::new(Lost(refusal)));
        }
        return Err(Box::new(refusal));
    }
    let snapshot = server.settle(number);
    let live = server.world(held)?;
    let tally = live.world.exact_tally()?;
    let listed = live.world.listed()?;
    let mut answer = vec![
        ("world", counted(number)),
        ("frames", counted(frames)),
        ("frame", counted(live.world.frame())),
        (
            "tally",
            Json::List(tally.iter().map(|one| exactly(*one)).collect()),
        ),
        ("listed", counted(listed)),
    ];
    if let Some(lawful) = live.rule.lawful() {
        answer.push(("tallied", text(lawful.tallied())));
        if let Some(alternating) = live.world.current() {
            answer.push(("current", counted(alternating)));
        }
    }
    if let Some(used) = live.world.pool_use()? {
        answer.push(("sparse", Json::Bool(true)));
        answer.push(("pool_use", super::pooled(used)));
    }
    if let Some(stop) = stopped {
        answer.push(("stopped", text(stop.name())));
        answer.push(("ran", counted(done)));
        answer.push(("hint", text(stop.code().hint())));
    }
    if let Some(one) = &driving {
        answer.push(("driven", driven_shown(one, done)));
    }
    if let Some(note) = journal.or(snapshot) {
        answer.push(("journal", note));
    }
    Ok(map(answer))
}

fn driven_asked(
    server: &mut Server<'_>,
    held: &Json,
    frames: u32,
) -> Result<Option<Driven>, Failed> {
    if held.get("driven").is_none() {
        return Ok(None);
    }
    let live = server.world(held)?;
    let Some(mut one) = driven::driven_of(held, "$", live.world.size(), frames)? else {
        return Ok(None);
    };
    let law = live.rule.lawful().map(super::law::Lawful::law);
    let side = one.side.unwrap_or_else(|| {
        if law.is_some_and(|known| known.alternate().is_some()) {
            Side::Current
        } else {
            Side::Plane(0)
        }
    });
    driven::side_checked(side, law, live.world.planes(), "$.driven")?;
    one.side = Some(side);
    Ok(Some(one))
}

fn drive_once(
    server: &mut Server<'_>,
    held: &Json,
    (number, one, at): (u32, &Driven, u32),
    sparse: bool,
) -> Result<Option<Json>, Failed> {
    let plane = match one.side {
        Some(Side::Plane(plane)) => plane,
        _ => server.world(held)?.world.current().unwrap_or_default(),
    };
    let points = one.points(at as usize, [0, 0, 0]);
    let count = points.len();
    let began = server.now();
    server.world(held)?.world.write_plane(plane, &points)?;
    let took = server.since(began);
    let entry = if plane == 0 {
        Entry::Write(points)
    } else {
        Entry::WritePlane(plane, points)
    };
    Ok(server.journaled(number, entry, took, write_cost(count, sparse)))
}

fn driven_shown(one: &Driven, done: u32) -> Json {
    let mut shown = vec![(
        "cells",
        Json::Int(i64::try_from(one.cells.len()).unwrap_or(i64::MAX)),
    )];
    match one.side {
        Some(Side::Plane(plane)) => shown.push(("plane", counted(plane))),
        _ => shown.push(("current", Json::Bool(true))),
    }
    shown.push((
        "words",
        Json::Int(
            i64::try_from((one.cells.len() as u64).saturating_mul(u64::from(done)))
                .unwrap_or(i64::MAX),
        ),
    ));
    shown.push(("means", text(driven::DRIVEN_STEP)));
    map(shown)
}

#[derive(Debug)]
pub struct Lost(pub Refusal);

impl std::fmt::Display for Lost {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(out, "{}", self.0.message)
    }
}

impl std::error::Error for Lost {}

#[must_use]
pub fn exactly(value: u128) -> Json {
    i64::try_from(value).map_or_else(|_| text(&value.to_string()), Json::Int)
}

fn read(server: &mut Server<'_>, held: &Json) -> Result<Json, Failed> {
    let form = words_of(held, "form")?;
    let absorbed = form == "absorbed";
    let tiled = form == "tiles";
    let tailed = form == "tail";
    let classed = form == "classes";
    for key in ["want", "exclude_counts"] {
        if !classed && held.get(key).is_some() {
            return Err(refused(
                Code::ReadForm,
                &format!("$.{key}"),
                format!("{key} is for form classes"),
            ));
        }
    }
    if !absorbed && !tiled && !tailed && !classed {
        for key in ["from", "to"] {
            if held.get(key).is_none() {
                return Err(refused(
                    Code::Malformed,
                    &format!("$.{key}"),
                    format!("{key} is missing"),
                ));
            }
        }
        if held.get("cursor").is_some() {
            return Err(refused(
                Code::ReadForm,
                "$.cursor",
                "cursor is for form absorbed, tiles, tail or classes".to_owned(),
            ));
        }
    }
    let number = int(held, "world")?;
    let live = server.world(held)?;
    let now = live.world.frame();
    if absorbed {
        return absorbed_read(live, held, number, now);
    }
    if tiled {
        return tiles_read(live, held, number, now);
    }
    if tailed {
        return tail_read(live, held, number, now);
    }
    if classed {
        return classes_read(live, held, number, now);
    }
    let size = live.world.size();
    let from = corner(held, "from")?;
    let to = corner(held, "to")?;
    inside(size, from, "from", "$.from")?;
    inside(size, to, "to", "$.to")?;
    if from.iter().zip(to).any(|(one, other)| *one > other) {
        return Err(refused(
            Code::Reversed,
            "$.to",
            format!("the box from {from:?} to {to:?} has its first corner past its last"),
        ));
    }
    let form = words_of(held, "form")?;
    if form == "tally" || held.get("bits").is_some() {
        return tallied(live, held, number, now, (from, to), form);
    }
    if form == "page" || held.get("format").is_some() {
        return paged_read(live, held, number, now, (from, to), form);
    }
    if form != "dense" || held.get("since").is_some() || marking(held) {
        return scanned(live, held, number, now, (from, to), form);
    }
    let cells: u64 = from
        .iter()
        .zip(to)
        .map(|(one, other)| u64::from(other - one) + 1)
        .product();
    if cells > READ_MOST {
        return Err(limited(
            Code::TooMany,
            "$.to",
            format!("the box names {cells} cells, more than the {READ_MOST} one call carries"),
            Json::Int(i64::try_from(READ_MOST)?),
        ));
    }
    let mut points = Vec::new();
    for z in from[2]..=to[2] {
        for y in from[1]..=to[1] {
            for x in from[0]..=to[0] {
                points.push([x, y, z]);
            }
        }
    }
    let plane = plane_of(held, &live.world)?;
    let mut words = Vec::new();
    let mut kinds = BTreeMap::new();
    for word in live.world.cells_at_plane(&points, plane)? {
        *kinds.entry(live.rule.kind(word)).or_insert(0_u32) += 1;
        words.push(counted(word));
    }
    let mut answer = vec![
        ("world", counted(number)),
        ("frame", counted(now)),
        ("from", sized(from)),
        ("to", sized(to)),
        ("cells", Json::List(words)),
        (
            "kinds",
            Json::List(
                kinds
                    .into_iter()
                    .map(|(kind, many)| {
                        map(vec![("kind", counted(kind)), ("cells", counted(many))])
                    })
                    .collect(),
            ),
        ),
    ];
    if current(held) {
        answer.insert(2, ("plane", counted(plane)));
    }
    Ok(map(answer))
}

fn absorbed_read(live: &mut Live<'_>, held: &Json, number: u32, now: u32) -> Result<Json, Failed> {
    for key in ["from", "to", "current", "since", "mark", "bits", "format"] {
        if held.get(key).is_some() {
            return Err(refused(
                Code::ReadForm,
                &format!("$.{key}"),
                format!("{key} is not for form absorbed, which reads every tile of the world"),
            ));
        }
    }
    let Some(tiles) = live.world.tiles() else {
        return Err(refused(
            Code::ReadForm,
            "$.form",
            "form absorbed reads the entries of a world made with tiles, and this world has none"
                .to_owned(),
        ));
    };
    let size = live.world.size();
    let entries = live.world.absorbed_words();
    let cursor = match held.get("cursor") {
        Some(_) => int(held, "cursor")? as usize,
        None => 0,
    };
    if cursor > entries {
        return Err(limited(
            Code::Outside,
            "$.cursor",
            format!("entry {cursor} is past the {entries} entries of this world"),
            number_of(entries),
        ));
    }
    let mut set = 0_u64;
    let mut listed = Vec::new();
    let mut bytes = 0_usize;
    let mut next = None;
    let mut at = 0_usize;
    while at < entries {
        let words = live.world.absorbed_from(at, ABSORBED_CHUNK)?;
        if words.is_empty() {
            break;
        }
        for (offset, &frame) in words.iter().enumerate() {
            if frame == crate::border::NEVER {
                continue;
            }
            set += 1;
            let entry = at + offset;
            if entry < cursor || next.is_some() {
                continue;
            }
            let bits = BITS as usize;
            let shown = Json::List(vec![
                number_of(entry / bits),
                number_of(entry % bits),
                counted(frame),
            ]);
            let length = crate::wire::written(&shown).len() + 1;
            if listed.len() == ABSORBED_MOST || bytes + length > ABSORBED_BYTES {
                next = Some(entry);
                continue;
            }
            bytes += length;
            listed.push(shown);
        }
        at += words.len();
    }
    let mut answer = vec![
        ("world", counted(number)),
        ("frame", counted(now)),
        ("form", text("absorbed")),
        ("tiles", tiles_answered(tiles, size)?),
        ("set", Json::Int(i64::try_from(set)?)),
        ("cursor", number_of(cursor)),
        ("entries", Json::List(listed)),
    ];
    if let Some(next) = next {
        answer.push(("next", number_of(next)));
    }
    Ok(map(answer))
}

fn tiles_read(live: &mut Live<'_>, held: &Json, number: u32, now: u32) -> Result<Json, Failed> {
    for key in ["from", "to", "since", "mark", "bits", "format"] {
        if held.get(key).is_some() {
            return Err(refused(
                Code::ReadForm,
                &format!("$.{key}"),
                format!("{key} is not for form tiles, which reads every tile of the world"),
            ));
        }
    }
    let Some(tiles) = live.world.tiles() else {
        return Err(refused(
            Code::ReadForm,
            "$.form",
            "form tiles reads a world made with tiles, and this world has none".to_owned(),
        ));
    };
    let plane = if held.get("plane").is_some() || current(held) {
        plane_of(held, &live.world)?
    } else {
        live.world.current().unwrap_or(0)
    };
    let size = live.world.size();
    let count = tiles.count(size);
    let entries = usize::try_from(tiles.entries(size))?;
    let cursor = match held.get("cursor") {
        Some(_) => int(held, "cursor")? as usize,
        None => 0,
    };
    if cursor > entries {
        return Err(limited(
            Code::Outside,
            "$.cursor",
            format!("entry {cursor} is past the {entries} entries of this world"),
            number_of(entries),
        ));
    }
    let window = u64::from(live.world.survey_window().max(1));
    let bits = BITS as usize;
    let mut listed_count = 0_u64;
    let mut listed = Vec::new();
    let mut bytes = 0_usize;
    let mut next = None;
    let mut first = 0_u64;
    while first < count {
        let many = window.min(count - first);
        let records = live
            .world
            .tile_survey(plane, u32::try_from(first)?, u32::try_from(many)?)?;
        let base = usize::try_from(first)? * bits;
        for (offset, record) in records.iter().enumerate() {
            if record.count == 0 {
                continue;
            }
            listed_count += 1;
            let entry = base + offset;
            if entry < cursor || next.is_some() {
                continue;
            }
            let shown = tile_entry(entry, record);
            let length = crate::wire::written(&shown).len() + 1;
            if listed.len() == ABSORBED_MOST || bytes + length > ABSORBED_BYTES {
                next = Some(entry);
                continue;
            }
            bytes += length;
            listed.push(shown);
        }
        first += many;
    }
    let mut answer = vec![
        ("world", counted(number)),
        ("frame", counted(now)),
        ("form", text("tiles")),
        ("plane", counted(plane)),
        ("tiles", tiles_answered(tiles, size)?),
        ("listed", Json::Int(i64::try_from(listed_count)?)),
        ("cursor", number_of(cursor)),
        ("entries", Json::List(listed)),
    ];
    if let Some(next) = next {
        answer.push(("next", number_of(next)));
    }
    Ok(map(answer))
}

fn tail_read(live: &mut Live<'_>, held: &Json, number: u32, now: u32) -> Result<Json, Failed> {
    for key in [
        "from", "to", "since", "mark", "bits", "format", "plane", "current",
    ] {
        if held.get(key).is_some() {
            return Err(refused(
                Code::ReadForm,
                &format!("$.{key}"),
                format!(
                    "{key} is not for form tail, which reads the ring of every tile of the world on the plane current at each frame"
                ),
            ));
        }
    }
    let Some(tiles) = live.world.tiles() else {
        return Err(refused(
            Code::ReadForm,
            "$.form",
            "form tail reads a world made with tiles, and this world has none".to_owned(),
        ));
    };
    let Some(slots) = tiles.tail() else {
        return Err(refused(
            Code::ReadForm,
            "$.form",
            "form tail reads a world whose tiles keep a tail, and this world's tiles keep none"
                .to_owned(),
        ));
    };
    let size = live.world.size();
    let count = tiles.count(size);
    let entries = usize::try_from(tiles.entries(size))?;
    let cursor = match held.get("cursor") {
        Some(_) => int(held, "cursor")? as usize,
        None => 0,
    };
    if cursor > entries {
        return Err(limited(
            Code::Outside,
            "$.cursor",
            format!("entry {cursor} is past the {entries} entries of this world"),
            number_of(entries),
        ));
    }
    let window = u64::from(survey::WINDOW_TILES);
    let bits = BITS as usize;
    let mut frames = Vec::new();
    let mut listed_count = 0_u64;
    let mut listed = Vec::new();
    let mut bytes = 0_usize;
    let mut next = None;
    let mut first = 0_u64;
    while first < count {
        let many = window.min(count - first);
        let recorded = live
            .world
            .tail_records(u32::try_from(first)?, u32::try_from(many)?)?;
        if first == 0 {
            frames = recorded.iter().map(|one| counted(one.frame)).collect();
        }
        let base = usize::try_from(first)? * bits;
        for offset in 0..usize::try_from(many)? * bits {
            let set = recorded.iter().any(|one| {
                one.records
                    .get(offset)
                    .is_some_and(|record| record.count != 0)
            });
            if !set {
                continue;
            }
            listed_count += 1;
            let entry = base + offset;
            if entry < cursor || next.is_some() {
                continue;
            }
            let shown = tail_entry(entry, offset, &recorded);
            let length = crate::wire::written(&shown).len() + 1;
            if listed.len() == ABSORBED_MOST || bytes + length > ABSORBED_BYTES {
                next = Some(entry);
                continue;
            }
            bytes += length;
            listed.push(shown);
        }
        first += many;
    }
    let mut answer = vec![
        ("world", counted(number)),
        ("frame", counted(now)),
        ("form", text("tail")),
        ("tail", counted(slots)),
        ("frames", Json::List(frames)),
        ("tiles", tiles_answered(tiles, size)?),
        ("listed", Json::Int(i64::try_from(listed_count)?)),
        ("cursor", number_of(cursor)),
        ("entries", Json::List(listed)),
    ];
    if let Some(next) = next {
        answer.push(("next", number_of(next)));
    }
    Ok(map(answer))
}

/// The classes `want` names, in the order given; refused as `classes_want`
/// when it is missing, not a list, empty, or names an unknown class.
fn wanted_classes(held: &Json) -> Result<Vec<Class>, Failed> {
    let names = CLASS_NAMES.join(", ");
    let Some(list) = held.get("want").and_then(Json::list) else {
        return Err(refused(
            Code::ClassesWant,
            "$.want",
            format!("form classes needs want, a non-empty list of class names from {names}"),
        ));
    };
    if list.is_empty() {
        return Err(refused(
            Code::ClassesWant,
            "$.want",
            format!("want is empty; name at least one class from {names}"),
        ));
    }
    let mut want = Vec::with_capacity(list.len());
    for (at, one) in list.iter().enumerate() {
        let class = one.text().and_then(Class::named).ok_or_else(|| {
            refused(
                Code::ClassesWant,
                &format!("$.want[{at}]"),
                format!(
                    "{} is not a class; the classes are {names}",
                    crate::wire::written(one)
                ),
            )
        })?;
        want.push(class);
    }
    Ok(want)
}

fn excluded_counts(held: &Json) -> Result<Vec<u32>, Failed> {
    let Some(given) = held.get("exclude_counts") else {
        return Ok(Vec::new());
    };
    let most = classes::EXCLUDE_MOST as usize;
    let Some(list) = given.list() else {
        return Err(refused(
            Code::ClassesExclude,
            "$.exclude_counts",
            format!(
                "exclude_counts is {}, where it takes a list of 1 to {most} whole numbers",
                crate::wire::written(given)
            ),
        ));
    };
    if list.is_empty() {
        return Err(refused(
            Code::ClassesExclude,
            "$.exclude_counts",
            format!("exclude_counts is empty; give 1 to {most} counts or leave it out"),
        ));
    }
    if list.len() > most {
        return Err(limited(
            Code::ClassesExclude,
            "$.exclude_counts",
            format!(
                "exclude_counts holds {} numbers, more than the {most} one read takes",
                list.len()
            ),
            number_of(most),
        ));
    }
    let mut counts = Vec::with_capacity(list.len());
    for (at, one) in list.iter().enumerate() {
        let field = format!("$.exclude_counts[{at}]");
        let count = one
            .int()
            .and_then(|value| u32::try_from(value).ok())
            .ok_or_else(|| {
                refused(
                    Code::ClassesExclude,
                    &field,
                    format!(
                        "{} is not a whole number from 0 to {}",
                        crate::wire::written(one),
                        u32::MAX
                    ),
                )
            })?;
        if counts.contains(&count) {
            return Err(refused(
                Code::ClassesExclude,
                &field,
                format!("count {count} is named twice"),
            ));
        }
        counts.push(count);
    }
    Ok(counts)
}

const CLASS_NAMES: [&str; 6] = [
    Class::Dead.name(),
    Class::Still.name(),
    Class::Periodic.name(),
    Class::Moving.name(),
    Class::Wall.name(),
    Class::Other.name(),
];

fn classes_read(live: &mut Live<'_>, held: &Json, number: u32, now: u32) -> Result<Json, Failed> {
    for key in [
        "from", "to", "since", "mark", "bits", "format", "plane", "current",
    ] {
        if held.get(key).is_some() {
            return Err(refused(
                Code::ReadForm,
                &format!("$.{key}"),
                format!(
                    "{key} is not for form classes, which classifies every tile of the world from its ring"
                ),
            ));
        }
    }
    let Some(tiles) = live.world.tiles() else {
        return Err(refused(
            Code::ReadForm,
            "$.form",
            "form classes reads a world made with tiles, and this world has none".to_owned(),
        ));
    };
    let Some(slots) = tiles.tail() else {
        return Err(refused(
            Code::ReadForm,
            "$.form",
            "form classes reads a world whose tiles keep a tail, and this world's tiles keep none"
                .to_owned(),
        ));
    };
    let want = wanted_classes(held)?;
    let exclude = excluded_counts(held)?;
    let size = live.world.size();
    let entries = usize::try_from(tiles.entries(size))?;
    let cursor = match held.get("cursor") {
        Some(_) => int(held, "cursor")? as usize,
        None => 0,
    };
    if cursor > entries {
        return Err(limited(
            Code::Outside,
            "$.cursor",
            format!("entry {cursor} is past the {entries} entries of this world"),
            number_of(entries),
        ));
    }
    let Classified {
        totals,
        found,
        excluded,
        hits,
    } = live.world.tile_classes(&want, &exclude, cursor as u64)?;
    let page = ABSORBED_MOST.min(classes::HITS_MOST as usize - 1);
    let mut listed = Vec::new();
    let mut bytes = 0_usize;
    let mut next = None;
    for hit in &hits {
        let shown = class_entry(hit)?;
        let length = crate::wire::written(&shown).len() + 1;
        if listed.len() == page || bytes + length > ABSORBED_BYTES {
            next = Some(usize::try_from(hit.entry)?);
            break;
        }
        bytes += length;
        listed.push(shown);
    }
    if next.is_none()
        && found > hits.len() as u64
        && let Some(last) = hits.last()
    {
        next = Some(usize::try_from(last.entry)? + 1);
    }
    let mut wanted_total = 0_u64;
    let mut named = Vec::new();
    let mut counts = Vec::new();
    for (class, total) in Class::ALL.into_iter().zip(totals) {
        counts.push((class.name(), Json::Int(i64::try_from(total)?)));
        if want.contains(&class) {
            wanted_total += total;
        }
    }
    for class in &want {
        named.push(text(class.name()));
    }
    let mut answer = vec![
        ("world", counted(number)),
        ("frame", counted(now)),
        ("form", text("classes")),
        ("tail", counted(slots)),
        ("want", Json::List(named)),
        ("tiles", tiles_answered(tiles, size)?),
        ("totals", map(counts)),
        (
            "listed",
            Json::Int(i64::try_from(wanted_total.saturating_sub(excluded))?),
        ),
        ("excluded", Json::Int(i64::try_from(excluded)?)),
        ("cursor", number_of(cursor)),
        ("entries", Json::List(listed)),
    ];
    if let Some(next) = next {
        answer.push(("next", number_of(next)));
    }
    Ok(map(answer))
}

fn class_entry(hit: &Hit) -> Result<Json, Failed> {
    let bits = u64::from(BITS);
    Ok(Json::List(vec![
        Json::Int(i64::try_from(hit.entry / bits)?),
        Json::Int(i64::try_from(hit.entry % bits)?),
        text(hit.class.name()),
        counted(hit.period),
        Json::List(
            hit.moved
                .iter()
                .map(|&one| Json::Int(i64::from(one)))
                .collect(),
        ),
        counted(hit.count),
    ]))
}

fn tail_entry(entry: usize, offset: usize, recorded: &[Recorded]) -> Json {
    let bits = BITS as usize;
    let frames = recorded
        .iter()
        .filter_map(|one| {
            let record = one.records.get(offset)?;
            Some(Json::List(vec![
                counted(one.frame),
                counted(record.count),
                sized(record.least),
                sized(record.most),
                counted(record.hash),
            ]))
        })
        .collect();
    Json::List(vec![
        number_of(entry / bits),
        number_of(entry % bits),
        Json::List(frames),
    ])
}

fn tile_entry(entry: usize, record: &Surveyed) -> Json {
    let bits = BITS as usize;
    Json::List(vec![
        number_of(entry / bits),
        number_of(entry % bits),
        counted(record.count),
        sized(record.least),
        sized(record.most),
        counted(record.hash),
    ])
}

fn tiles_answered(tiles: Tiles, size: [u32; 3]) -> Result<Json, Failed> {
    Ok(map(vec![
        ("side", sized(tiles.side())),
        ("wall", counted(tiles.wall())),
        ("lattice", sized(tiles.lattice(size))),
        ("count", Json::Int(i64::try_from(tiles.count(size))?)),
    ]))
}

const ABSORBED_CHUNK: usize = 1 << 20;

/// The most bytes the listed entries of one absorbed read may take as text.
/// An answer carries its result twice, as text and as structured content,
/// and the rest of the answer takes less than the 64 KiB kept back here, so
/// an answer whose entries fit this stays under the answer limit.
pub const ABSORBED_BYTES: usize = (ANSWER_MOST - (1 << 16)) / 2;

fn number_of(held: usize) -> Json {
    i64::try_from(held).map_or(Json::Null, Json::Int)
}

fn paged_read(
    live: &mut Live<'_>,
    held: &Json,
    world: u32,
    now: u32,
    (from, to): ([u32; 3], [u32; 3]),
    form: &str,
) -> Result<Json, Failed> {
    if form != "page" {
        return Err(refused(
            Code::ReadForm,
            "$.format",
            "format is for form page".to_owned(),
        ));
    }
    if held.get("since").is_some() {
        return Err(refused(
            Code::ReadForm,
            "$.since",
            "since is for form changed, not page".to_owned(),
        ));
    }
    if marking(held) {
        return Err(refused(
            Code::ReadForm,
            "$.mark",
            "mark is for form set or changed, not page".to_owned(),
        ));
    }
    let plane = plane_of(held, &live.world)?;
    let mut answer = vec![("world", counted(world)), ("frame", counted(now))];
    if current(held) {
        answer.push(("plane", counted(plane)));
    }
    answer.extend(page::page_answer(&mut live.world, held, (from, to), plane)?);
    Ok(map(answer))
}

fn told(refusal: Refusal, more: Vec<(&'static str, Json)>) -> Failed {
    Box::new(super::gradient::Told(refusal, more))
}

fn form_refused(form: &str, since: Option<&str>) -> Option<Failed> {
    let (field, why) = match (form, since) {
        ("dense", Some(_)) => ("$.since", "since is for form changed, not dense"),
        ("dense", None) => ("$.mark", "mark is for form set or changed, not dense"),
        ("changed", None) => (
            "$.since",
            "form changed needs since, a mark an earlier read of this world answered",
        ),
        ("set", Some(_)) => (
            "$.since",
            "since is for form changed; form set lists every cell whose word is not 0",
        ),
        _ => return None,
    };
    Some(refused(Code::ReadForm, field, why.to_owned()))
}

fn marked_cells(
    live: &Live<'_>,
    held: &Json,
    id: &str,
    (from, to): ([u32; 3], [u32; 3]),
    reference: Plane,
) -> Result<Vec<(u32, u32)>, Failed> {
    let Some(mark) = live.world.mark(id) else {
        return Err(refused(
            Code::MarkUnknown,
            "$.since",
            format!(
                "this world holds no mark {}; marks live with the open world, at most {MARKS_HELD} of them, and are not kept by save, open, a restart or a rebuild after a lost device",
                errors::shown(id)
            ),
        ));
    };
    if mark.from != from {
        return Err(refused(
            Code::MarkUnlike,
            "$.from",
            format!("the mark was read from {:?}, not {from:?}", mark.from),
        ));
    }
    if mark.to != to {
        return Err(refused(
            Code::MarkUnlike,
            "$.to",
            format!("the mark was read to {:?}, not {to:?}", mark.to),
        ));
    }
    if mark.plane != reference {
        let field = if current(held) {
            "$.current"
        } else {
            "$.plane"
        };
        let was = match mark.plane {
            Plane::Current => "the current plane".to_owned(),
            Plane::Numbered(was) => format!("plane {was}"),
        };
        return Err(refused(
            Code::MarkUnlike,
            field,
            format!("the mark was read from {was}"),
        ));
    }
    Ok(mark.cells.clone())
}

fn asked_bits(held: &Json) -> Result<Vec<u32>, Failed> {
    let Some(named) = held.get("bits") else {
        return Ok((0..BITS).collect());
    };
    let bits = ints(named, "bits")?;
    let mut seen = 0_u32;
    for (at, &bit) in bits.iter().enumerate() {
        if bit >= BITS {
            return Err(refused(
                Code::BitPast,
                &format!("$.bits[{at}]"),
                format!("bit {bit} is past the {BITS} bits of a word"),
            ));
        }
        if seen & (1 << bit) != 0 {
            return Err(refused(
                Code::Malformed,
                &format!("$.bits[{at}]"),
                format!("bit {bit} is named twice"),
            ));
        }
        seen |= 1 << bit;
    }
    Ok((0..BITS).filter(|bit| seen & (1 << bit) != 0).collect())
}

fn tallied(
    live: &mut Live<'_>,
    held: &Json,
    world: u32,
    now: u32,
    (from, to): ([u32; 3], [u32; 3]),
    form: &str,
) -> Result<Json, Failed> {
    let wrong = |field: &str, why: &str| {
        Box::new(Refusal::new(Code::ReadForm, field, why.to_owned()).hinted(errors::TALLY_FORM))
            as Failed
    };
    if form != "tally" {
        return Err(wrong("$.bits", "bits is for form tally"));
    }
    if held.get("since").is_some() {
        return Err(wrong(
            "$.since",
            "since is for form changed; form tally counts every cell of the box",
        ));
    }
    if marking(held) {
        return Err(wrong(
            "$.mark",
            "mark is for form set or changed, not tally",
        ));
    }
    let bits = asked_bits(held)?;
    let plane = plane_of(held, &live.world)?;
    let asked = bits.iter().fold(0_u32, |mask, bit| mask | (1 << bit));
    let records = live.world.bit_tally(plane, from, to, asked)?;
    let mut shown = Vec::new();
    for bit in bits {
        let Some(record) = records.get(bit as usize) else {
            continue;
        };
        let mut one = vec![("bit", counted(bit)), ("count", counted(record.count))];
        if record.count > 0 {
            one.push(("min", sized(record.least)));
            one.push(("max", sized(record.most)));
        }
        shown.push(map(one));
    }
    let mut answer = vec![
        ("world", counted(world)),
        ("frame", counted(now)),
        ("form", text(form)),
        ("from", sized(from)),
        ("to", sized(to)),
        ("bits", Json::List(shown)),
    ];
    if current(held) {
        answer.insert(2, ("plane", counted(plane)));
    }
    Ok(map(answer))
}

fn scanned(
    live: &mut Live<'_>,
    held: &Json,
    world: u32,
    now: u32,
    corners: ([u32; 3], [u32; 3]),
    form: &str,
) -> Result<Json, Failed> {
    let (from, to) = corners;
    let since = held.get("since").and_then(Json::text);
    let marking = marking(held);
    if let Some(refusal) = form_refused(form, since) {
        return Err(refusal);
    }
    let plane = plane_of(held, &live.world)?;
    let reference = if current(held) {
        Plane::Current
    } else {
        Plane::Numbered(plane)
    };
    let against = match since {
        Some(id) => marked_cells(live, held, id, corners, reference)?,
        None => Vec::new(),
    };
    let found = live.world.scan(plane, from, to, &against, SET_MOST)?;
    let Some(cells) = found.cells else {
        return Err(told(
            Refusal::new(
                Code::TooMany,
                "$.to",
                format!(
                    "the box holds {} cells to list, more than the {SET_MOST} one call lists; split the box",
                    found.count
                ),
            )
            .limited(counted(SET_MOST))
            .hinted(errors::FULL_BOX),
            vec![("count", exactly(u128::from(found.count)))],
        ));
    };
    let mut answer = vec![
        ("world", counted(world)),
        ("frame", counted(now)),
        ("form", text(form)),
        ("from", sized(from)),
        ("to", sized(to)),
    ];
    if current(held) {
        answer.insert(2, ("plane", counted(plane)));
    }
    if let Some(id) = since {
        answer.push(("since", text(id)));
    }
    if marking {
        let recorded: Vec<(u32, u32)> = if since.is_some() {
            let mut joined: BTreeMap<u32, u32> = against.iter().copied().collect();
            joined.extend(cells.iter().copied());
            joined.into_iter().filter(|&(_, word)| word != 0).collect()
        } else {
            cells.clone()
        };
        if recorded.len() > SET_MOST as usize {
            return Err(told(
                Refusal::new(
                    Code::TooMany,
                    "$.mark",
                    format!(
                        "the box now holds {} cells whose word is not 0, more than the {SET_MOST} a mark records",
                        recorded.len()
                    ),
                )
                .limited(counted(SET_MOST))
                .hinted(errors::FULL_BOX),
                vec![("count", number(recorded.len()))],
            ));
        }
        let mark = Mark::new(reference, from, to, recorded);
        answer.push(("mark", text(&mark.id)));
        live.world.keep_mark(mark);
    }
    let [wide, deep, _] = live.world.size();
    answer.push(("count", number(cells.len())));
    answer.push((
        "cells",
        Json::List(
            cells
                .iter()
                .map(|&(index, word)| {
                    let row = index / wide;
                    Json::List(vec![
                        counted(index % wide),
                        counted(row % deep),
                        counted(row / deep),
                        counted(word),
                    ])
                })
                .collect(),
        ),
    ));
    Ok(map(answer))
}

fn sliced(server: &mut Server<'_>, held: &Json) -> Result<Json, Failed> {
    let number = int(held, "world")?;
    let live = server.world(held)?;
    let axis = words_of(held, "axis")?;
    let (across, down, through) = match axis {
        "x" => (1, 2, 0),
        "y" => (0, 2, 1),
        _ => (0, 1, 2),
    };
    let at = int(held, "at")?;
    let size = live.world.size();
    let side = |axis: usize| size.get(axis).copied().unwrap_or(0);
    if at >= side(through) {
        return Err(limited(
            Code::Outside,
            "$.at",
            format!(
                "layer {axis} {at} is outside the world of {} by {} by {} cells",
                size[0], size[1], size[2]
            ),
            counted(side(through).saturating_sub(1)),
        ));
    }
    let shown = words_of(held, "as")?;
    let cells = u64::from(side(across)) * u64::from(side(down));
    if cells > SLICE_MOST {
        return Err(limited(
            Code::TooMany,
            "$.axis",
            format!("the slice names {cells} cells, more than the {SLICE_MOST} one call carries"),
            Json::Int(i64::try_from(SLICE_MOST)?),
        ));
    }
    let cursor = int(held, "cursor")?;
    if cursor >= side(down) {
        return Err(limited(
            Code::Outside,
            "$.cursor",
            format!("row {cursor} is past the {} rows of this slice", side(down)),
            counted(side(down).saturating_sub(1)),
        ));
    }
    let place = |row: u32, column: u32| {
        let mut held = [0_u32; 3];
        for (axis, value) in [(across, column), (down, row), (through, at)] {
            if let Some(slot) = held.get_mut(axis) {
                *slot = value;
            }
        }
        held
    };
    let mut points = Vec::new();
    for row in cursor..side(down) {
        for column in 0..side(across) {
            points.push(place(row, column));
        }
    }
    let plane = plane_of(held, &live.world)?;
    let state = live.world.cells_at_plane(&points, plane)?;
    let mut rows = Vec::new();
    let mut read = state.into_iter();
    let mut bytes = 0_usize;
    let mut next = None;
    for row in cursor..side(down) {
        let mut kinds = String::new();
        let mut words = Vec::new();
        for _ in 0..side(across) {
            let word = read.next().ok_or("the world read back short")?;
            if shown == "kinds" {
                let kind = live.rule.kind(word);
                kinds.push(
                    DIGITS
                        .get(kind as usize)
                        .map_or('+', |digit| char::from(*digit)),
                );
            } else {
                words.push(counted(word));
            }
        }
        let one = if shown == "kinds" {
            text(&kinds)
        } else {
            Json::List(words)
        };
        bytes += crate::wire::written(&one).len() + 1;
        if bytes > PAGE_BYTES && !rows.is_empty() {
            next = Some(row);
            break;
        }
        rows.push(one);
    }
    let named = ["x", "y", "z"];
    let name = |axis: usize| text(named.get(axis).copied().unwrap_or("x"));
    let mut answer = vec![
        ("world", counted(number)),
        ("frame", counted(live.world.frame())),
        ("axis", text(axis)),
        ("at", counted(at)),
        ("columns", name(across)),
        ("rows_along", name(down)),
        ("as", text(shown)),
        ("rows", Json::List(rows)),
    ];
    if current(held) {
        answer.insert(2, ("plane", counted(plane)));
    }
    if let Some(next) = next {
        answer.push(("next", counted(next)));
    }
    Ok(map(answer))
}

fn closed(server: &mut Server<'_>, held: &Json) -> Result<Json, Failed> {
    let world = int(held, "world")?;
    if let Some(ledger) = server.book.earlier.remove(&world) {
        server.book.broken_earlier.remove(&world);
        if let Some(keep) = server.book.keep.as_ref() {
            keep.forget(world);
        }
        server.book.release(ledger.sum());
        return Ok(map(vec![
            ("world", counted(world)),
            ("closed", Json::Bool(true)),
        ]));
    }
    if !server.book.held.contains_key(&world) {
        server.world(held)?;
    }
    server.forget(world);
    Ok(map(vec![
        ("world", counted(world)),
        ("closed", Json::Bool(true)),
    ]))
}

fn number(held: impl TryInto<i64>) -> Json {
    held.try_into().map_or(Json::Null, Json::Int)
}

fn described(server: &mut Server<'_>, _: &Json) -> Result<Json, Failed> {
    Ok(describe(&server.status()))
}

#[must_use]
pub fn describe(status: &Status) -> Json {
    let tools: Vec<Json> = super::listing_all()
        .iter()
        .filter_map(|one| one.get("name").cloned())
        .collect();
    map(vec![
        (
            "server",
            map(vec![
                ("name", text("grit")),
                ("version", text("0.0.0")),
                ("protocol", text(PROTOCOL)),
            ]),
        ),
        ("tools", Json::List(tools)),
        ("codes", errors::described()),
        (
            "limits",
            map(vec![
                ("line_bytes", number(LINE_MOST)),
                ("answer_bytes", number(ANSWER_MOST)),
                ("page_bytes", number(PAGE_BYTES)),
                ("id_bytes", number(ID_MOST)),
                ("depth", number(DEPTH_MOST)),
                ("read_cells", number(READ_MOST)),
                ("set_cells", number(SET_MOST)),
                ("marks_held", number(MARKS_HELD)),
                ("set_read", text(SET_READ)),
                ("tally_read", text(TALLY_READ)),
                ("tiles", text(TILES)),
                ("tiles_side_least", number(TILE_LEAST)),
                ("tiles_side_most", number(TILE_MOST)),
                ("tiles_read", text(TILES_READ)),
                ("tiles_read_window", number(survey::WINDOW_TILES)),
                ("tiles_tail", text(TILES_TAIL)),
                ("tiles_tail_most", number(TAIL_MOST)),
                ("tiles_classes", text(TILES_CLASSES)),
                ("absorbed_entries", number(ABSORBED_MOST)),
                ("absorbed_bytes", number(ABSORBED_BYTES)),
                ("write_cells", number(READ_MOST)),
                ("page", page::limits_shown()),
                ("data_world", text(page::DATA)),
                ("slice_cells", number(SLICE_MOST)),
                ("step_frames", number(STEP_MOST)),
                ("pool_least_cells", number(POOL_LEAST_CELLS)),
                ("crowd", number(crate::serve::CROWD)),
                ("rounds", number(crate::serve::ROUNDS)),
                ("work", number(crate::serve::WORK)),
                ("rungs", number(crate::serve::RUNGS)),
                ("budget_ms", number(BUDGET_MS)),
                ("budget_most_ms", number(BUDGET_MOST_MS)),
                ("submission_ms", number(SUBMIT_MOST_MS)),
                ("batch_frames", number(BATCH_MOST)),
                ("name_bytes", number(journal::NAME_MOST)),
                ("world_least_bytes", number(budget::WORLD_LEAST)),
                ("world_number_most", number(journal::NUMBER_MOST - 1)),
                (
                    "tally_words",
                    text(
                        "a whole number up to 9223372036854775807, and past it the same number as a decimal string",
                    ),
                ),
                ("queue_calls", number(super::exec::QUEUE_MOST)),
                ("law_tally", text(super::law::TALLIED)),
                ("law_look", text(super::law::LOOK)),
                ("law_reversible", text(super::back::REVERSIBLE)),
                ("law_gradient", text(super::gradient::GRADIENT)),
                ("walk_cells", number(super::gradient::CELLS_MOST)),
                ("walk_work", number(super::gradient::WORK_MOST)),
                ("walk_frames", number(super::gradient::FRAMES_MOST)),
                ("descend_steps", number(super::gradient::STEPS_MOST)),
                ("law_search", text(super::learn::SEARCH)),
                ("run_cells", number(super::learn::CELLS_MOST)),
                ("run_work", number(super::learn::WORK_MOST)),
                ("run_frames", number(super::learn::FRAMES_MOST)),
                ("search_population", number(super::learn::POPULATION_MOST)),
                ("search_generations", number(super::learn::GENERATIONS_MOST)),
                ("search_stale", number(super::learn::STALE)),
                ("law_from_chip", text(super::law::FROM_CHIP)),
                ("law_from_chip_gates", number(crate::law::chip::GATES_SURE)),
                ("law_learn", text(super::law_learn::LEARN)),
                ("law_learn_rows", text(crate::stencil::ORDER)),
                ("learn_cells", number(super::law_learn::CELLS_MOST)),
                ("learn_examples", number(super::law_learn::EXAMPLES_MOST)),
                ("learn_inputs", number(super::law_learn::INPUTS_MOST)),
                ("law_steps", text(super::law_learn::STEPS)),
                ("law_least", text(super::law_learn::LEAST)),
                ("law_steps_most", number(crate::steps::STEPS_MOST)),
                ("law_steps_classes", number(crate::steps::CLASSES_MOST)),
                ("law_linear", text(super::law_real::LINEAR)),
                ("law_linear_format", text(super::law_real::FORMAT)),
                ("law_linear_rounding", text(super::law_real::ROUNDING)),
                ("law_linear_poly_most", number(super::law_real::POLY_MOST)),
                ("law_linear_frac_most", number(super::law_real::FRAC_MOST)),
                (
                    "law_linear_condition_most",
                    text(&format!("{:.0e}", super::law_real::CONDITION_MOST)),
                ),
                (
                    "law_steps_tables",
                    number(super::law_learn::STEPS_TABLES_MOST),
                ),
                (
                    "law_from_chip_nodes",
                    text(&format!(
                        "a law holds {} nodes; a chip costs up to {} a gate (3 in each of the 8 cells of an oct) plus up to 1600 for its bindings, so {} gates always fit, and more fit when gates are copies or constants; the answer names the nodes used",
                        crate::law::limits::NODES,
                        crate::law::chip::NODES_PER_GATE,
                        crate::law::chip::GATES_SURE
                    )),
                ),
                (
                    "budget_late",
                    text(
                        "an answer can come after its budget by up to one batch (submission_ms), and by up to the time the server takes to snapshot its largest world between calls (reading it back, and without a directory also hashing it); a call is not charged for that wait. Steps run in batches. The server times each batch, by any client, and splits its time into a cost per batch and a cost per frame from pairs of batches at least 1.5 times apart in frames (the cost per batch is the third highest of the last five splits, or the lowest while there are fewer than three). A batch grows past the last one only as far as the last batch's time per frame shows it fits both the time left and the aim; a smaller batch is sized by the split costs, or before any split by the last batch's whole time. A world's first batch is one frame. A step is refused at once only when the world has run at least two batches, both took longer than its budget, and either their time per frame alone, or their split costs together with the world's last two one-frame batches (the newer run in the previous call) say one frame does not fit; after two calls in a row were refused since the last batch the next one runs one frame to measure again. After such a refusal or doubt the world's next call starts with a one-frame batch. Otherwise a step whose first batch does not fit runs one frame to measure; an open or rebuild runs one frame at the start of each journal entry its replay would otherwise stop at. Any of these answers can come after its budget by up to one frame of that world. Work that cannot stop part way (building, copying, saving or reading a world, a snapshot a world owes, and one sparse journal write) is refused at once when it cannot fit the time left by the larger of two figures: the fastest of the last three times the server measured that kind of work (dense and sparse worlds, snapshots to disk and in memory, and files opened and replayed, each apart) at the largest size it measured that is not above this one, and the fastest any tested device has shown per byte. Otherwise it runs to its end, so its answer can come after its budget by as much as it then runs slower than that, as when the device is busy, a world of a new shape compiles its kernels on its first build, or a world is larger than any the server has measured. After 8 such refusals in a row for one kind and size by the server's own measurements, the next call runs to measure again, so work that truly cannot fit runs late at most once in every 9 such calls. Replayed steps and writes are refused up front only by the server's own measurements of them: steps by the fastest of the last three replay speeds, writes like work that cannot stop part way but without the per-byte figure. Without any, the replay runs and stops on its budget, and every replay stopped so adds a measurement",
                    ),
                ),
                (
                    "memory_share",
                    text(&format!(
                        "{}/{} of the device heap unless the server was started with its own",
                        budget::SHARE_NUMERATOR,
                        budget::SHARE_DENOMINATOR
                    )),
                ),
                ("credit_depth", number(crate::credit::DEPTH_MOST)),
                ("credit_pairs", number(crate::credit::PAIRS)),
                ("credit_pairs_most", number(crate::credit::PAIRS_MOST)),
                ("credit_moves", number(crate::credit::MOVES)),
                ("credit_moves_most", number(crate::credit::MOVES_MOST)),
                ("credit_listed", number(crate::credit::LISTED)),
                ("credit_pairs_listed", number(crate::credit::PAIRS_LISTED)),
                ("credit_work", number(crate::credit::WORK)),
                ("credit_work_most", number(crate::credit::WORK_MOST)),
                ("escape_rounds", number(crate::credit::ESCAPE_ROUNDS)),
            ]),
        ),
        ("device", status.device.clone()),
        ("memory", status.memory.clone()),
        ("worlds", status.worlds.clone()),
        ("submissions", status.submissions.clone()),
        ("directory", status.directory.clone()),
        ("faults_caught", number(super::transport::faults())),
        (
            "features",
            map(vec![
                ("window", Json::Bool(cfg!(feature = "window"))),
                ("deep", Json::Bool(cfg!(feature = "deep"))),
                ("faults", Json::Bool(cfg!(feature = "faults"))),
            ]),
        ),
    ])
}
