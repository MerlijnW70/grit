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
use std::path::{Path, PathBuf};

use common::device;

use grit::Host;
use grit::border::{Absorb, Tiles};
use grit::branch::{Made, Stepping, World};
use grit::compact::Plan;
use grit::sand::Grid;
use grit::serve3::{Options, Server, tools};
use grit::sweep;
use grit::wire::{Json, written as shown};

use model::{Rng, learned_law};
use pinned::{Counted, moore};
use served::{Scratch, int_at, no, ok, quoted, step, text_at};

const BORN: u32 = 1 << 6;
const KEPT: u32 = (1 << 3) | (1 << 4) | (1 << 5) | (1 << 9);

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

/// The tile and bit the ship starts in, and its offset in the tile.
const SHIP_TILE: u64 = 1;
const SHIP_BIT: u32 = 5;
const SHIP_AT: [u32; 3] = [5, 3, 2];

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

fn law_text(server: &mut Server<'_>) -> String {
    served::learned(server, &rule(), true, &tables())
}

fn bricked(host: &Host, size: [u32; 3]) -> bool {
    let width = host.width();
    let grid = Grid::solid(size[0], size[1], size[2]).unwrap();
    Plan::bricked(width, grid.blocks().div_ceil(sweep::cells(width))).is_ok()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Numbers {
    count: u32,
    least: [u32; 3],
    most: [u32; 3],
    hash: u32,
}

/// The eight words of a record no cell reached: what a frame at which a
/// tile and bit has no set cell holds in the ring.
const EMPTY: Numbers = Numbers {
    count: 0,
    least: [u32::MAX; 3],
    most: [0; 3],
    hash: 0,
};

type Entries = BTreeMap<(u64, u32), Numbers>;

type Ring = BTreeMap<(u64, u32), Vec<(u32, Numbers)>>;

#[derive(Debug, Clone, Copy)]
struct Shape {
    size: [u32; 3],
    side: [u32; 3],
    wall: u32,
}

impl Shape {
    fn lattice(&self) -> [u32; 3] {
        std::array::from_fn(|axis| self.size[axis] / self.side[axis])
    }

    fn tiles(&self) -> u64 {
        self.lattice().iter().map(|side| u64::from(*side)).product()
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

fn key_of(entry: &[Json]) -> (u64, u32) {
    let tile = u64::try_from(entry[0].int().unwrap()).unwrap();
    let bit = word(&entry[1]);
    assert!(bit < 32);
    (tile, bit)
}

fn entry_index((tile, bit): (u64, u32)) -> i64 {
    i64::try_from(tile * 32 + u64::from(bit)).unwrap()
}

/// Every entry of the tiles read at the world's frame, page by page.
fn tiles_read(server: &mut Server<'_>, world: i64) -> Entries {
    let mut entries = Entries::new();
    let mut cursor = 0_i64;
    loop {
        let got = ok(
            server,
            "grit_world_read",
            &format!("{{\"world\":{world},\"form\":\"tiles\",\"cursor\":{cursor}}}"),
        );
        for entry in got.get("entries").and_then(Json::list).unwrap() {
            let entry = entry.list().unwrap();
            assert_eq!(entry.len(), 6);
            let numbers = Numbers {
                count: word(&entry[2]),
                least: triple(&entry[3]),
                most: triple(&entry[4]),
                hash: word(&entry[5]),
            };
            assert!(entries.insert(key_of(entry), numbers).is_none());
        }
        match got.get("next") {
            Some(next) => cursor = next.int().unwrap(),
            None => return entries,
        }
    }
}

struct TailRead {
    frame: i64,
    frames: Vec<u32>,
    ring: Ring,
    calls: usize,
}

/// Every entry of the tail read from `cursor` on, page by page; checks the
/// order, the paging, the frames each entry names, the count `listed`
/// names when the read starts at 0, and the tiles the answer describes.
fn tail_read(
    server: &mut Server<'_>,
    world: i64,
    (shape, tail): (Shape, u32),
    start: i64,
) -> TailRead {
    let mut ring = Ring::new();
    let mut cursor = start;
    let mut last: Option<(u64, u32)> = None;
    let mut frames: Option<Vec<u32>> = None;
    let mut frame = None;
    let mut calls = 0;
    loop {
        let got = ok(
            server,
            "grit_world_read",
            &format!("{{\"world\":{world},\"form\":\"tail\",\"cursor\":{cursor}}}"),
        );
        calls += 1;
        assert_eq!(text_at(&got, "form"), "tail");
        assert_eq!(int_at(&got, "cursor"), cursor);
        assert_eq!(int_at(&got, "tail"), i64::from(tail));
        let now = int_at(&got, "frame");
        assert_eq!(
            *frame.get_or_insert(now),
            now,
            "the frame moved between pages"
        );
        let named: Vec<u32> = got
            .get("frames")
            .and_then(Json::list)
            .unwrap()
            .iter()
            .map(word)
            .collect();
        assert_eq!(
            *frames.get_or_insert_with(|| named.clone()),
            named,
            "the frames moved between pages"
        );
        let tiles = got.get("tiles").unwrap();
        assert_eq!(triple(tiles.get("side").unwrap()), shape.side);
        assert_eq!(int_at(tiles, "wall"), i64::from(shape.wall));
        assert_eq!(triple(tiles.get("lattice").unwrap()), shape.lattice());
        assert_eq!(
            int_at(tiles, "count"),
            i64::try_from(shape.tiles()).unwrap()
        );
        let listed = got.get("entries").and_then(Json::list).unwrap();
        assert!(listed.len() <= tools::ABSORBED_MOST);
        let bytes: usize = listed.iter().map(|entry| shown(entry).len() + 1).sum();
        assert!(bytes <= tools::ABSORBED_BYTES, "{bytes} bytes of entries");
        for entry in listed {
            let entry = entry.list().unwrap();
            assert_eq!(entry.len(), 3);
            let key = key_of(entry);
            assert!(key.0 < shape.tiles());
            assert!(entry_index(key) >= cursor, "{key:?} before the cursor");
            assert!(
                last.is_none_or(|last| key > last),
                "out of order at {key:?}"
            );
            last = Some(key);
            let held: Vec<(u32, Numbers)> = entry[2]
                .list()
                .unwrap()
                .iter()
                .map(|one| {
                    let one = one.list().unwrap();
                    assert_eq!(one.len(), 5);
                    (
                        word(&one[0]),
                        Numbers {
                            count: word(&one[1]),
                            least: triple(&one[2]),
                            most: triple(&one[3]),
                            hash: word(&one[4]),
                        },
                    )
                })
                .collect();
            let order: Vec<u32> = held.iter().map(|(frame, _)| *frame).collect();
            assert_eq!(&order, frames.as_ref().unwrap(), "{key:?}: its frames");
            assert!(
                held.iter().any(|(_, numbers)| numbers.count > 0),
                "{key:?} listed with a count of 0 at every frame"
            );
            assert!(ring.insert(key, held).is_none(), "{key:?} twice");
        }
        match got.get("next") {
            Some(next) => {
                let next = next.int().unwrap();
                assert!(next > entry_index(last.unwrap()));
                cursor = next;
            }
            None => {
                if start == 0 {
                    assert_eq!(
                        int_at(&got, "listed"),
                        i64::try_from(ring.len()).unwrap(),
                        "listed is not the number of entries"
                    );
                }
                return TailRead {
                    frame: frame.unwrap(),
                    frames: frames.unwrap(),
                    ring,
                    calls,
                };
            }
        }
    }
}

/// What the tail must answer after the tiles reads `history`, one a
/// frame: the last `tail` of them, each tile and bit with a set cell at
/// one of them listed at every one of them.
fn expected(history: &[(u32, Entries)], tail: u32) -> (Vec<u32>, Ring) {
    let kept = &history[history.len().saturating_sub(tail as usize)..];
    let keys: BTreeSet<(u64, u32)> = kept
        .iter()
        .flat_map(|(_, entries)| entries.keys().copied())
        .collect();
    let ring = keys
        .into_iter()
        .map(|key| {
            let held = kept
                .iter()
                .map(|(frame, entries)| (*frame, entries.get(&key).copied().unwrap_or(EMPTY)))
                .collect();
            (key, held)
        })
        .collect();
    (kept.iter().map(|(frame, _)| *frame).collect(), ring)
}

fn first_difference(got: &Ring, want: &Ring) -> Option<String> {
    for (key, held) in want {
        match got.get(key) {
            None => return Some(format!("{key:?} missing, the tiles reads have {held:?}")),
            Some(found) if found != held => {
                return Some(format!("{key:?}: ring {found:?}, tiles reads {held:?}"));
            }
            Some(_) => {}
        }
    }
    got.keys()
        .find(|key| !want.contains_key(key))
        .map(|key| format!("{key:?} in the ring, in no tiles read: {:?}", got[key]))
}

fn placed(cells: &[[u32; 3]], origin: [u32; 3], offset: [u32; 3]) -> Vec<[u32; 3]> {
    cells
        .iter()
        .map(|cell| std::array::from_fn(|axis| origin[axis] + offset[axis] + cell[axis]))
        .collect()
}

/// Random soups on some bits of most tiles, and the ship on bit
/// `SHIP_BIT` of tile `SHIP_TILE`, as cells and words of plane 0.
fn starts(shape: Shape, seed: u64) -> Vec<([u32; 3], u32)> {
    let mut rng = Rng(seed);
    let mut words: BTreeMap<[u32; 3], u32> = BTreeMap::new();
    let inner = shape
        .side
        .iter()
        .map(|side| side - 2 * shape.wall)
        .min()
        .unwrap();
    for tile in 0..shape.tiles() {
        if rng.below(6) == 0 {
            continue;
        }
        let origin = shape.origin(tile);
        for bit in 0..32 {
            if rng.below(4) != 0 || (tile, bit) == (SHIP_TILE, SHIP_BIT) {
                continue;
            }
            let side = u32::try_from(2 + rng.below(3)).unwrap().min(inner);
            let permille = 250 + rng.below(450);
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
    for at in placed(&SHIP, shape.origin(SHIP_TILE), SHIP_AT) {
        *words.entry(at).or_default() |= 1 << SHIP_BIT;
    }
    words.into_iter().collect()
}

fn server_world(
    server: &mut Server<'_>,
    law: &str,
    (shape, tail): (Shape, Option<u32>),
    sparse: bool,
) -> (i64, Json) {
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
    (int_at(&made, "world"), made)
}

struct Seen {
    entries: usize,
    empty: usize,
    calls: usize,
}

fn ring_case(
    server: &mut Server<'_>,
    law: &str,
    (shape, tail): (Shape, u32),
    sparse: bool,
    seed: u64,
) -> Seen {
    let label = format!(
        "{} {:?}, tiles {:?}, wall {}, tail {tail}",
        if sparse { "sparse" } else { "dense" },
        shape.size,
        shape.side,
        shape.wall
    );
    let (world, made) = server_world(server, law, (shape, Some(tail)), sparse);
    assert_eq!(
        shown(made.get("tiles").unwrap()),
        shape.tiles_json(Some(tail)),
        "{label}"
    );
    served::write(server, world, 0, &starts(shape, seed));
    let none = tail_read(server, world, (shape, tail), 0);
    assert!(
        none.frames.is_empty() && none.ring.is_empty(),
        "{label}: the ring holds frames before any frame ran"
    );
    let mut history: Vec<(u32, Entries)> = Vec::new();
    let mut seen = Seen {
        entries: 0,
        empty: 0,
        calls: 0,
    };
    for frame in 1..=tail + 5 {
        step(server, world, 1);
        history.push((frame, tiles_read(server, world)));
        if frame == 2 || frame == tail + 5 {
            let read = tail_read(server, world, (shape, tail), 0);
            assert_eq!(read.frame, i64::from(frame), "{label}");
            let (frames, want) = expected(&history, tail);
            assert_eq!(
                read.frames.len(),
                (tail as usize).min(frame as usize),
                "{label}, frame {frame}: the ring holds min(tail, frames run) frames"
            );
            assert_eq!(read.frames, frames, "{label}, frame {frame}: the frames");
            if let Some(why) = first_difference(&read.ring, &want) {
                panic!("{label}, frame {frame}: {why}");
            }
            seen.entries = read.ring.len();
            seen.calls += read.calls;
            seen.empty = read
                .ring
                .values()
                .flatten()
                .filter(|(_, numbers)| *numbers == EMPTY)
                .count();
        }
    }
    let read = tail_read(server, world, (shape, tail), 0);
    let ship = read
        .ring
        .get(&(SHIP_TILE, SHIP_BIT))
        .unwrap_or_else(|| panic!("{label}: the ship is not in the ring"));
    assert!(
        ship.iter().all(|(_, numbers)| numbers.count > 0),
        "{label}: the ship has no cell at a frame of the ring: {ship:?}"
    );
    let keys: Vec<(u64, u32)> = read.ring.keys().copied().collect();
    let middle = keys[keys.len() / 2];
    let later = tail_read(server, world, (shape, tail), entry_index(middle));
    let want: Ring = read
        .ring
        .range(middle..)
        .map(|(key, held)| (*key, held.clone()))
        .collect();
    assert_eq!(later.ring, want, "{label}: a read from cursor {middle:?}");
    println!(
        "{label}: after {} frames, each followed by a tiles read, the tail read answers frames {:?} and {} tiles and bits equal to the last {tail} tiles reads, {} of their records with no cell; {} calls",
        tail + 5,
        read.frames,
        seen.entries,
        seen.empty,
        seen.calls
    );
    seen
}

#[test]
fn t1_the_ring_equals_the_tiles_reads_of_the_last_frames() {
    let Some(host) = device("survey_tail t1") else {
        return;
    };
    let mut server = Server::new(Some(&host));
    let law = quoted(&law_text(&mut server));
    let dense = Shape {
        size: [64, 64, 32],
        side: [16, 16, 16],
        wall: 1,
    };
    let sparse = Shape {
        size: [64, 64, 64],
        side: [16, 16, 16],
        wall: 1,
    };
    assert!(
        bricked(&host, sparse.size),
        "a sparse world of {:?} has no brick plan at width {}",
        sparse.size,
        host.width()
    );
    let mut empty = 0;
    for (tail, seed) in [(3, 0x7b11), (7, 0x7b12)] {
        empty += ring_case(&mut server, &law, (dense, tail), false, seed).empty;
        empty += ring_case(&mut server, &law, (sparse, tail), true, seed + 16).empty;
    }
    assert!(
        empty > 0,
        "no tile and bit lost its last cell or gained its first within a ring"
    );
}

fn tail_of(server: &mut Server<'_>, world: i64, shape: Shape, tail: u32) -> (Vec<u32>, Ring) {
    let read = tail_read(server, world, (shape, tail), 0);
    (read.frames, read.ring)
}

fn saved_file(dir: &Path, name: &str) -> PathBuf {
    let wanted = format!("{name}.grit");
    let mut stack = vec![dir.to_path_buf()];
    while let Some(at) = stack.pop() {
        for entry in std::fs::read_dir(&at).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else if path.file_name().and_then(|held| held.to_str()) == Some(&wanted) {
                return path;
            }
        }
    }
    panic!("no file {wanted} under {}", dir.display());
}

fn kept_case(host: &Host, sparse: bool) {
    let scratch = Scratch::new(if sparse { "tail-sparse" } else { "tail-dense" });
    let dir = scratch.dir();
    let options = Options {
        dir: Some(dir.clone()),
        memory: None,
    };
    let shape = if sparse {
        Shape {
            size: [64, 64, 64],
            side: [16, 16, 16],
            wall: 1,
        }
    } else {
        Shape {
            size: [32, 32, 16],
            side: [16, 16, 8],
            wall: 1,
        }
    };
    let tail = 4;
    let label = if sparse { "sparse" } else { "dense" };
    let (world, ring, later) = {
        let mut server = Server::with(Some(host), &options).unwrap();
        let law = quoted(&law_text(&mut server));
        let (world, _) = server_world(&mut server, &law, (shape, Some(tail)), sparse);
        served::write(&mut server, world, 0, &starts(shape, 0x7b21));
        step(&mut server, world, 6);
        let ring = tail_of(&mut server, world, shape, tail);
        assert_eq!(ring.0, vec![3, 4, 5, 6], "{label}");
        assert!(!ring.1.is_empty(), "{label}: an empty ring");
        ok(
            &mut server,
            "grit_world_save",
            &format!("{{\"world\":{world},\"name\":\"tailed\"}}"),
        );
        let (_, edge) = grit::branch::format::fetch_with(&saved_file(&dir, "tailed")).unwrap();
        let tiles = edge.absorb.and_then(|absorb| absorb.tiles()).unwrap();
        assert_eq!(tiles.tail(), Some(tail), "{label}: the file's tail");
        assert_eq!(
            edge.tail.len() as u64,
            u64::from(tail) * (1 + shape.tiles() * 32 * 8),
            "{label}: the file's ring words"
        );
        let opened = ok(&mut server, "grit_world_open", "{\"name\":\"tailed\"}");
        assert_eq!(
            shown(opened.get("tiles").unwrap()),
            shape.tiles_json(Some(tail)),
            "{label}"
        );
        let reopened = int_at(&opened, "world");
        let forked = ok(
            &mut server,
            "grit_world_fork",
            &format!("{{\"world\":{world}}}"),
        );
        let twin = int_at(&forked, "world");
        let (blank, _) = server_world(&mut server, &law, (shape, Some(tail)), sparse);
        assert!(tail_of(&mut server, blank, shape, tail).0.is_empty());
        ok(
            &mut server,
            "grit_world_restore",
            &format!("{{\"world\":{blank},\"from\":{world}}}"),
        );
        for (name, other) in [("opened", reopened), ("forked", twin), ("restored", blank)] {
            assert!(
                tail_of(&mut server, other, shape, tail) == ring,
                "{label}, {name}: the ring"
            );
        }
        step(&mut server, world, 3);
        let later = tail_of(&mut server, world, shape, tail);
        assert_eq!(later.0, vec![6, 7, 8, 9], "{label}");
        for (name, other) in [("opened", reopened), ("forked", twin), ("restored", blank)] {
            step(&mut server, other, 3);
            assert!(
                tail_of(&mut server, other, shape, tail) == later,
                "{label}, {name}: the ring after 3 more frames"
            );
        }
        let (other, _) = server_world(&mut server, &law, (shape, Some(tail + 1)), sparse);
        let unlike = no(
            &mut server,
            "grit_world_restore",
            &format!("{{\"world\":{other},\"from\":{world}}}"),
        );
        assert_eq!(text_at(&unlike, "code"), "unlike", "{}", shown(&unlike));
        (world, ring, later)
    };
    let mut again = Server::with(Some(host), &options).unwrap();
    let opened = ok(
        &mut again,
        "grit_world_open",
        &format!("{{\"name\":\"world-{world}\",\"budget_ms\":600000}}"),
    );
    let rebuilt = int_at(&opened, "world");
    assert!(
        tail_of(&mut again, rebuilt, shape, tail) == later,
        "{label}, restart: the ring"
    );
    println!(
        "{label} {:?}, tiles {:?}, tail {tail}: the ring of frames {:?}, {} tiles and bits, equal after save and open, fork and restore; frames {:?} equal after 3 more frames on each and after a restart",
        shape.size,
        shape.side,
        ring.0,
        ring.1.len(),
        later.0
    );
}

#[test]
fn t2_the_ring_survives_save_open_fork_restore_and_a_restart() {
    let Some(host) = device("survey_tail t2") else {
        return;
    };
    kept_case(&host, false);
    let size = [64, 64, 64];
    assert!(
        bricked(&host, size),
        "a sparse world of {size:?} has no brick plan at width {}",
        host.width()
    );
    kept_case(&host, true);
}

#[test]
fn t3_misuse_is_refused_by_code_and_field() {
    let Some(host) = device("survey_tail t3") else {
        return;
    };
    let mut server = Server::new(Some(&host));
    let law = quoted(&law_text(&mut server));
    let shape = Shape {
        size: [32, 32, 16],
        side: [16, 16, 8],
        wall: 1,
    };
    for tail in [0, 65, 1000] {
        let why = no(
            &mut server,
            "grit_world_create",
            &format!(
                "{{\"wide\":32,\"deep\":32,\"tall\":16,\"law\":{law},\"alternate\":[0,1],\"tiles\":{}}}",
                shape.tiles_json(Some(tail))
            ),
        );
        assert_eq!(text_at(&why, "code"), "tiles_tail", "{}", shown(&why));
        assert_eq!(text_at(&why, "field"), "$.tiles.tail");
        assert_eq!(int_at(&why, "limit"), 64);
    }
    let (plain, _) = server_world(&mut server, &law, (shape, None), false);
    let without = no(
        &mut server,
        "grit_world_read",
        &format!("{{\"world\":{plain},\"form\":\"tail\"}}"),
    );
    assert_eq!(
        text_at(&without, "code"),
        "read_form",
        "{}",
        shown(&without)
    );
    assert_eq!(text_at(&without, "field"), "$.form");
    let made = ok(
        &mut server,
        "grit_world_create",
        &format!("{{\"wide\":32,\"deep\":32,\"tall\":16,\"law\":{law},\"alternate\":[0,1]}}"),
    );
    let untiled = int_at(&made, "world");
    let none = no(
        &mut server,
        "grit_world_read",
        &format!("{{\"world\":{untiled},\"form\":\"tail\"}}"),
    );
    assert_eq!(text_at(&none, "code"), "read_form", "{}", shown(&none));
    let (tailed, _) = server_world(&mut server, &law, (shape, Some(2)), false);
    for (field, value) in [
        ("from", "[0,0,0]"),
        ("to", "[1,1,1]"),
        ("plane", "0"),
        ("current", "true"),
        ("bits", "[0]"),
    ] {
        let boxed = no(
            &mut server,
            "grit_world_read",
            &format!("{{\"world\":{tailed},\"form\":\"tail\",\"{field}\":{value}}}"),
        );
        assert_eq!(text_at(&boxed, "code"), "read_form", "{}", shown(&boxed));
        assert_eq!(text_at(&boxed, "field"), format!("$.{field}"));
    }
    let past = no(
        &mut server,
        "grit_world_read",
        &format!(
            "{{\"world\":{tailed},\"form\":\"tail\",\"cursor\":{}}}",
            8 * 32 + 1
        ),
    );
    assert_eq!(text_at(&past, "code"), "outside", "{}", shown(&past));
    assert_eq!(int_at(&past, "limit"), 8 * 32);
    let described = ok(&mut server, "grit_describe", "{}");
    let codes = shown(described.get("codes").unwrap());
    for code in ["tiles_tail", "read_form"] {
        assert!(
            codes.contains(&format!("\"{code}\"")),
            "describe lacks {code}"
        );
    }
    let limits = described.get("limits").unwrap();
    assert_eq!(int_at(limits, "tiles_tail_most"), 64);
    assert!(text_at(limits, "tiles_tail").contains("frame mod p"));
    println!(
        "t3: tails 0, 65 and 1000 refused as tiles_tail with limit 64; form tail on a world without a tail or without tiles, and with from, to, plane, current or bits, refused as read_form; a cursor past 256 entries as outside"
    );
}

fn library_world<'host>(
    host: &'host Host,
    law: &grit::law::Law,
    size: [u32; 3],
    tiles: Tiles,
) -> World<'host> {
    World::create_law_absorbing(
        host,
        law,
        &Made {
            rule: law.name(),
            params: &[],
            size,
            sparse: false,
            slots: None,
        },
        Stepping::Listed,
        Some(Absorb::tiled(tiles)),
    )
    .unwrap()
}

#[test]
fn t4_a_frame_is_priced_with_the_records_it_writes() {
    let Some(host) = device("survey_tail t4") else {
        return;
    };
    let law = learned_law(&rule(), true, &tables());
    let size = [64, 64, 32];
    let tiles = Tiles::fitted([16, 16, 8], 2, size).unwrap();
    let tailed = tiles.with_tail(5).unwrap();
    assert_eq!(tiles.with_tail(0), None);
    assert_eq!(tiles.with_tail(65), None);
    let cells = model::cells_of(size) as u64;
    let walls = tiles.walls(size);
    let records = tiles.count(size) * 32;
    let plain = library_world(&host, &law, size, tiles);
    let ringed = library_world(&host, &law, size, tailed);
    assert_eq!(tools::world_frame_cells(&plain), cells + walls);
    assert_eq!(tools::world_frame_cells(&ringed), cells + walls + records);
    assert_eq!(tools::tail_records(size, Some(Absorb::tiled(tiles))), 0);
    assert_eq!(
        tools::tail_records(size, Some(Absorb::tiled(tailed))),
        records
    );
    assert_eq!(ringed.tail_slots(), 5);
    assert_eq!(
        ringed.tail_words() as u64,
        8 + 5 * (1 + records * 8),
        "the ring's words: head, stamps and slots"
    );
    println!(
        "t4 dense {size:?}, tiles [16,16,8], wall 2, tail 5: a frame is priced as {cells} cells plus {walls} wall cells plus {records} records; the ring keeps {} words",
        ringed.tail_words()
    );
}
