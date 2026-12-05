#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

mod common;
#[path = "world_absorb/model.rs"]
mod model;
#[path = "law_parallel/pinned.rs"]
#[allow(dead_code)]
mod pinned;
#[path = "world_absorb/served.rs"]
mod served;

use std::collections::BTreeMap;

use common::device;

use grit::Host;
use grit::compact::Plan;
use grit::sand::Grid;
use grit::serve3::{Server, tools};
use grit::sweep;
use grit::wire::{Json, written as shown};

use model::Rng;
use pinned::{Counted, LONG, moore};
use served::{int_at, no, ok, quoted, step, text_at};

const BORN: u32 = 1 << 6;
const KEPT: u32 = (1 << 3) | (1 << 4) | (1 << 5) | (1 << 9);

const PUFFER: [[u32; 3]; 20] = [
    [0, 0, 1],
    [0, 0, 2],
    [0, 1, 1],
    [0, 1, 2],
    [0, 2, 1],
    [0, 2, 2],
    [1, 2, 0],
    [1, 2, 3],
    [1, 3, 0],
    [1, 3, 3],
    [1, 6, 0],
    [1, 6, 1],
    [1, 6, 2],
    [1, 6, 3],
    [2, 3, 0],
    [2, 3, 3],
    [2, 6, 0],
    [2, 6, 1],
    [2, 6, 2],
    [2, 6, 3],
];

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

/// MurmurHash3's finaliser, written here apart from the server's.
fn fmix32(mut h: u32) -> u32 {
    h ^= h >> 16;
    h = h.wrapping_mul(0x85eb_ca6b);
    h ^= h >> 13;
    h = h.wrapping_mul(0xc2b2_ae35);
    h ^= h >> 16;
    h
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Numbers {
    count: u32,
    least: [u32; 3],
    most: [u32; 3],
    hash: u32,
}

type Entries = BTreeMap<(u64, u32), Numbers>;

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

    fn tile_of(&self, at: [u32; 3]) -> u64 {
        let lattice = self.lattice();
        let t: [u64; 3] = std::array::from_fn(|axis| u64::from(at[axis] / self.side[axis]));
        (t[2] * u64::from(lattice[1]) + t[1]) * u64::from(lattice[0]) + t[0]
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

    fn tiles_json(&self) -> String {
        format!(
            "{{\"side\":[{},{},{}],\"wall\":{}}}",
            self.side[0], self.side[1], self.side[2], self.wall
        )
    }
}

/// The numbers of every tile and bit with a set cell, computed on the host
/// from the words of one plane, x fastest, then y, then z.
fn host_numbers(shape: Shape, words: &[u32]) -> Entries {
    let size = shape.size;
    let mut cells: BTreeMap<(u64, u32), Vec<[u32; 3]>> = BTreeMap::new();
    for (index, &word) in words.iter().enumerate() {
        if word == 0 {
            continue;
        }
        let at = model::point_of(size, index);
        let tile = shape.tile_of(at);
        let local: [u32; 3] = std::array::from_fn(|axis| at[axis] % shape.side[axis]);
        for bit in 0..32 {
            if (word >> bit) & 1 == 1 {
                cells.entry((tile, bit)).or_default().push(local);
            }
        }
    }
    cells
        .into_iter()
        .map(|(key, list)| {
            let mut least = [u32::MAX; 3];
            let mut most = [0; 3];
            for cell in &list {
                for axis in 0..3 {
                    least[axis] = least[axis].min(cell[axis]);
                    most[axis] = most[axis].max(cell[axis]);
                }
            }
            let hash = list.iter().fold(0_u32, |sum, cell| {
                let d: [u32; 3] = std::array::from_fn(|axis| cell[axis] - least[axis]);
                sum.wrapping_add(fmix32(d[0] | (d[1] << 10) | (d[2] << 20)))
            });
            let count = u32::try_from(list.len()).unwrap();
            (
                key,
                Numbers {
                    count,
                    least,
                    most,
                    hash,
                },
            )
        })
        .collect()
}

fn triple(held: &Json) -> [u32; 3] {
    let list = held.list().unwrap();
    assert_eq!(list.len(), 3, "{}", shown(held));
    std::array::from_fn(|axis| u32::try_from(list[axis].int().unwrap()).unwrap())
}

struct Read {
    entries: Entries,
    plane: i64,
    calls: usize,
}

/// Every entry of the tiles read, page by page; checks the order, the
/// count `listed` names, the paging and the tiles the answer describes.
fn tiles_read(server: &mut Server<'_>, world: i64, shape: Shape, more: &str) -> Read {
    let mut entries = Entries::new();
    let mut cursor = 0_i64;
    let mut last: Option<(u64, u32)> = None;
    let mut plane = None;
    let mut calls = 0;
    loop {
        let got = ok(
            server,
            "grit_world_read",
            &format!("{{\"world\":{world},\"form\":\"tiles\",\"cursor\":{cursor}{more}}}"),
        );
        calls += 1;
        assert_eq!(text_at(&got, "form"), "tiles");
        assert_eq!(int_at(&got, "cursor"), cursor);
        let here = int_at(&got, "plane");
        assert_eq!(
            *plane.get_or_insert(here),
            here,
            "the plane moved between pages"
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
            assert_eq!(entry.len(), 6);
            let tile = u64::try_from(entry[0].int().unwrap()).unwrap();
            let bit = u32::try_from(entry[1].int().unwrap()).unwrap();
            assert!(bit < 32);
            assert!(tile < shape.tiles());
            let key = (tile, bit);
            assert!(
                i64::try_from(tile * 32 + u64::from(bit)).unwrap() >= cursor,
                "entry {key:?} before the cursor {cursor}"
            );
            assert!(
                last.is_none_or(|last| key > last),
                "entries out of order at {key:?}"
            );
            last = Some(key);
            let numbers = Numbers {
                count: u32::try_from(entry[2].int().unwrap()).unwrap(),
                least: triple(&entry[3]),
                most: triple(&entry[4]),
                hash: u32::try_from(entry[5].int().unwrap()).unwrap(),
            };
            assert!(entries.insert(key, numbers).is_none(), "{key:?} twice");
        }
        match got.get("next") {
            Some(next) => {
                let next = next.int().unwrap();
                let (tile, bit) = last.unwrap();
                assert!(
                    next > i64::try_from(tile * 32 + u64::from(bit)).unwrap(),
                    "next {next} does not follow the last entry listed"
                );
                assert!(!listed.is_empty());
                cursor = next;
            }
            None => {
                assert_eq!(
                    int_at(&got, "listed"),
                    i64::try_from(entries.len()).unwrap(),
                    "listed is not the number of entries"
                );
                return Read {
                    entries,
                    plane: plane.unwrap(),
                    calls,
                };
            }
        }
    }
}

fn decoded(text: &str) -> Vec<u8> {
    let value = |byte: u8| -> u32 {
        match byte {
            b'A'..=b'Z' => u32::from(byte - b'A'),
            b'a'..=b'z' => u32::from(byte - b'a') + 26,
            b'0'..=b'9' => u32::from(byte - b'0') + 52,
            b'+' => 62,
            b'/' => 63,
            _ => panic!("not base64: {byte}"),
        }
    };
    let mut out = Vec::new();
    for chunk in text.as_bytes().chunks(4) {
        let pads = chunk.iter().filter(|byte| **byte == b'=').count();
        let mut joined = 0_u32;
        for &byte in chunk {
            joined <<= 6;
            if byte != b'=' {
                joined |= value(byte);
            }
        }
        let bytes = joined.to_be_bytes();
        out.extend_from_slice(&bytes[1..4 - pads]);
    }
    out
}

fn encoded(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let held = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let joined = (u32::from(held[0]) << 16) | (u32::from(held[1]) << 8) | u32::from(held[2]);
        for at in 0..4 {
            if at <= chunk.len() {
                out.push(char::from(TABLE[((joined >> (18 - 6 * at)) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Every word of one plane, read back with page reads of whole layers;
/// `which` is `"current":true` or `"plane":p`.
fn page_words(server: &mut Server<'_>, world: i64, size: [u32; 3], which: &str) -> Vec<u32> {
    let layer = size[0] * size[1];
    let per = ((1_u32 << 16) / layer).max(1);
    let mut words = Vec::with_capacity(model::cells_of(size));
    let mut z = 0;
    while z < size[2] {
        let top = (z + per).min(size[2]) - 1;
        let got = ok(
            server,
            "grit_world_read",
            &format!(
                "{{\"world\":{world},{which},\"form\":\"page\",\"from\":[0,0,{z}],\"to\":[{},{},{top}],\"budget_ms\":{LONG}}}",
                size[0] - 1,
                size[1] - 1
            ),
        );
        let bytes = decoded(&text_at(&got, "data"));
        assert_eq!(bytes.len(), 4 * (layer * (top - z + 1)) as usize);
        words.extend(
            bytes
                .chunks(4)
                .map(|four| u32::from_le_bytes([four[0], four[1], four[2], four[3]])),
        );
        z = top + 1;
    }
    words
}

fn page_write(server: &mut Server<'_>, world: i64, size: [u32; 3], words: &[u32]) {
    let layer = (size[0] * size[1]) as usize;
    let per = ((1_usize << 16) / layer).max(1);
    for (at, slab) in words.chunks(per * layer).enumerate() {
        let z = at * per;
        let top = z + slab.len() / layer - 1;
        let bytes: Vec<u8> = slab.iter().flat_map(|word| word.to_le_bytes()).collect();
        ok(
            server,
            "grit_world_write",
            &format!(
                "{{\"world\":{world},\"form\":\"page\",\"from\":[0,0,{z}],\"to\":[{},{},{top}],\"data\":\"{}\",\"budget_ms\":{LONG}}}",
                size[0] - 1,
                size[1] - 1,
                encoded(&bytes)
            ),
        );
    }
}

fn server_world(server: &mut Server<'_>, law: &str, shape: Shape, sparse: bool) -> i64 {
    let made = ok(
        server,
        "grit_world_create",
        &format!(
            "{{\"wide\":{},\"deep\":{},\"tall\":{},\"law\":{law},\"alternate\":[0,1],\"tiles\":{},\"sparse\":{sparse},\"budget_ms\":{LONG}}}",
            shape.size[0],
            shape.size[1],
            shape.size[2],
            shape.tiles_json()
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

fn first_difference(got: &Entries, want: &Entries) -> Option<String> {
    for (key, numbers) in want {
        match got.get(key) {
            None => return Some(format!("{key:?} missing, the host has {numbers:?}")),
            Some(found) if found != numbers => {
                return Some(format!("{key:?}: device {found:?}, host {numbers:?}"));
            }
            Some(_) => {}
        }
    }
    got.keys().find(|key| !want.contains_key(key)).map(|key| {
        format!(
            "{key:?} listed, but the host finds no set cell: {:?}",
            got[key]
        )
    })
}

/// Compares the tiles read against the host's numbers from a page read of
/// the same plane, for every tile and bit.
fn compared(server: &mut Server<'_>, world: i64, shape: Shape, label: &str) -> Entries {
    let read = tiles_read(server, world, shape, "");
    let words = page_words(server, world, shape.size, "\"current\":true");
    let want = host_numbers(shape, &words);
    if let Some(why) = first_difference(&read.entries, &want) {
        panic!("{label}: {why}");
    }
    let current = tiles_read(server, world, shape, ",\"current\":true");
    assert_eq!(
        current.plane, read.plane,
        "{label}: current against the default"
    );
    assert_eq!(
        current.entries, read.entries,
        "{label}: current against the default"
    );
    read.entries
}

/// Random starts on all 32 bits of most tiles: soups near the middle of a
/// tile, and ships and puffers turned by a random axis order and mirror
/// where the tile has room for them; some tiles and bits stay empty.
fn starts(shape: Shape, seed: u64) -> Vec<u32> {
    let mut rng = Rng(seed);
    let mut words = vec![0_u32; model::cells_of(shape.size)];
    let inner = shape
        .side
        .iter()
        .map(|side| side - 2 * shape.wall)
        .min()
        .unwrap();
    for tile in 0..shape.tiles() {
        if rng.below(8) == 0 {
            continue;
        }
        let origin = shape.origin(tile);
        for bit in 0..32 {
            let kind = rng.below(10);
            if kind == 0 {
                continue;
            }
            let cells: Vec<[u32; 3]> = if kind == 1 && inner >= 12 {
                let seed: &[[u32; 3]] = if rng.below(2) == 0 { &SHIP } else { &PUFFER };
                turned(&mut rng, seed)
            } else {
                let side = u32::try_from(2 + rng.below(3)).unwrap().min(inner);
                let permille = 200 + rng.below(500);
                let mut out = Vec::new();
                for z in 0..side {
                    for y in 0..side {
                        for x in 0..side {
                            if rng.below(1000) < permille {
                                out.push([x, y, z]);
                            }
                        }
                    }
                }
                out
            };
            if cells.is_empty() {
                continue;
            }
            let extent: [u32; 3] =
                std::array::from_fn(|axis| cells.iter().map(|cell| cell[axis]).max().unwrap() + 1);
            let room: [u32; 3] =
                std::array::from_fn(|axis| shape.side[axis] - 2 * shape.wall - extent[axis]);
            let offset: [u32; 3] = std::array::from_fn(|axis| {
                shape.wall + u32::try_from(rng.below(u64::from(room[axis]) + 1)).unwrap()
            });
            for cell in cells {
                let at: [u32; 3] =
                    std::array::from_fn(|axis| origin[axis] + offset[axis] + cell[axis]);
                words[model::index_of(shape.size, at)] |= 1 << bit;
            }
        }
    }
    words
}

fn turned(rng: &mut Rng, shape: &[[u32; 3]]) -> Vec<[u32; 3]> {
    let orders = [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ];
    let order = orders[rng.below(6) as usize];
    let mirror = [rng.below(2) == 1, rng.below(2) == 1, rng.below(2) == 1];
    let moved: Vec<[i64; 3]> = shape
        .iter()
        .map(|cell| {
            std::array::from_fn(|axis| {
                let at = i64::from(cell[order[axis]]);
                if mirror[axis] { -at } else { at }
            })
        })
        .collect();
    let low: [i64; 3] =
        std::array::from_fn(|axis| moved.iter().map(|cell| cell[axis]).min().unwrap());
    moved
        .iter()
        .map(|cell| std::array::from_fn(|axis| u32::try_from(cell[axis] - low[axis]).unwrap()))
        .collect()
}

struct Seen {
    entries: usize,
    died: usize,
    kept: usize,
    moved: usize,
}

fn tally_case(server: &mut Server<'_>, law: &str, shape: Shape, sparse: bool, seed: u64) -> Seen {
    let label = format!(
        "{} {:?}, tiles {:?}, wall {}",
        if sparse { "sparse" } else { "dense" },
        shape.size,
        shape.side,
        shape.wall
    );
    let world = server_world(server, law, shape, sparse);
    page_write(server, world, shape.size, &starts(shape, seed));
    let start = compared(server, world, shape, &format!("{label}, frame 0"));
    assert!(!start.is_empty());
    let empty = shape.tiles() * 32 - start.len() as u64;
    assert!(empty > 0, "{label}: every tile and bit holds a start");
    let mut frame = 0;
    let mut last = start.clone();
    let mut seen = Seen {
        entries: start.len(),
        died: 0,
        kept: 0,
        moved: 0,
    };
    for frames in [1, 1, 6, 22] {
        step(server, world, frames);
        frame += frames;
        let now = compared(server, world, shape, &format!("{label}, frame {frame}"));
        let odd = tiles_read(server, world, shape, "");
        assert_eq!(
            odd.plane,
            i64::from(frame % 2),
            "{label}: the default plane at frame {frame}"
        );
        seen.entries += now.len();
        for (key, before) in &last {
            match now.get(key) {
                None => seen.died += 1,
                Some(after) if after == before => seen.kept += 1,
                Some(after)
                    if after.count == before.count
                        && after.hash == before.hash
                        && after.least != before.least =>
                {
                    seen.moved += 1;
                }
                Some(_) => {}
            }
        }
        last = now;
    }
    let other = 1 - frame % 2;
    let read = tiles_read(server, world, shape, &format!(",\"plane\":{other}"));
    assert_eq!(read.plane, i64::from(other));
    let words = page_words(server, world, shape.size, &format!("\"plane\":{other}"));
    if let Some(why) = first_difference(&read.entries, &host_numbers(shape, &words)) {
        panic!("{label}, plane {other} at frame {frame}: {why}");
    }
    println!(
        "{label}: {} entries over frames 0, 1, 2, 8 and 30 equal to the host's, {} empty tiles and bits at frame 0; between checks {} died, {} stood still, {} moved with count and hash kept",
        seen.entries, empty, seen.died, seen.kept, seen.moved
    );
    seen
}

#[test]
fn t1_every_tile_and_bit_equals_the_numbers_the_host_makes_from_the_cells() {
    let Some(host) = device("survey_tally t1") else {
        return;
    };
    let mut server = Server::new(Some(&host));
    let law = quoted(&law_text(&mut server));
    let mut total = Seen {
        entries: 0,
        died: 0,
        kept: 0,
        moved: 0,
    };
    let dense = [
        (
            Shape {
                size: [64, 64, 32],
                side: [16, 16, 8],
                wall: 1,
            },
            0x7a11,
        ),
        (
            Shape {
                size: [128, 64, 64],
                side: [32, 32, 16],
                wall: 3,
            },
            0x7a12,
        ),
    ];
    let sparse = [
        (
            Shape {
                size: [64, 64, 64],
                side: [32, 32, 32],
                wall: 2,
            },
            0x7a13,
        ),
        (
            Shape {
                size: [64, 128, 64],
                side: [8, 8, 8],
                wall: 1,
            },
            0x7a14,
        ),
    ];
    for (shape, seed) in dense {
        let seen = tally_case(&mut server, &law, shape, false, seed);
        total.entries += seen.entries;
        total.died += seen.died;
        total.kept += seen.kept;
        total.moved += seen.moved;
    }
    for (shape, seed) in sparse {
        assert!(
            bricked(&host, shape.size),
            "a sparse world of {:?} has no brick plan at width {}",
            shape.size,
            host.width()
        );
        let seen = tally_case(&mut server, &law, shape, true, seed);
        total.entries += seen.entries;
        total.died += seen.died;
        total.kept += seen.kept;
        total.moved += seen.moved;
    }
    assert!(total.died > 0, "no start died");
    assert!(total.kept > 0, "no start stood still");
    assert!(
        total.moved > 0,
        "no start moved its box with count and hash kept"
    );
}

#[test]
fn t2_a_uniform_brick_counts_every_cell() {
    let Some(host) = device("survey_tally t2") else {
        return;
    };
    let mut server = Server::new(Some(&host));
    let law = quoted(&law_text(&mut server));
    let shape = Shape {
        size: [128, 128, 64],
        side: [64, 64, 64],
        wall: 2,
    };
    assert!(bricked(&host, shape.size));
    let world = server_world(&mut server, &law, shape, true);
    let mut words = vec![0_u32; model::cells_of(shape.size)];
    for z in 16..48 {
        for y in 16..48 {
            for x in 80..112 {
                words[model::index_of(shape.size, [x, y, z])] = 0xa5a5_0f0f;
            }
        }
    }
    page_write(&mut server, world, shape.size, &words);
    let got = compared(&mut server, world, shape, "a filled block, frame 0");
    let bits = 0xa5a5_0f0f_u32.count_ones() as usize;
    assert_eq!(got.len(), bits);
    for numbers in got.values() {
        assert_eq!(numbers.count, 32 * 32 * 32);
        assert_eq!(numbers.least, [16, 16, 16]);
        assert_eq!(numbers.most, [47, 47, 47]);
    }
    step(&mut server, world, 1);
    compared(&mut server, world, shape, "a filled block, frame 1");
    println!(
        "t2 sparse {:?}: a filled block of {bits} bits read as the host's at frames 0 and 1",
        shape.size
    );
}

fn placed(cells: &[[u32; 3]], origin: [u32; 3], at: [u32; 3], order: [usize; 3]) -> Vec<[u32; 3]> {
    cells
        .iter()
        .map(|cell| std::array::from_fn(|axis| origin[axis] + at[axis] + cell[order[axis]]))
        .collect()
}

fn translation_case(server: &mut Server<'_>, law: &str, sparse: bool) {
    let shape = Shape {
        size: [128, 128, 64],
        side: [64, 64, 64],
        wall: 2,
    };
    let label = if sparse { "sparse" } else { "dense" };
    let world = server_world(server, law, shape, sparse);
    let straight = [0, 1, 2];
    let swapped = [2, 1, 0];
    let mut cells: Vec<([u32; 3], u32)> = Vec::new();
    for (tile, bit, at, order, seed) in [
        (0_u64, 4_u32, [20, 10, 30], straight, &SHIP[..]),
        (1, 4, [41, 25, 9], straight, &SHIP[..]),
        (2, 9, [30, 15, 25], swapped, &SHIP[..]),
        (3, 0, [30, 10, 30], straight, &PUFFER[..]),
    ] {
        for cell in placed(seed, shape.origin(tile), at, order) {
            cells.push((cell, 1 << bit));
        }
    }
    served::write(server, world, 0, &cells);
    let start = compared(server, world, shape, &format!("{label} seeds, frame 0"));
    assert_eq!(start.len(), 4, "{start:?}");
    step(server, world, 2);
    let two = compared(server, world, shape, &format!("{label} seeds, frame 2"));
    let ship = |entries: &Entries, tile: u64, bit: u32| entries[&(tile, bit)];
    let (first, second, third) = (ship(&two, 0, 4), ship(&two, 1, 4), ship(&two, 2, 9));
    assert_eq!(first.count, second.count, "{label}: the ships' counts");
    assert_eq!(first.hash, second.hash, "{label}: the ships' hashes");
    for (tile, bit) in [(0, 4), (1, 4), (2, 9)] {
        let before = ship(&start, tile, bit);
        let after = ship(&two, tile, bit);
        assert_eq!(after.count, before.count, "{label}: tile {tile}");
        assert_eq!(
            after.hash, before.hash,
            "{label}: tile {tile}: the hash after 2 frames"
        );
        let up = |corner: [u32; 3]| [corner[0], corner[1] + 1, corner[2]];
        assert_eq!(
            after.least,
            up(before.least),
            "{label}: tile {tile}: the least corner"
        );
        assert_eq!(
            after.most,
            up(before.most),
            "{label}: tile {tile}: the greatest corner"
        );
    }
    assert_eq!(third.count, first.count);
    step(server, world, 26);
    let late = compared(server, world, shape, &format!("{label} seeds, frame 28"));
    let (begun, now) = (ship(&start, 3, 0), ship(&late, 3, 0));
    assert!(
        now.most[1] - now.least[1] > begun.most[1] - begun.least[1],
        "{label}: the puffer's box did not grow along y: {begun:?} then {now:?}"
    );
    assert_ne!(now.count, begun.count, "{label}: the puffer's count");
    println!(
        "t3 {label}: the c/2 ship keeps count {} and hash {} and moves 1 cell along +y in 2 frames in three tiles, one turned; the p28 puffer goes from {} cells in y {}..{} to {} cells in y {}..{} in 28 frames",
        first.count,
        first.hash,
        begun.count,
        begun.least[1],
        begun.most[1],
        now.count,
        now.least[1],
        now.most[1]
    );
}

#[test]
fn t3_a_ship_moves_its_box_and_keeps_its_hash_and_a_puffer_grows() {
    let Some(host) = device("survey_tally t3") else {
        return;
    };
    let mut server = Server::new(Some(&host));
    let law = quoted(&law_text(&mut server));
    translation_case(&mut server, &law, false);
    assert!(bricked(&host, [128, 128, 64]));
    translation_case(&mut server, &law, true);
}

#[test]
fn t4_many_windows_and_pages_list_every_entry_in_order() {
    let Some(host) = device("survey_tally t4") else {
        return;
    };
    let mut server = Server::new(Some(&host));
    let law = quoted(&law_text(&mut server));
    let shape = Shape {
        size: [256, 128, 128],
        side: [8, 8, 8],
        wall: 1,
    };
    let world = server_world(&mut server, &law, shape, false);
    let mut rng = Rng(0x7a44);
    let mut words = vec![0_u32; model::cells_of(shape.size)];
    for (index, word) in words.iter_mut().enumerate() {
        let at = model::point_of(shape.size, index);
        let tile = shape.tile_of(at);
        let inside = (0..3).all(|axis| {
            let local = at[axis] % shape.side[axis];
            local >= shape.wall && local < shape.side[axis] - shape.wall
        });
        if inside && tile % 7 != 3 && rng.below(1000) < 300 {
            *word = u32::try_from(rng.next() & 0xffff_ffff).unwrap() | 1;
        }
    }
    page_write(&mut server, world, shape.size, &words);
    let mut calls = 0;
    for frames in [0, 1] {
        if frames > 0 {
            step(&mut server, world, frames);
        }
        let read = tiles_read(&mut server, world, shape, "");
        let back = page_words(&mut server, world, shape.size, "\"current\":true");
        if let Some(why) = first_difference(&read.entries, &host_numbers(shape, &back)) {
            panic!("frame {frames}: {why}");
        }
        assert!(read.calls > 1, "one call listed every entry");
        calls += read.calls;
        let middle = read.entries.keys().nth(read.entries.len() / 2).unwrap();
        let cursor = middle.0 * 32 + u64::from(middle.1);
        let tail = ok(
            &mut server,
            "grit_world_read",
            &format!("{{\"world\":{world},\"form\":\"tiles\",\"cursor\":{cursor}}}"),
        );
        let first = tail.get("entries").and_then(Json::list).unwrap()[0]
            .list()
            .unwrap();
        assert_eq!(
            (first[0].int().unwrap(), first[1].int().unwrap()),
            (i64::try_from(middle.0).unwrap(), i64::from(middle.1))
        );
        assert_eq!(
            int_at(&tail, "listed"),
            i64::try_from(read.entries.len()).unwrap()
        );
    }
    println!(
        "t4 dense {:?}, tiles 8, wall 1: {} tiles, every entry equal to the host's at frames 0 and 1 in {calls} calls",
        shape.size,
        shape.tiles()
    );
}

#[test]
fn t5_misuse_is_refused_by_code_and_field() {
    let Some(host) = device("survey_tally t5") else {
        return;
    };
    let mut server = Server::new(Some(&host));
    let law = quoted(&law_text(&mut server));
    let made = ok(
        &mut server,
        "grit_world_create",
        &format!("{{\"wide\":64,\"deep\":64,\"tall\":32,\"law\":{law},\"alternate\":[0,1]}}"),
    );
    let plain = int_at(&made, "world");
    let form = no(
        &mut server,
        "grit_world_read",
        &format!("{{\"world\":{plain},\"form\":\"tiles\"}}"),
    );
    assert_eq!(text_at(&form, "code"), "read_form", "{}", shown(&form));
    assert_eq!(text_at(&form, "field"), "$.form");
    let shape = Shape {
        size: [64, 64, 32],
        side: [16, 16, 8],
        wall: 1,
    };
    let tiled = server_world(&mut server, &law, shape, false);
    for (more, field) in [
        (",\"from\":[0,0,0]", "$.from"),
        (",\"to\":[1,1,1]", "$.to"),
        (",\"since\":\"00\"", "$.since"),
        (",\"mark\":true", "$.mark"),
        (",\"bits\":[0]", "$.bits"),
        (",\"format\":\"words\"", "$.format"),
    ] {
        let got = no(
            &mut server,
            "grit_world_read",
            &format!("{{\"world\":{tiled},\"form\":\"tiles\"{more}}}"),
        );
        assert_eq!(
            text_at(&got, "code"),
            "read_form",
            "{more}: {}",
            shown(&got)
        );
        assert_eq!(text_at(&got, "field"), field, "{more}");
    }
    let entries = shape.tiles() * 32;
    let past = no(
        &mut server,
        "grit_world_read",
        &format!(
            "{{\"world\":{tiled},\"form\":\"tiles\",\"cursor\":{}}}",
            entries + 1
        ),
    );
    assert_eq!(text_at(&past, "code"), "outside", "{}", shown(&past));
    assert_eq!(text_at(&past, "field"), "$.cursor");
    assert_eq!(int_at(&past, "limit"), i64::try_from(entries).unwrap());
    let empty = ok(
        &mut server,
        "grit_world_read",
        &format!("{{\"world\":{tiled},\"form\":\"tiles\",\"cursor\":{entries}}}"),
    );
    assert_eq!(int_at(&empty, "listed"), 0);
    assert!(
        empty
            .get("entries")
            .and_then(Json::list)
            .unwrap()
            .is_empty()
    );
    let create = |server: &mut Server<'_>, size: [u32; 3], side: [u32; 3]| {
        no(
            server,
            "grit_world_create",
            &format!(
                "{{\"wide\":{},\"deep\":{},\"tall\":{},\"law\":{law},\"alternate\":[0,1],\"tiles\":{{\"side\":[{},{},{}],\"wall\":1}}}}",
                size[0], size[1], size[2], side[0], side[1], side[2]
            ),
        )
    };
    let wide = create(&mut server, [2048, 16, 16], [2048, 8, 8]);
    assert_eq!(text_at(&wide, "code"), "tiles_side", "{}", shown(&wide));
    assert_eq!(text_at(&wide, "field"), "$.tiles.side[0]");
    assert_eq!(int_at(&wide, "limit"), 1024);
    let deep = create(&mut server, [16, 4096, 16], [8, 2048, 8]);
    assert_eq!(text_at(&deep, "code"), "tiles_side", "{}", shown(&deep));
    assert_eq!(text_at(&deep, "field"), "$.tiles.side[1]");
    assert_eq!(int_at(&deep, "limit"), 1024);
    let narrow = create(&mut server, [512, 16, 16], [2048, 8, 8]);
    assert_eq!(text_at(&narrow, "code"), "tiles_side", "{}", shown(&narrow));
    assert_eq!(int_at(&narrow, "limit"), 512);
    let fits = ok(
        &mut server,
        "grit_world_create",
        &format!(
            "{{\"wide\":2048,\"deep\":16,\"tall\":16,\"law\":{law},\"alternate\":[0,1],\"tiles\":{{\"side\":[1024,8,8],\"wall\":1}}}}"
        ),
    );
    assert_eq!(
        shown(fits.get("tiles").unwrap()),
        "{\"side\":[1024,8,8],\"wall\":1}"
    );
    let described = ok(&mut server, "grit_describe", "{}");
    let codes: Vec<String> = described
        .get("codes")
        .and_then(Json::list)
        .unwrap()
        .iter()
        .map(|one| text_at(one, "code"))
        .collect();
    for code in ["read_form", "outside", "tiles_side"] {
        assert!(codes.iter().any(|one| one == code), "{code} not described");
    }
    let limits = described.get("limits").unwrap();
    assert_eq!(int_at(limits, "tiles_side_most"), 1024);
    assert!(int_at(limits, "tiles_read_window") > 0);
    assert!(limits.get("tiles_read").is_some());
    let docs = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/law-worlds.md"),
    )
    .unwrap();
    for named in ["`tiles`", "fmix32", "tiles_side_most", "tiles_read_window"] {
        assert!(
            docs.contains(named),
            "docs/law-worlds.md does not name {named}"
        );
    }
}
