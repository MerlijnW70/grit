#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

mod common;
#[path = "world_absorb/model.rs"]
mod model;
#[path = "law_parallel/pinned.rs"]
#[allow(dead_code)]
mod pinned;
#[path = "world_absorb/served.rs"]
mod served;

use std::collections::{BTreeMap, BTreeSet};

use common::device;

use grit::Host;
use grit::compact::Plan;
use grit::sand::Grid;
use grit::serve3::{Server, tools};
use grit::sweep;
use grit::wire::{Json, written as shown};

use model::Rng;
use pinned::{Counted, moore};
use served::{int_at, no, ok, quoted, step, text_at};

const BORN: u32 = 1 << 6;
const KEPT: u32 = (1 << 3) | (1 << 4) | (1 << 5) | (1 << 9);

const TAIL: u32 = 16;
const FRAMES: u32 = 40;

/// The c/2 ship of B6/S3,4,5,9, moving along +y.
const SHIP: [[u32; 3]; 12] = [
    [0, 0, 1],
    [0, 0, 2],
    [1, 0, 0],
    [1, 0, 3],
    [1, 2, 0],
    [1, 2, 1],
    [1, 2, 2],
    [1, 2, 3],
    [2, 2, 0],
    [2, 2, 1],
    [2, 2, 2],
    [2, 2, 3],
];

/// A flat 2 by 2 square: each cell sees 3 others, which S3 keeps, and no
/// empty cell sees the 6 that B6 needs.
const BLOCK: [[u32; 3]; 4] = [[0, 0, 0], [1, 0, 0], [0, 1, 0], [1, 1, 0]];

/// One cell alone: it sees none and dies in the first frame.
const ALONE: [[u32; 3]; 1] = [[0, 0, 0]];

/// A known start: its cells, its tile and bit, and its offset in the tile.
struct Known {
    cells: &'static [[u32; 3]],
    tile: u64,
    bit: u32,
    at: [u32; 3],
}

/// The ship with 40 frames of room along +y in a tile 32 cells deep, a
/// still life, a start that dies, and the ship 2 cells from the wall it
/// moves into.
const KNOWN: [Known; 4] = [
    Known {
        cells: &SHIP,
        tile: 1,
        bit: 5,
        at: [5, 2, 2],
    },
    Known {
        cells: &BLOCK,
        tile: 2,
        bit: 7,
        at: [6, 6, 6],
    },
    Known {
        cells: &ALONE,
        tile: 3,
        bit: 9,
        at: [6, 6, 6],
    },
    Known {
        cells: &SHIP,
        tile: 4,
        bit: 11,
        at: [5, 26, 2],
    },
];

const CLASSES: [&str; 6] = ["dead", "still", "periodic", "moving", "wall", "other"];

fn rule() -> Counted {
    Counted {
        cube: true,
        outer: true,
        places: moore(true),
        born: BORN,
        kept: KEPT,
    }
}

fn tables() -> String {
    let row = |mask: u32| -> String {
        let shown: Vec<String> = (0..27).map(|at| ((mask >> at) & 1).to_string()).collect();
        format!("[{}]", shown.join(","))
    };
    format!("[[{},{}]]", row(BORN), row(KEPT))
}

fn bricked(host: &Host, size: [u32; 3]) -> bool {
    let width = host.width();
    let grid = Grid::solid(size[0], size[1], size[2]).unwrap();
    Plan::bricked(width, grid.blocks().div_ceil(sweep::cells(width))).is_ok()
}

#[derive(Debug, Clone, Copy)]
struct Shape {
    size: [u32; 3],
    side: [u32; 3],
    wall: u32,
    tail: u32,
}

impl Shape {
    fn lattice(&self) -> [u32; 3] {
        std::array::from_fn(|axis| self.size[axis] / self.side[axis])
    }

    fn tiles(&self) -> u64 {
        self.lattice().iter().map(|side| u64::from(*side)).product()
    }

    fn entries(&self) -> u64 {
        self.tiles() * 32
    }

    fn origin(&self, tile: u64) -> [u32; 3] {
        let lattice = self.lattice();
        let tile = u32::try_from(tile).unwrap();
        [
            tile % lattice[0] * self.side[0],
            tile / lattice[0] % lattice[1] * self.side[1],
            tile / lattice[0] / lattice[1] * self.side[2],
        ]
    }

    fn tiles_json(&self, tail: Option<u32>) -> String {
        let tail = tail.map_or_else(String::new, |tail| format!(",\"tail\":{tail}"));
        format!(
            "{{\"side\":[{},{},{}],\"wall\":{}{tail}}}",
            self.side[0], self.side[1], self.side[2], self.wall
        )
    }
}

fn triple(held: &Json) -> [u32; 3] {
    let list = held.list().unwrap();
    assert_eq!(list.len(), 3, "{}", shown(held));
    std::array::from_fn(|axis| u32::try_from(list[axis].int().unwrap()).unwrap())
}

fn word(held: &Json) -> u32 {
    u32::try_from(held.int().unwrap()).unwrap()
}

fn entry_of(tile: &Json, bit: &Json) -> u64 {
    let bit = word(bit);
    assert!(bit < 32);
    u64::try_from(tile.int().unwrap()).unwrap() * 32 + u64::from(bit)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Numbers {
    count: u32,
    least: [u32; 3],
    hash: u32,
}

/// The ring as the tail read answers it: the frames, and the records of
/// every entry it lists, one a frame.
struct Ring {
    frame: u32,
    frames: Vec<u32>,
    records: BTreeMap<u64, Vec<Numbers>>,
}

fn tail_read(server: &mut Server<'_>, world: i64) -> Ring {
    let mut records = BTreeMap::new();
    let mut cursor = 0;
    let (frame, frames) = loop {
        let got = ok(
            server,
            "grit_world_read",
            &format!("{{\"world\":{world},\"form\":\"tail\",\"cursor\":{cursor}}}"),
        );
        let frame = word(got.get("frame").unwrap());
        let frames: Vec<u32> = got
            .get("frames")
            .and_then(Json::list)
            .unwrap()
            .iter()
            .map(word)
            .collect();
        for entry in got.get("entries").and_then(Json::list).unwrap() {
            let entry = entry.list().unwrap();
            let held: Vec<Numbers> = entry[2]
                .list()
                .unwrap()
                .iter()
                .map(|one| {
                    let one = one.list().unwrap();
                    Numbers {
                        count: word(&one[1]),
                        least: triple(&one[2]),
                        hash: word(&one[4]),
                    }
                })
                .collect();
            assert_eq!(held.len(), frames.len());
            records.insert(entry_of(&entry[0], &entry[1]), held);
        }
        match got.get("next") {
            Some(next) => cursor = next.int().unwrap(),
            None => break (frame, frames),
        }
    };
    Ring {
        frame,
        frames,
        records,
    }
}

/// The entries whose `first_absorbed` is set.
fn absorbed_read(server: &mut Server<'_>, world: i64) -> BTreeSet<u64> {
    let mut set = BTreeSet::new();
    let mut cursor = 0;
    loop {
        let got = ok(
            server,
            "grit_world_read",
            &format!("{{\"world\":{world},\"form\":\"absorbed\",\"cursor\":{cursor}}}"),
        );
        for entry in got.get("entries").and_then(Json::list).unwrap() {
            let entry = entry.list().unwrap();
            set.insert(entry_of(&entry[0], &entry[1]));
        }
        match got.get("next") {
            Some(next) => cursor = next.int().unwrap(),
            None => return set,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Judged {
    class: String,
    period: u32,
    moved: [i64; 3],
    count: u32,
}

/// The host's own classification of `entry` from the tail read and the
/// absorbed read, by the rules of the classes read.
fn judged(ring: &Ring, walls: &BTreeSet<u64>, (entry, tail): (u64, u32)) -> Judged {
    let empty = Numbers {
        count: 0,
        least: [u32::MAX; 3],
        hash: 0,
    };
    let at = |frame: u32| -> Option<Numbers> {
        let slot = ring.frames.iter().position(|held| *held == frame)?;
        Some(
            ring.records
                .get(&entry)
                .map_or(empty, |records| records[slot]),
        )
    };
    let f = ring.frame;
    let newest = if f == 0 { None } else { at(f) };
    let count = newest.map_or(0, |numbers| numbers.count);
    let plain = |class: &str| Judged {
        class: class.to_owned(),
        period: 0,
        moved: [0; 3],
        count,
    };
    if walls.contains(&entry) {
        return plain("wall");
    }
    let Some(now) = newest else {
        return plain("other");
    };
    if now.count == 0 {
        return plain("dead");
    }
    for q in 1..=(tail - 1).min(f) {
        let Some(then) = (f - q > 0).then(|| at(f - q)).flatten() else {
            continue;
        };
        if then.count != now.count || then.hash != now.hash {
            continue;
        }
        let moved: [i64; 3] =
            std::array::from_fn(|axis| i64::from(now.least[axis]) - i64::from(then.least[axis]));
        let class = match (moved == [0; 3], q) {
            (true, 1) => "still",
            (true, _) => "periodic",
            (false, _) => "moving",
        };
        return Judged {
            class: class.to_owned(),
            period: q,
            moved,
            count,
        };
    }
    plain("other")
}

struct Read {
    frame: u32,
    totals: BTreeMap<String, u64>,
    listed: u64,
    excluded: u64,
    entries: BTreeMap<u64, Judged>,
    calls: usize,
}

/// Every entry of a classes read wanting `want` from `start` on, page by
/// page; checks the order, the paging and the fields each answer carries.
fn classes_read(
    server: &mut Server<'_>,
    world: i64,
    (shape, want): (Shape, &[&str]),
    start: u64,
) -> Read {
    filtered_read(server, world, (shape, want), start, None)
}

fn filtered_read(
    server: &mut Server<'_>,
    world: i64,
    (shape, want): (Shape, &[&str]),
    start: u64,
    exclude: Option<&[u32]>,
) -> Read {
    let filter = exclude.map_or_else(String::new, |counts| {
        let shown: Vec<String> = counts.iter().map(ToString::to_string).collect();
        format!(",\"exclude_counts\":[{}]", shown.join(","))
    });
    let named: Vec<String> = want.iter().map(|one| format!("\"{one}\"")).collect();
    let want_json = format!("[{}]", named.join(","));
    let mut entries = BTreeMap::new();
    let mut cursor = start;
    let mut last: Option<u64> = None;
    let mut calls = 0;
    let mut seen: Option<(u32, BTreeMap<String, u64>, u64, u64)> = None;
    loop {
        let got = ok(
            server,
            "grit_world_read",
            &format!(
                "{{\"world\":{world},\"form\":\"classes\",\"want\":{want_json},\"cursor\":{cursor}{filter}}}"
            ),
        );
        calls += 1;
        assert_eq!(text_at(&got, "form"), "classes");
        assert_eq!(int_at(&got, "cursor"), i64::try_from(cursor).unwrap());
        assert_eq!(int_at(&got, "tail"), i64::from(shape.tail));
        assert_eq!(shown(got.get("want").unwrap()), want_json);
        let tiles = got.get("tiles").unwrap();
        assert_eq!(triple(tiles.get("side").unwrap()), shape.side);
        assert_eq!(triple(tiles.get("lattice").unwrap()), shape.lattice());
        let frame = word(got.get("frame").unwrap());
        let totals: BTreeMap<String, u64> = CLASSES
            .iter()
            .map(|class| {
                let held = got.get("totals").unwrap();
                (
                    (*class).to_owned(),
                    u64::try_from(int_at(held, class)).unwrap(),
                )
            })
            .collect();
        assert_eq!(
            totals.values().sum::<u64>(),
            shape.entries(),
            "the totals do not cover every entry"
        );
        let listed = u64::try_from(int_at(&got, "listed")).unwrap();
        let excluded = u64::try_from(int_at(&got, "excluded")).unwrap();
        let now = (frame, totals.clone(), listed, excluded);
        assert_eq!(
            seen.get_or_insert_with(|| now.clone()),
            &now,
            "the frame, totals, listed or excluded moved between pages"
        );
        let page = got.get("entries").and_then(Json::list).unwrap();
        assert!(page.len() <= tools::ABSORBED_MOST);
        let bytes: usize = page.iter().map(|entry| shown(entry).len() + 1).sum();
        assert!(bytes <= tools::ABSORBED_BYTES, "{bytes} bytes of entries");
        for entry in page {
            let entry = entry.list().unwrap();
            assert_eq!(entry.len(), 6, "{}", shown(&Json::List(entry.to_vec())));
            let index = entry_of(&entry[0], &entry[1]);
            assert!(index >= cursor, "{index} before the cursor {cursor}");
            assert!(
                last.is_none_or(|last| index > last),
                "out of order at {index}"
            );
            last = Some(index);
            let class = entry[2].text().unwrap().to_owned();
            assert!(want.contains(&class.as_str()), "{class} was not wanted");
            assert!(
                exclude.is_none_or(|counts| !counts.contains(&word(&entry[5]))),
                "{index} has a count left out: {}",
                shown(&Json::List(entry.to_vec()))
            );
            let moved = entry[4].list().unwrap();
            assert_eq!(moved.len(), 3);
            let judged = Judged {
                class,
                period: word(&entry[3]),
                moved: std::array::from_fn(|axis| moved[axis].int().unwrap()),
                count: word(&entry[5]),
            };
            assert!(entries.insert(index, judged).is_none(), "{index} twice");
        }
        match got.get("next") {
            Some(next) => {
                let next = u64::try_from(next.int().unwrap()).unwrap();
                assert!(last.is_none_or(|last| next > last));
                cursor = next;
            }
            None => {
                let (frame, totals, listed, excluded) = seen.unwrap();
                assert_eq!(
                    listed + excluded,
                    want.iter().map(|class| totals[*class]).sum::<u64>(),
                    "listed and excluded do not cover the wanted entries"
                );
                return Read {
                    frame,
                    totals,
                    listed,
                    excluded,
                    entries,
                    calls,
                };
            }
        }
    }
}

fn placed(cells: &[[u32; 3]], origin: [u32; 3], offset: [u32; 3]) -> Vec<[u32; 3]> {
    cells
        .iter()
        .map(|cell| std::array::from_fn(|axis| origin[axis] + offset[axis] + cell[axis]))
        .collect()
}

/// The known starts, and random soups on some bits of most tiles, as cells
/// and words of plane 0.
fn starts(shape: Shape, seed: u64, known: &[Known]) -> Vec<([u32; 3], u32)> {
    let mut rng = Rng(seed);
    let mut words: BTreeMap<[u32; 3], u32> = BTreeMap::new();
    let taken: BTreeSet<(u64, u32)> = known.iter().map(|one| (one.tile, one.bit)).collect();
    let inner = shape
        .side
        .iter()
        .map(|side| side - 2 * shape.wall)
        .min()
        .unwrap();
    for tile in 0..shape.tiles() {
        if rng.below(5) == 0 {
            continue;
        }
        let origin = shape.origin(tile);
        for bit in 0..32 {
            if rng.below(3) != 0 || taken.contains(&(tile, bit)) {
                continue;
            }
            let side = u32::try_from(2 + rng.below(4)).unwrap().min(inner);
            let permille = 200 + rng.below(500);
            let mut cells = Vec::new();
            for z in 0..side {
                for y in 0..side {
                    for x in 0..side {
                        if rng.below(1000) < permille {
                            cells.push([x, y, z]);
                        }
                    }
                }
            }
            let offset: [u32; 3] = std::array::from_fn(|axis| {
                let room = shape.side[axis] - 2 * shape.wall - side;
                shape.wall + u32::try_from(rng.below(u64::from(room) + 1)).unwrap()
            });
            for at in placed(&cells, origin, offset) {
                *words.entry(at).or_default() |= 1 << bit;
            }
        }
    }
    for one in known {
        for at in placed(one.cells, shape.origin(one.tile), one.at) {
            *words.entry(at).or_default() |= 1 << one.bit;
        }
    }
    words.into_iter().collect()
}

fn server_world(
    server: &mut Server<'_>,
    law: &str,
    (shape, tail): (Shape, Option<u32>),
    sparse: bool,
) -> i64 {
    let made = ok(
        server,
        "grit_world_create",
        &format!(
            "{{\"wide\":{},\"deep\":{},\"tall\":{},\"law\":{law},\"alternate\":[0,1],\"tiles\":{},\"sparse\":{sparse},\"budget_ms\":{}}}",
            shape.size[0],
            shape.size[1],
            shape.size[2],
            shape.tiles_json(tail),
            pinned::LONG
        ),
    );
    if sparse {
        assert_eq!(
            made.get("sparse"),
            Some(&Json::Bool(true)),
            "{}",
            shown(&made)
        );
    }
    int_at(&made, "world")
}

/// Checks a classes read wanting every class against the host's own
/// classification of the tail and absorbed reads at the same frame, and
/// a read wanting only moving against the moving entries; answers the
/// device's totals and every entry's class.
fn checked_frame(server: &mut Server<'_>, world: i64, shape: Shape, label: &str) -> Checked {
    let ring = tail_read(server, world);
    let walls = absorbed_read(server, world);
    let every = classes_read(server, world, (shape, &CLASSES), 0);
    let frame = ring.frame;
    assert_eq!(every.frame, frame, "{label}: the frame");
    assert_eq!(
        every.entries.len() as u64,
        shape.entries(),
        "{label}, frame {frame}: a read wanting every class lists every entry"
    );
    assert_eq!(every.listed, shape.entries(), "{label}, frame {frame}");
    let mut host_totals: BTreeMap<String, u64> = CLASSES
        .iter()
        .map(|class| ((*class).to_owned(), 0))
        .collect();
    for entry in 0..shape.entries() {
        let want = judged(&ring, &walls, (entry, shape.tail));
        *host_totals.get_mut(&want.class).unwrap() += 1;
        let got = every.entries.get(&entry).unwrap();
        assert_eq!(
            got,
            &want,
            "{label}, frame {frame}: entry {entry} (tile {}, bit {})",
            entry / 32,
            entry % 32
        );
    }
    assert_eq!(
        every.totals, host_totals,
        "{label}, frame {frame}: the totals"
    );
    let moving = classes_read(server, world, (shape, &["moving"]), 0);
    let want: BTreeMap<u64, Judged> = every
        .entries
        .iter()
        .filter(|(_, judged)| judged.class == "moving")
        .map(|(entry, judged)| (*entry, judged.clone()))
        .collect();
    assert_eq!(moving.entries, want, "{label}, frame {frame}: want moving");
    assert_eq!(
        moving.listed, host_totals["moving"],
        "{label}, frame {frame}: listed for want moving"
    );
    Checked {
        totals: every.totals,
        entries: every.entries,
        pages: every.calls,
        calls: every.calls + moving.calls,
    }
}

struct Checked {
    totals: BTreeMap<String, u64>,
    entries: BTreeMap<u64, Judged>,
    pages: usize,
    calls: usize,
}

fn classes_case(server: &mut Server<'_>, law: &str, shape: Shape, sparse: bool, seed: u64) {
    let label = format!(
        "{} {:?}, tiles {:?}, wall {}, tail {}",
        if sparse { "sparse" } else { "dense" },
        shape.size,
        shape.side,
        shape.wall,
        shape.tail
    );
    let world = server_world(server, law, (shape, Some(shape.tail)), sparse);
    served::write(server, world, 0, &starts(shape, seed, &KNOWN));
    let mut done = 0;
    let mut calls = 0;
    for frame in [1, 2, 9, FRAMES] {
        step(server, world, frame - done);
        done = frame;
        calls += checked_frame(server, world, shape, &label).calls;
    }
    let Checked {
        totals,
        entries,
        calls: used,
        ..
    } = checked_frame(server, world, shape, &label);
    calls += used;
    let class_of = |one: &Known| entries[&(one.tile * 32 + u64::from(one.bit))].clone();
    let ship = class_of(&KNOWN[0]);
    assert_eq!(ship.class, "moving", "{label}: the ship {ship:?}");
    assert_eq!(ship.period, 2, "{label}: the ship {ship:?}");
    let mut steps: Vec<i64> = ship.moved.to_vec();
    steps.sort_unstable();
    assert!(
        steps == [0, 0, 1] || steps == [-1, 0, 0],
        "{label}: the ship moved {:?} in a period",
        ship.moved
    );
    let still = class_of(&KNOWN[1]);
    assert_eq!(
        (still.class.as_str(), still.period, still.moved, still.count),
        ("still", 1, [0; 3], 4),
        "{label}: the block {still:?}"
    );
    let dies = class_of(&KNOWN[2]);
    assert_eq!(dies.class, "dead", "{label}: the lone cell {dies:?}");
    assert_eq!(dies.count, 0, "{label}: the lone cell {dies:?}");
    let wall = class_of(&KNOWN[3]);
    assert_eq!(
        (wall.class.as_str(), wall.period, wall.moved),
        ("wall", 0, [0; 3]),
        "{label}: the ship at the wall {wall:?}"
    );
    let keys: Vec<u64> = entries
        .iter()
        .filter(|(_, judged)| judged.class != "dead")
        .map(|(entry, _)| *entry)
        .collect();
    let middle = keys[keys.len() / 2];
    let wanted = ["still", "periodic", "moving", "other", "wall"];
    let later = classes_read(server, world, (shape, &wanted), middle);
    let want: BTreeMap<u64, Judged> = entries
        .range(middle..)
        .filter(|(_, judged)| judged.class != "dead")
        .map(|(entry, judged)| (*entry, judged.clone()))
        .collect();
    assert_eq!(later.entries, want, "{label}: a read from cursor {middle}");
    println!(
        "{label}: after {FRAMES} frames the classes read agrees with the host's classification of the tail read at frames 1, 2, 9 and {FRAMES} on every one of {} entries; totals {totals:?}; ship {:?} period {} moved {:?}; block {}; lone cell {}; ship at the wall {}; {calls} calls",
        shape.entries(),
        ship.class,
        ship.period,
        ship.moved,
        still.class,
        dies.class,
        wall.class
    );
    for class in ["still", "moving", "wall", "dead"] {
        assert!(totals[class] > 0, "{label}: no {class} entry");
    }
}

#[test]
fn t1_the_device_classes_equal_the_hosts_classes_of_the_tail() {
    let Some(host) = device("survey_classes t1") else {
        return;
    };
    let mut server = Server::new(Some(&host));
    let law = quoted(&served::learned(&mut server, &rule(), true, &tables()));
    let dense = Shape {
        size: [64, 64, 32],
        side: [16, 32, 16],
        wall: 1,
        tail: TAIL,
    };
    let sparse = Shape {
        size: [64, 64, 64],
        side: [16, 32, 16],
        wall: 1,
        tail: TAIL,
    };
    assert!(
        bricked(&host, sparse.size),
        "a sparse world of {:?} has no brick plan at width {}",
        sparse.size,
        host.width()
    );
    classes_case(&mut server, &law, dense, false, 0xc1a5);
    classes_case(&mut server, &law, sparse, true, 0xc1a6);
}

#[test]
fn t2_misuse_is_refused_by_code_and_field() {
    let Some(host) = device("survey_classes t2") else {
        return;
    };
    let mut server = Server::new(Some(&host));
    let law = quoted(&served::learned(&mut server, &rule(), true, &tables()));
    let shape = Shape {
        size: [32, 32, 16],
        side: [16, 16, 8],
        wall: 1,
        tail: 3,
    };
    let (plain, tailed) = (
        server_world(&mut server, &law, (shape, None), false),
        server_world(&mut server, &law, (shape, Some(shape.tail)), false),
    );
    let made = ok(
        &mut server,
        "grit_world_create",
        &format!("{{\"wide\":32,\"deep\":32,\"tall\":16,\"law\":{law},\"alternate\":[0,1]}}"),
    );
    let untiled = int_at(&made, "world");
    for world in [plain, untiled] {
        let why = no(
            &mut server,
            "grit_world_read",
            &format!("{{\"world\":{world},\"form\":\"classes\",\"want\":[\"moving\"]}}"),
        );
        assert_eq!(text_at(&why, "code"), "read_form", "{}", shown(&why));
        assert_eq!(text_at(&why, "field"), "$.form");
    }
    for (field, value) in [
        ("from", "[0,0,0]"),
        ("to", "[1,1,1]"),
        ("plane", "0"),
        ("current", "true"),
    ] {
        let boxed = no(
            &mut server,
            "grit_world_read",
            &format!(
                "{{\"world\":{tailed},\"form\":\"classes\",\"want\":[\"still\"],\"{field}\":{value}}}"
            ),
        );
        assert_eq!(text_at(&boxed, "code"), "read_form", "{}", shown(&boxed));
        assert_eq!(text_at(&boxed, "field"), format!("$.{field}"));
    }
    let elsewhere = no(
        &mut server,
        "grit_world_read",
        &format!("{{\"world\":{tailed},\"form\":\"tiles\",\"want\":[\"still\"]}}"),
    );
    assert_eq!(
        text_at(&elsewhere, "code"),
        "read_form",
        "{}",
        shown(&elsewhere)
    );
    assert_eq!(text_at(&elsewhere, "field"), "$.want");
    for (want, field) in [
        ("[]", "$.want"),
        ("[\"ship\"]", "$.want[0]"),
        ("[\"still\",\"Moving\"]", "$.want[1]"),
    ] {
        let why = no(
            &mut server,
            "grit_world_read",
            &format!("{{\"world\":{tailed},\"form\":\"classes\",\"want\":{want}}}"),
        );
        assert_eq!(text_at(&why, "code"), "classes_want", "{}", shown(&why));
        assert_eq!(text_at(&why, "field"), field, "{want}");
    }
    let missing = no(
        &mut server,
        "grit_world_read",
        &format!("{{\"world\":{tailed},\"form\":\"classes\"}}"),
    );
    assert_eq!(
        text_at(&missing, "code"),
        "classes_want",
        "{}",
        shown(&missing)
    );
    let past = no(
        &mut server,
        "grit_world_read",
        &format!(
            "{{\"world\":{tailed},\"form\":\"classes\",\"want\":[\"dead\"],\"cursor\":{}}}",
            8 * 32 + 1
        ),
    );
    assert_eq!(text_at(&past, "code"), "outside", "{}", shown(&past));
    assert_eq!(int_at(&past, "limit"), 8 * 32);
    let fresh = ok(
        &mut server,
        "grit_world_read",
        &format!("{{\"world\":{tailed},\"form\":\"classes\",\"want\":[\"other\"]}}"),
    );
    assert_eq!(
        int_at(fresh.get("totals").unwrap(), "other"),
        8 * 32,
        "before any frame the ring holds no frame, so every entry is other: {}",
        shown(&fresh)
    );
    let described = ok(&mut server, "grit_describe", "{}");
    let codes = shown(described.get("codes").unwrap());
    for code in ["classes_want", "read_form"] {
        assert!(
            codes.contains(&format!("\"{code}\"")),
            "describe lacks {code}"
        );
    }
    let limits = described.get("limits").unwrap();
    assert!(text_at(limits, "tiles_classes").contains("candidate the host must confirm"));
    println!(
        "t2: form classes on a world without a tail or without tiles, and with from, to, plane or current, refused as read_form; want with form tiles as read_form at $.want; want empty, missing or naming an unknown class refused as classes_want; a cursor past 256 entries as outside; before any frame all 256 entries are other"
    );
}

#[test]
fn t3_many_tiles_page_and_share_windows() {
    let Some(host) = device("survey_classes t3") else {
        return;
    };
    let mut server = Server::new(Some(&host));
    let law = quoted(&served::learned(&mut server, &rule(), true, &tables()));
    let shape = Shape {
        size: [128, 128, 128],
        side: [8, 8, 8],
        wall: 1,
        tail: 4,
    };
    let label = format!(
        "dense {:?}, tiles {:?}, wall {}, tail {}",
        shape.size, shape.side, shape.wall, shape.tail
    );
    let world = server_world(&mut server, &law, (shape, Some(shape.tail)), false);
    served::write(&mut server, world, 0, &starts(shape, 0xc1a7, &[]));
    let mut done = 0;
    let mut pages = 0;
    let mut totals = BTreeMap::new();
    for frame in [3, 7] {
        step(&mut server, world, frame - done);
        done = frame;
        let checked = checked_frame(&mut server, world, shape, &label);
        assert!(
            checked.pages > 1,
            "{label}: {} entries came in one page",
            shape.entries()
        );
        pages = checked.pages;
        totals = checked.totals;
    }
    println!(
        "{label}: {} entries, {} to a window, agree with the host's classification of the tail read at frames 3 and 7; a read wanting every class took {pages} pages; totals at frame 7 {totals:?}",
        shape.entries(),
        shape
            .entries()
            .div_ceil(u64::from(grit::branch::classes::WINDOWS_MOST))
    );
}

fn without(entries: &BTreeMap<u64, Judged>, counts: &[u32]) -> BTreeMap<u64, Judged> {
    entries
        .iter()
        .filter(|(_, judged)| !counts.contains(&judged.count))
        .map(|(entry, judged)| (*entry, judged.clone()))
        .collect()
}

#[test]
fn t4_counts_left_out_on_the_device() {
    let Some(host) = device("survey_classes t4") else {
        return;
    };
    let mut server = Server::new(Some(&host));
    let law = quoted(&served::learned(&mut server, &rule(), true, &tables()));
    let shape = Shape {
        size: [64, 64, 32],
        side: [16, 32, 16],
        wall: 1,
        tail: TAIL,
    };
    let world = server_world(&mut server, &law, (shape, Some(shape.tail)), false);
    served::write(&mut server, world, 0, &starts(shape, 0xc1a5, &KNOWN));
    step(&mut server, world, FRAMES);
    let plain = classes_read(&mut server, world, (shape, &["moving"]), 0);
    assert_eq!(plain.excluded, 0);
    let ship = plain.entries[&(KNOWN[0].tile * 32 + u64::from(KNOWN[0].bit))].clone();
    assert_eq!(
        (ship.class.as_str(), ship.count),
        ("moving", 12),
        "{ship:?}"
    );
    let twelve = plain
        .entries
        .values()
        .filter(|judged| judged.count == 12)
        .count() as u64;
    let filtered = filtered_read(&mut server, world, (shape, &["moving"]), 0, Some(&[12]));
    assert_eq!(filtered.frame, plain.frame);
    assert!(filtered.entries.values().all(|judged| judged.count != 12));
    assert_eq!(filtered.excluded, twelve);
    assert_eq!(filtered.totals, plain.totals);
    assert_eq!(filtered.listed, plain.listed - twelve);
    assert_eq!(filtered.entries, without(&plain.entries, &[12]));
    let present: BTreeSet<u32> = plain.entries.values().map(|judged| judged.count).collect();
    let absent = (1..).find(|count| !present.contains(count)).unwrap();
    for counts in [vec![absent], vec![absent, u32::MAX]] {
        let missed = filtered_read(&mut server, world, (shape, &["moving"]), 0, Some(&counts));
        assert_eq!(missed.entries, plain.entries, "{counts:?}");
        assert_eq!(missed.excluded, 0, "{counts:?}");
        assert_eq!(missed.listed, plain.listed, "{counts:?}");
        assert_eq!(missed.totals, plain.totals, "{counts:?}");
    }
    let every: Vec<u32> = present.iter().copied().collect();
    assert!(every.len() <= 64, "{} moving counts", every.len());
    let all = ok(
        &mut server,
        "grit_world_read",
        &format!(
            "{{\"world\":{world},\"form\":\"classes\",\"want\":[\"moving\"],\"exclude_counts\":{}}}",
            shown(&Json::List(
                every.iter().map(|one| Json::Int(i64::from(*one))).collect()
            ))
        ),
    );
    assert!(all.get("entries").and_then(Json::list).unwrap().is_empty());
    assert_eq!(
        int_at(&all, "excluded"),
        i64::try_from(plain.listed).unwrap()
    );
    assert_eq!(int_at(&all, "listed"), 0);
    assert!(all.get("next").is_none(), "{}", shown(&all));
    let dead = ok(
        &mut server,
        "grit_world_read",
        &format!(
            "{{\"world\":{world},\"form\":\"classes\",\"want\":[\"dead\"],\"exclude_counts\":[0]}}"
        ),
    );
    assert!(dead.get("entries").and_then(Json::list).unwrap().is_empty());
    assert_eq!(
        int_at(&dead, "excluded"),
        i64::try_from(plain.totals["dead"]).unwrap()
    );
    assert!(plain.totals["dead"] > 0);
    assert!(dead.get("next").is_none(), "{}", shown(&dead));
    println!(
        "t4: after {FRAMES} frames, {} moving entries, {twelve} of count 12 left out on the device with exclude_counts [12]; filters matching nothing list all {} again; all {} moving counts left out lists none; {} dead entries left out with [0]",
        plain.listed,
        plain.listed,
        every.len(),
        plain.totals["dead"]
    );
}

#[test]
fn t5_pages_with_a_filter_hold_the_same_entries() {
    let Some(host) = device("survey_classes t5") else {
        return;
    };
    let mut server = Server::new(Some(&host));
    let law = quoted(&served::learned(&mut server, &rule(), true, &tables()));
    let shape = Shape {
        size: [128, 128, 128],
        side: [8, 8, 8],
        wall: 1,
        tail: 4,
    };
    let world = server_world(&mut server, &law, (shape, Some(shape.tail)), false);
    served::write(&mut server, world, 0, &starts(shape, 0xc1a7, &[]));
    step(&mut server, world, 7);
    let plain = classes_read(&mut server, world, (shape, &CLASSES), 0);
    let counts = [0, 3];
    let filtered = filtered_read(&mut server, world, (shape, &CLASSES), 0, Some(&counts));
    assert!(filtered.calls > 1, "{} pages", filtered.calls);
    let want = without(&plain.entries, &counts);
    assert_eq!(filtered.entries, want);
    assert_eq!(filtered.totals, plain.totals);
    assert_eq!(
        filtered.excluded,
        shape.entries() - want.len() as u64,
        "excluded"
    );
    let keys: Vec<u64> = want.keys().copied().collect();
    let middle = keys[keys.len() / 2];
    let later = filtered_read(&mut server, world, (shape, &CLASSES), middle, Some(&counts));
    let rest: BTreeMap<u64, Judged> = want
        .range(middle..)
        .map(|(entry, judged)| (*entry, judged.clone()))
        .collect();
    assert_eq!(later.entries, rest);
    println!(
        "t5: {} entries, {} listed with exclude_counts {counts:?} over {} pages, the same as the unfiltered read of {} pages less the left out counts; {} excluded",
        shape.entries(),
        filtered.listed,
        filtered.calls,
        plain.calls,
        filtered.excluded
    );
}

#[test]
fn t6_exclude_counts_misuse_is_refused() {
    let Some(host) = device("survey_classes t6") else {
        return;
    };
    let mut server = Server::new(Some(&host));
    let law = quoted(&served::learned(&mut server, &rule(), true, &tables()));
    let shape = Shape {
        size: [32, 32, 16],
        side: [16, 16, 8],
        wall: 1,
        tail: 3,
    };
    let tailed = server_world(&mut server, &law, (shape, Some(shape.tail)), false);
    let many: Vec<String> = (0..65).map(|one: u32| one.to_string()).collect();
    let many = format!("[{}]", many.join(","));
    for (counts, field) in [
        ("[]", "$.exclude_counts"),
        (many.as_str(), "$.exclude_counts"),
        ("[4,12,4]", "$.exclude_counts[2]"),
        ("[-1]", "$.exclude_counts[0]"),
        ("[12,4294967296]", "$.exclude_counts[1]"),
    ] {
        let why = no(
            &mut server,
            "grit_world_read",
            &format!(
                "{{\"world\":{tailed},\"form\":\"classes\",\"want\":[\"moving\"],\"exclude_counts\":{counts}}}"
            ),
        );
        assert_eq!(text_at(&why, "code"), "classes_exclude", "{}", shown(&why));
        assert_eq!(text_at(&why, "field"), field, "{counts}");
    }
    let most: Vec<String> = (0..64).map(|one: u32| one.to_string()).collect();
    ok(
        &mut server,
        "grit_world_read",
        &format!(
            "{{\"world\":{tailed},\"form\":\"classes\",\"want\":[\"moving\"],\"exclude_counts\":[{},4294967295]}}",
            most[1..].join(",")
        ),
    );
    for form in ["tiles", "tail", "absorbed"] {
        let why = no(
            &mut server,
            "grit_world_read",
            &format!("{{\"world\":{tailed},\"form\":\"{form}\",\"exclude_counts\":[12]}}"),
        );
        assert_eq!(text_at(&why, "code"), "read_form", "{}", shown(&why));
        assert_eq!(text_at(&why, "field"), "$.exclude_counts");
    }
    let boxed = no(
        &mut server,
        "grit_world_read",
        &format!("{{\"world\":{tailed},\"from\":[0,0,0],\"to\":[1,1,1],\"exclude_counts\":[12]}}"),
    );
    assert_eq!(text_at(&boxed, "code"), "read_form", "{}", shown(&boxed));
    assert_eq!(text_at(&boxed, "field"), "$.exclude_counts");
    let described = ok(&mut server, "grit_describe", "{}");
    let codes = shown(described.get("codes").unwrap());
    for code in ["classes_exclude", "read_form"] {
        assert!(
            codes.contains(&format!("\"{code}\"")),
            "describe lacks {code}"
        );
    }
    println!(
        "t6: exclude_counts empty, of 65 numbers, with a repeat, below 0 or past 4294967295 refused as classes_exclude; 64 numbers taken; with form tiles, tail, absorbed or dense as read_form"
    );
}
