#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

mod common;
#[path = "world_absorb/model.rs"]
mod model;
#[path = "law_parallel/pinned.rs"]
#[allow(dead_code)]
mod pinned;
#[path = "world_absorb/served.rs"]
mod served;

use std::collections::{BTreeMap, HashMap, HashSet};

use common::device;

use grit::Host;
use grit::border::{Absorb, NEVER, Tiles};
use grit::branch::{Made, Stepping, World};
use grit::compact::Plan;
use grit::law::Law;
use grit::sand::Grid;
use grit::serve3::{Options, Server, tools};
use grit::sweep;
use grit::wire::{Json, written as shown};

use model::{Rng, learned_law, written};
use pinned::{Counted, moore};
use served::{Scratch, every_plane, int_at, no, ok, quoted, step, text_at};

const BORN: u32 = 1 << 6;
const KEPT: u32 = (1 << 3) | (1 << 4) | (1 << 5) | (1 << 9);

const PUFFER: [[i32; 3]; 20] = [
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

const SHIP: [[i32; 3]; 12] = [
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

type Cell = [i32; 3];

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

fn law() -> Law {
    learned_law(&rule(), true, &tables())
}

fn law_text(server: &mut Server<'_>) -> String {
    served::learned(server, &rule(), true, &tables())
}

fn reference_step(live: &HashSet<Cell>) -> HashSet<Cell> {
    let mut counts: HashMap<Cell, u32> = HashMap::new();
    for cell in live {
        for dz in -1..=1 {
            for dy in -1..=1 {
                for dx in -1..=1 {
                    if dx == 0 && dy == 0 && dz == 0 {
                        continue;
                    }
                    *counts
                        .entry([cell[0] + dx, cell[1] + dy, cell[2] + dz])
                        .or_default() += 1;
                }
            }
        }
    }
    counts
        .into_iter()
        .filter(|(cell, count)| {
            let table = if live.contains(cell) { KEPT } else { BORN };
            (table >> count) & 1 == 1
        })
        .map(|(cell, _)| cell)
        .collect()
}

fn walled(cell: &Cell, side: [u32; 3], wall: u32) -> bool {
    (0..3).any(|axis| {
        let side = i64::from(side[axis]);
        let wall = i64::from(wall);
        let at = i64::from(cell[axis]);
        at < wall || at >= side - wall
    })
}

struct Run {
    first: Option<u32>,
    end: HashSet<Cell>,
}

fn reference_run(start: &[Cell], side: [u32; 3], wall: u32, frames: u32) -> Run {
    let mut live: HashSet<Cell> = start.iter().copied().collect();
    assert!(
        !live.iter().any(|cell| walled(cell, side, wall)),
        "a start touches the wall at frame 0"
    );
    for frame in 1..=frames {
        live = reference_step(&live);
        if live.iter().any(|cell| walled(cell, side, wall)) {
            return Run {
                first: Some(frame),
                end: live,
            };
        }
    }
    Run {
        first: None,
        end: live,
    }
}

fn sorted(cells: &HashSet<Cell>) -> Vec<Cell> {
    let mut out: Vec<Cell> = cells.iter().copied().collect();
    out.sort_unstable();
    out
}

fn bricked(host: &Host, size: [u32; 3]) -> bool {
    let width = host.width();
    let grid = Grid::solid(size[0], size[1], size[2]).unwrap();
    Plan::bricked(width, grid.blocks().div_ceil(sweep::cells(width))).is_ok()
}

fn made(law: &Law, size: [u32; 3], sparse: bool) -> Made<'_> {
    Made {
        rule: law.name(),
        params: &[],
        size,
        sparse,
        slots: None,
    }
}

fn tiled_world<'host>(
    host: &'host Host,
    law: &Law,
    size: [u32; 3],
    sparse: bool,
    tiles: Tiles,
) -> World<'host> {
    World::create_law_absorbing(
        host,
        law,
        &made(law, size, sparse),
        Stepping::Listed,
        Some(Absorb::tiled(tiles)),
    )
    .unwrap()
}

fn plain_world<'host>(host: &'host Host, law: &Law, size: [u32; 3], sparse: bool) -> World<'host> {
    World::create_law_absorbing(host, law, &made(law, size, sparse), Stepping::Listed, None)
        .unwrap()
}

fn point_of(size: [u32; 3], index: usize) -> [u32; 3] {
    model::point_of(size, index)
}

fn bit_cells(world: &mut World<'_>) -> BTreeMap<(u64, u32), Vec<Cell>> {
    let size = world.size();
    let tiles = world.tiles().unwrap();
    let side = tiles.side();
    let plane = world.current().unwrap() as usize;
    let count = model::cells_of(size);
    let cells = world.cells().unwrap();
    let mut out: BTreeMap<(u64, u32), Vec<Cell>> = BTreeMap::new();
    for index in 0..count {
        let word = cells[plane * count + index];
        if word == 0 {
            continue;
        }
        let at = point_of(size, index);
        let tile = tiles.tile_of(size, at);
        let local = [
            (at[0] % side[0]) as i32,
            (at[1] % side[1]) as i32,
            (at[2] % side[2]) as i32,
        ];
        for bit in 0..32 {
            if (word >> bit) & 1 == 1 {
                out.entry((tile, bit)).or_default().push(local);
            }
        }
    }
    for list in out.values_mut() {
        list.sort_unstable();
    }
    out
}

fn origin_of(tiles: Tiles, size: [u32; 3], tile: u64) -> [u32; 3] {
    let lattice = tiles.lattice(size);
    let side = tiles.side();
    let tile = u32::try_from(tile).unwrap();
    [
        tile % lattice[0] * side[0],
        tile / lattice[0] % lattice[1] * side[1],
        tile / lattice[0] / lattice[1] * side[2],
    ]
}

fn placed(
    starts: &BTreeMap<(u64, u32), Vec<Cell>>,
    tiles: Tiles,
    size: [u32; 3],
) -> Vec<([u32; 3], u32)> {
    let mut words: BTreeMap<[u32; 3], u32> = BTreeMap::new();
    for (&(tile, bit), cells) in starts {
        let origin = origin_of(tiles, size, tile);
        for cell in cells {
            let at = [
                origin[0] + cell[0] as u32,
                origin[1] + cell[1] as u32,
                origin[2] + cell[2] as u32,
            ];
            *words.entry(at).or_default() |= 1 << bit;
        }
    }
    words.into_iter().collect()
}

fn soup_start(rng: &mut Rng, centre: [i32; 3], box_side: i32, permille: u64) -> Vec<Cell> {
    let mut cells = Vec::new();
    let low = centre.map(|at| at - box_side / 2);
    for z in 0..box_side {
        for y in 0..box_side {
            for x in 0..box_side {
                if rng.below(1000) < permille && cells.len() < 64 {
                    cells.push([low[0] + x, low[1] + y, low[2] + z]);
                }
            }
        }
    }
    cells
}

/// A ship or a puffer turned by a random permutation of the axes and a
/// random mirror on each axis, centred at `centre` moved by up to two
/// cells on each axis: a start that travels, so it reaches a wall.
fn travelling_start(rng: &mut Rng, centre: [i32; 3]) -> Vec<Cell> {
    let shape: &[Cell] = if rng.below(2) == 0 { &SHIP } else { &PUFFER };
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
    let turned: Vec<Cell> = shape
        .iter()
        .map(|cell| {
            let mut out = [0; 3];
            for axis in 0..3 {
                let at = cell[order[axis]];
                out[axis] = if mirror[axis] { -at } else { at };
            }
            out
        })
        .collect();
    let mut low = [i32::MAX; 3];
    let mut high = [i32::MIN; 3];
    for cell in &turned {
        for axis in 0..3 {
            low[axis] = low[axis].min(cell[axis]);
            high[axis] = high[axis].max(cell[axis]);
        }
    }
    let shift: [i32; 3] = std::array::from_fn(|axis| {
        let moved = i32::try_from(rng.below(5)).unwrap() - 2;
        centre[axis] + moved - (low[axis] + high[axis]) / 2
    });
    turned
        .iter()
        .map(|cell| std::array::from_fn(|axis| cell[axis] + shift[axis]))
        .collect()
}

#[test]
fn t1_the_set_reference_equals_a_world_without_tiles() {
    let Some(host) = device("survey_tiles t1") else {
        return;
    };
    let law = law();
    let size = [256; 3];
    let sparse = bricked(&host, size);
    let mut world = plain_world(&host, &law, size, sparse);
    let centre = [126, 100, 126];
    let start: Vec<Cell> = PUFFER
        .iter()
        .map(|cell| {
            [
                cell[0] + centre[0],
                cell[1] + centre[1],
                cell[2] + centre[2],
            ]
        })
        .collect();
    let cells: Vec<([u32; 3], u32)> = start
        .iter()
        .map(|cell| (cell.map(|at| at as u32), 1))
        .collect();
    written(&mut world, 0, &cells);
    let mut live: HashSet<Cell> = start.iter().copied().collect();
    let top = [255; 3];
    for frame in 1..=50 {
        world.step(1).unwrap();
        live = reference_step(&live);
        let plane = world.current().unwrap();
        let found = world
            .scan(plane, [0; 3], top, &[], grit::branch::read::SET_MOST)
            .unwrap();
        let mut got: Vec<Cell> = found
            .cells
            .unwrap()
            .iter()
            .map(|&(index, word)| {
                assert_eq!(word, 1, "frame {frame}: a bit other than 0 is set");
                point_of(size, index as usize).map(|at| at as i32)
            })
            .collect();
        got.sort_unstable();
        assert_eq!(
            got,
            sorted(&live),
            "frame {frame}: device against the set reference"
        );
    }
    assert!(!live.is_empty());
    println!(
        "t1 B6/S3,4,5,9 p28 puffer in a {} world of side 256 at width {}: 50 frames equal to the set reference, {} cells at frame 50",
        if sparse { "sparse" } else { "dense" },
        host.width(),
        live.len()
    );
}

struct Tally {
    unset_alive: usize,
    unset_dead: usize,
    set: usize,
}

fn exact_case(host: &Host, law: &Law, size: [u32; 3], sparse: bool, wall: u32, seed: u64) -> Tally {
    let tiles = Tiles::fitted([32; 3], wall, size).unwrap();
    let side = tiles.side();
    let count = tiles.count(size);
    let mut rng = Rng(seed);
    let mut starts: BTreeMap<(u64, u32), Vec<Cell>> = BTreeMap::new();
    for tile in 0..count {
        for bit in 0..32 {
            let start = if rng.below(16) == 0 {
                travelling_start(&mut rng, [16, 16, 16])
            } else {
                let permille = 150 + rng.below(350);
                let box_side = 4 + i32::try_from(rng.below(3)).unwrap();
                soup_start(&mut rng, [16, 16, 16], box_side, permille)
            };
            assert!(start.len() <= 64);
            starts.insert((tile, bit), start);
        }
    }
    let mut world = tiled_world(host, law, size, sparse, tiles);
    written(&mut world, 0, &placed(&starts, tiles, size));
    let frames = 300;
    world.step(frames).unwrap();
    if let Some(used) = world.pool_use().unwrap() {
        assert!(!used.overflow && !used.lost, "{used:?}");
    }
    let entries = world.absorbed().unwrap().unwrap();
    assert_eq!(entries.len() as u64, count * 32);
    let cells = bit_cells(&mut world);
    let mut tally = Tally {
        unset_alive: 0,
        unset_dead: 0,
        set: 0,
    };
    let label = format!(
        "{} {size:?}, tiles 32, wall {wall}",
        if sparse { "sparse" } else { "dense" }
    );
    for (&(tile, bit), start) in &starts {
        let run = reference_run(start, side, wall, frames);
        let entry = entries[(tile * 32 + u64::from(bit)) as usize];
        match run.first {
            None => {
                assert_eq!(
                    entry, NEVER,
                    "{label}: tile {tile} bit {bit}: the reference never reaches the wall, the device says frame {entry}"
                );
                let got = cells.get(&(tile, bit)).cloned().unwrap_or_default();
                assert_eq!(
                    got,
                    sorted(&run.end),
                    "{label}: tile {tile} bit {bit}: the cells at frame {frames} differ from the unbounded run"
                );
                if run.end.is_empty() {
                    tally.unset_dead += 1;
                } else {
                    tally.unset_alive += 1;
                }
            }
            Some(first) => {
                assert_eq!(
                    entry, first,
                    "{label}: tile {tile} bit {bit}: the unbounded run first touches the wall at frame {first}"
                );
                tally.set += 1;
            }
        }
    }
    assert!(tally.set > 0, "{label}: no start reached a wall");
    assert!(
        tally.unset_alive > 0,
        "{label}: no start stayed alive inside its tile"
    );
    println!(
        "t2 {label} at width {}: {} starts, {} reached the wall at the reference's frame, {} alive and {} dead at frame {frames} equal to the unbounded run",
        host.width(),
        starts.len(),
        tally.set,
        tally.unset_alive,
        tally.unset_dead
    );
    tally
}

#[test]
fn t2_every_tile_and_bit_equals_its_start_run_alone_until_it_reaches_the_wall() {
    let Some(host) = device("survey_tiles t2") else {
        return;
    };
    let law = law();
    exact_case(&host, &law, [128, 128, 64], false, 1, 0x7111);
    exact_case(&host, &law, [64, 64, 128], false, 3, 0x7112);
    let sparse = [64, 64, 64];
    assert!(
        bricked(&host, sparse),
        "a sparse world of {sparse:?} has no brick plan at width {}",
        host.width()
    );
    exact_case(&host, &law, sparse, true, 2, 0x7113);
}

fn seed_case(host: &Host, law: &Law, sparse: bool) {
    let size = [64, 128, 64];
    let wall = 2;
    let tiles = Tiles::fitted([64; 3], wall, size).unwrap();
    let side = tiles.side();
    let mut starts: BTreeMap<(u64, u32), Vec<Cell>> = BTreeMap::new();
    let at = |cells: &[Cell], offset: Cell| -> Vec<Cell> {
        cells
            .iter()
            .map(|cell| {
                [
                    cell[0] + offset[0],
                    cell[1] + offset[1],
                    cell[2] + offset[2],
                ]
            })
            .collect()
    };
    starts.insert((0, 0), at(&PUFFER, [30, 24, 30]));
    starts.insert((1, 17), at(&SHIP, [30, 24, 30]));
    let mut world = tiled_world(host, law, size, sparse, tiles);
    written(&mut world, 0, &placed(&starts, tiles, size));
    let frames = 400;
    let puffer = reference_run(&starts[&(0, 0)], side, wall, frames);
    let ship = reference_run(&starts[&(1, 17)], side, wall, frames);
    let (Some(puffer_first), Some(ship_first)) = (puffer.first, ship.first) else {
        panic!("a seed never reached the wall in {frames} frames of the reference");
    };
    world.step(frames).unwrap();
    if let Some(used) = world.pool_use().unwrap() {
        assert!(!used.overflow && !used.lost, "{used:?}");
    }
    let entries = world.absorbed().unwrap().unwrap();
    for (index, &entry) in entries.iter().enumerate() {
        let want = match index {
            0 => puffer_first,
            49 => ship_first,
            _ => NEVER,
        };
        assert_eq!(
            entry,
            want,
            "{} seeds: entry {index} (tile {}, bit {})",
            if sparse { "sparse" } else { "dense" },
            index / 32,
            index % 32
        );
    }
    println!(
        "t3 {} {size:?}, tiles 64, wall {wall} at width {}: the p28 puffer first absorbed at frame {puffer_first}, the c/2 ship at frame {ship_first}, as the set reference; every other entry unset",
        if sparse { "sparse" } else { "dense" },
        host.width()
    );
}

#[test]
fn t3_the_puffer_and_the_ship_are_absorbed_at_the_frame_the_reference_reaches_the_wall() {
    let Some(host) = device("survey_tiles t3") else {
        return;
    };
    let law = law();
    seed_case(&host, &law, false);
    let size = [64, 128, 64];
    assert!(
        bricked(&host, size),
        "a sparse world of {size:?} has no brick plan at width {}",
        host.width()
    );
    seed_case(&host, &law, true);
}

#[test]
fn t4_frames_are_priced_with_their_walls() {
    let Some(host) = device("survey_tiles t4") else {
        return;
    };
    let law = law();
    let size = [64, 64, 32];
    let tiles = Tiles::fitted([16, 16, 8], 2, size).unwrap();
    let mut walls = 0_u64;
    for z in 0..size[2] {
        for y in 0..size[1] {
            for x in 0..size[0] {
                if tiles.holds([x, y, z]) {
                    walls += 1;
                }
            }
        }
    }
    let cells = model::cells_of(size) as u64;
    assert_eq!(tiles.walls(size), walls);
    let dense = tiled_world(&host, &law, size, false, tiles);
    assert_eq!(tools::world_frame_cells(&dense), cells + walls);
    assert_eq!(
        tools::absorb_cells(size, Some(Absorb::tiled(tiles)), None),
        walls
    );
    let held = Some((7, 2048));
    assert_eq!(
        tools::absorb_cells(size, Some(Absorb::tiled(tiles)), held),
        tools::frame_cells(size, held)
    );
    println!(
        "t4 dense {size:?}, tiles [16,16,8], wall 2: a frame is priced as {cells} cells plus {walls} wall cells; a sparse frame as twice its held bricks' cells"
    );
}

fn server_world(server: &mut Server<'_>, law: &str, size: [u32; 3], tiles: &str) -> (i64, Json) {
    let made = ok(
        server,
        "grit_world_create",
        &format!(
            "{{\"wide\":{},\"deep\":{},\"tall\":{},\"law\":{law},\"alternate\":[0,1],\"tiles\":{tiles},\"budget_ms\":600000}}",
            size[0], size[1], size[2]
        ),
    );
    (int_at(&made, "world"), made)
}

fn absorbed_of(server: &mut Server<'_>, world: i64) -> BTreeMap<(i64, i64), i64> {
    let mut out = BTreeMap::new();
    let mut cursor = 0;
    loop {
        let got = ok(
            server,
            "grit_world_read",
            &format!("{{\"world\":{world},\"form\":\"absorbed\",\"cursor\":{cursor}}}"),
        );
        for entry in got.get("entries").and_then(Json::list).unwrap() {
            let entry = entry.list().unwrap();
            let key = (entry[0].int().unwrap(), entry[1].int().unwrap());
            assert!(
                out.insert(key, entry[2].int().unwrap()).is_none(),
                "entry {key:?} listed twice"
            );
        }
        match got.get("next") {
            Some(next) => cursor = next.int().unwrap(),
            None => {
                assert_eq!(int_at(&got, "set"), out.len() as i64);
                return out;
            }
        }
    }
}

/// One ship on bit 0 of every tile, so some entries get set, and random
/// 4 by 4 by 4 soups on the other bits, centred in their tiles.
fn soup_starts(seed: u64, size: [u32; 3], side: [u32; 3]) -> Vec<([u32; 3], u32)> {
    let mut rng = Rng(seed);
    let lattice = [size[0] / side[0], size[1] / side[1], size[2] / side[2]];
    let mut words: BTreeMap<[u32; 3], u32> = BTreeMap::new();
    for tz in 0..lattice[2] {
        for ty in 0..lattice[1] {
            for tx in 0..lattice[0] {
                let origin = [tx * side[0], ty * side[1], tz * side[2]];
                for cell in SHIP {
                    let at: [u32; 3] = std::array::from_fn(|axis| {
                        origin[axis] + side[axis] / 2 - 2 + cell[axis] as u32
                    });
                    *words.entry(at).or_default() |= 1;
                }
                for bit in 1..32 {
                    let permille = 200 + rng.below(300);
                    for z in 0..4 {
                        for y in 0..4 {
                            for x in 0..4 {
                                if rng.below(1000) < permille {
                                    let at = [
                                        tx * side[0] + side[0] / 2 - 2 + x,
                                        ty * side[1] + side[1] / 2 - 2 + y,
                                        tz * side[2] + side[2] / 2 - 2 + z,
                                    ];
                                    *words.entry(at).or_default() |= 1 << bit;
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    words.into_iter().collect()
}

fn tile_of(size: [u32; 3], side: [u32; 3], index: usize) -> u32 {
    let at = point_of(size, index % model::cells_of(size));
    let lattice = [size[0] / side[0], size[1] / side[1]];
    (at[2] / side[2] * lattice[1] + at[1] / side[1]) * lattice[0] + at[0] / side[0]
}

#[test]
fn t5_clearing_one_tile_changes_no_other_tile() {
    let Some(host) = device("survey_tiles t5") else {
        return;
    };
    let mut server = Server::new(Some(&host));
    let law = quoted(&law_text(&mut server));
    let size = [32, 32, 16];
    let side = [16, 16, 8];
    let (world, _) = server_world(&mut server, &law, size, "{\"side\":[16,16,8],\"wall\":1}");
    served::write(&mut server, world, 0, &soup_starts(0x7505, size, side));
    step(&mut server, world, 30);
    let forked = ok(
        &mut server,
        "grit_world_fork",
        &format!("{{\"world\":{world}}}"),
    );
    let twin = int_at(&forked, "world");
    let before = absorbed_of(&mut server, world);
    assert!(!before.is_empty(), "no start reached a wall in 30 frames");
    assert_eq!(
        before,
        absorbed_of(&mut server, twin),
        "the fork's entries differ"
    );
    let cleared_tile = 5_u32;
    let lattice = [size[0] / side[0], size[1] / side[1]];
    let origin = [
        cleared_tile % lattice[0] * side[0],
        cleared_tile / lattice[0] % lattice[1] * side[1],
        cleared_tile / lattice[0] / lattice[1] * side[2],
    ];
    let cleared = ok(
        &mut server,
        "grit_world_write",
        &format!(
            "{{\"world\":{world},\"form\":\"clear\",\"from\":[{},{},{}],\"to\":[{},{},{}]}}",
            origin[0],
            origin[1],
            origin[2],
            origin[0] + side[0] - 1,
            origin[1] + side[1] - 1,
            origin[2] + side[2] - 1
        ),
    );
    assert!(int_at(&cleared, "cleared") > 0, "{}", shown(&cleared));
    let after = absorbed_of(&mut server, world);
    assert_eq!(before, after, "a clear changed entries");
    step(&mut server, world, 40);
    step(&mut server, twin, 40);
    let mine = every_plane(&mut server, world, size, 2);
    let theirs = every_plane(&mut server, twin, size, 2);
    let mut compared = 0;
    for (index, (one, other)) in mine.iter().zip(&theirs).enumerate() {
        if tile_of(size, side, index) == cleared_tile {
            assert_eq!(*one, 0, "cell {index} of the cleared tile came back");
        } else {
            assert_eq!(
                one, other,
                "cell {index} of another tile differs after the clear"
            );
            compared += usize::from(*one != 0);
        }
    }
    assert!(compared > 0, "the other tiles hold nothing to compare");
    let mine = absorbed_of(&mut server, world);
    let theirs = absorbed_of(&mut server, twin);
    for (key, frame) in &theirs {
        if key.0 == i64::from(cleared_tile) {
            continue;
        }
        assert_eq!(
            mine.get(key),
            Some(frame),
            "entry {key:?} differs after the clear"
        );
    }
    for (key, frame) in &mine {
        if key.0 == i64::from(cleared_tile) {
            assert_eq!(
                before.get(key),
                Some(frame),
                "the cleared tile's entry {key:?} moved"
            );
        } else {
            assert_eq!(theirs.get(key), Some(frame));
        }
    }
    println!(
        "t5 {size:?}, tiles {side:?}: a clear of tile {cleared_tile} and 40 more frames leave {compared} set words and {} entries of the other tiles as the uncleared fork's",
        theirs
            .keys()
            .filter(|key| key.0 != i64::from(cleared_tile))
            .count()
    );
}

#[test]
fn t6_tiles_and_entries_survive_save_open_fork_restore_and_a_restart() {
    let Some(host) = device("survey_tiles t6") else {
        return;
    };
    let scratch = Scratch::new("tiles");
    let dir = scratch.dir();
    let options = Options {
        dir: Some(dir.clone()),
        memory: None,
    };
    let size = [32, 32, 16];
    let side = [16, 16, 8];
    let tiles = "{\"side\":[16,16,8],\"wall\":2}";
    let (world, cells, entries) = {
        let mut server = Server::with(Some(&host), &options).unwrap();
        let law = quoted(&law_text(&mut server));
        let (world, made) = server_world(&mut server, &law, size, tiles);
        assert_eq!(
            shown(made.get("tiles").unwrap()),
            "{\"side\":[16,16,8],\"wall\":2}"
        );
        served::write(&mut server, world, 0, &soup_starts(0x7606, size, side));
        step(&mut server, world, 2);
        let entries = absorbed_of(&mut server, world);
        let cells = every_plane(&mut server, world, size, 2);
        assert!(!entries.is_empty(), "no start reached a wall in 2 frames");
        ok(
            &mut server,
            "grit_world_save",
            &format!("{{\"world\":{world},\"name\":\"tiled\"}}"),
        );
        let opened = ok(&mut server, "grit_world_open", "{\"name\":\"tiled\"}");
        assert_eq!(
            shown(opened.get("tiles").unwrap()),
            shown(made.get("tiles").unwrap())
        );
        let reopened = int_at(&opened, "world");
        let forked = ok(
            &mut server,
            "grit_world_fork",
            &format!("{{\"world\":{world}}}"),
        );
        assert_eq!(
            shown(forked.get("tiles").unwrap()),
            shown(made.get("tiles").unwrap())
        );
        let twin = int_at(&forked, "world");
        let (blank, _) = server_world(&mut server, &law, size, tiles);
        assert!(absorbed_of(&mut server, blank).is_empty());
        ok(
            &mut server,
            "grit_world_restore",
            &format!("{{\"world\":{blank},\"from\":{world}}}"),
        );
        for other in [world, reopened, twin, blank] {
            let read = ok(
                &mut server,
                "grit_world_read",
                &format!("{{\"world\":{other},\"form\":\"absorbed\"}}"),
            );
            let tiled = read.get("tiles").unwrap();
            assert_eq!(shown(tiled.get("side").unwrap()), "[16,16,8]");
            assert_eq!(shown(tiled.get("wall").unwrap()), "2");
        }
        for (label, other) in [("opened", reopened), ("forked", twin), ("restored", blank)] {
            assert_eq!(absorbed_of(&mut server, other), entries, "{label}: entries");
            assert!(
                every_plane(&mut server, other, size, 2) == cells,
                "{label}: cells"
            );
        }
        step(&mut server, world, 30);
        let later_entries = absorbed_of(&mut server, world);
        let later_cells = every_plane(&mut server, world, size, 2);
        assert!(
            later_entries.len() > entries.len(),
            "no entry was set in 30 more frames"
        );
        for (label, other) in [("opened", reopened), ("forked", twin), ("restored", blank)] {
            step(&mut server, other, 30);
            assert_eq!(
                absorbed_of(&mut server, other),
                later_entries,
                "{label}: entries after 30 frames"
            );
            assert!(
                every_plane(&mut server, other, size, 2) == later_cells,
                "{label}: cells after 30 frames"
            );
        }
        let (other, _) = server_world(&mut server, &law, size, "{\"side\":[16,16,8],\"wall\":1}");
        let unlike = no(
            &mut server,
            "grit_world_restore",
            &format!("{{\"world\":{other},\"from\":{world}}}"),
        );
        assert_eq!(text_at(&unlike, "code"), "unlike", "{}", shown(&unlike));
        let back = no(
            &mut server,
            "grit_world_back",
            &format!("{{\"world\":{world},\"frames\":1}}"),
        );
        assert_eq!(text_at(&back, "code"), "not_reversible", "{}", shown(&back));
        (world, later_cells, later_entries)
    };
    let mut again = Server::with(Some(&host), &options).unwrap();
    let opened = ok(
        &mut again,
        "grit_world_open",
        &format!("{{\"name\":\"world-{world}\",\"budget_ms\":600000}}"),
    );
    assert_eq!(
        shown(opened.get("tiles").unwrap()),
        "{\"side\":[16,16,8],\"wall\":2}"
    );
    let rebuilt = int_at(&opened, "world");
    assert_eq!(
        absorbed_of(&mut again, rebuilt),
        entries,
        "restart: entries"
    );
    assert!(
        every_plane(&mut again, rebuilt, size, 2) == cells,
        "restart: cells"
    );
    println!(
        "t6 {size:?}, tiles {side:?}, wall 2: {} entries and every cell equal after save and open, fork, restore and a restart, and again after 30 more frames",
        entries.len()
    );
}

#[test]
fn t7_misuse_is_refused_by_code_and_field() {
    let Some(host) = device("survey_tiles t7") else {
        return;
    };
    let mut server = Server::new(Some(&host));
    let law = quoted(&law_text(&mut server));
    let create = |server: &mut Server<'_>, more: &str| {
        no(
            server,
            "grit_world_create",
            &format!(
                "{{\"wide\":64,\"deep\":64,\"tall\":32,\"law\":{law},\"alternate\":[0,1],{more}}}"
            ),
        )
    };
    for (more, code, field) in [
        (
            "\"tiles\":{\"side\":[24,16,16],\"wall\":1}",
            "tiles_side",
            "$.tiles.side[0]",
        ),
        (
            "\"tiles\":{\"side\":[16,4,16],\"wall\":1}",
            "tiles_side",
            "$.tiles.side[1]",
        ),
        (
            "\"tiles\":{\"side\":[16,16,64],\"wall\":1}",
            "tiles_side",
            "$.tiles.side[2]",
        ),
        (
            "\"tiles\":{\"side\":[16,16,0],\"wall\":1}",
            "tiles_side",
            "$.tiles.side[2]",
        ),
        (
            "\"tiles\":{\"side\":[16,16,8],\"wall\":0}",
            "tiles_wall",
            "$.tiles.wall",
        ),
        (
            "\"tiles\":{\"side\":[16,16,8],\"wall\":4}",
            "tiles_wall",
            "$.tiles.wall",
        ),
        (
            "\"tiles\":{\"side\":[16,16,8],\"wall\":1},\"absorb\":[1,1,1]",
            "tiles_absorb",
            "$.absorb",
        ),
    ] {
        let got = create(&mut server, more);
        assert_eq!(text_at(&got, "code"), code, "{more}: {}", shown(&got));
        assert_eq!(text_at(&got, "field"), field, "{more}");
    }
    let wall = create(&mut server, "\"tiles\":{\"side\":[16,16,8],\"wall\":4}");
    assert_eq!(int_at(&wall, "limit"), 3);
    let made = ok(
        &mut server,
        "grit_world_create",
        &format!("{{\"wide\":64,\"deep\":64,\"tall\":32,\"law\":{law},\"alternate\":[0,1]}}"),
    );
    let plain = int_at(&made, "world");
    let form = no(
        &mut server,
        "grit_world_read",
        &format!("{{\"world\":{plain},\"form\":\"absorbed\"}}"),
    );
    assert_eq!(text_at(&form, "code"), "read_form", "{}", shown(&form));
    let (tiled, _) = server_world(
        &mut server,
        &law,
        [64, 64, 32],
        "{\"side\":[16,16,8],\"wall\":3}",
    );
    let boxed = no(
        &mut server,
        "grit_world_read",
        &format!("{{\"world\":{tiled},\"form\":\"absorbed\",\"from\":[0,0,0]}}"),
    );
    assert_eq!(text_at(&boxed, "code"), "read_form");
    let cursor = no(
        &mut server,
        "grit_world_read",
        &format!("{{\"world\":{tiled},\"from\":[0,0,0],\"to\":[1,1,1],\"cursor\":0}}"),
    );
    assert_eq!(text_at(&cursor, "code"), "read_form");
    let missing = no(
        &mut server,
        "grit_world_read",
        &format!("{{\"world\":{tiled},\"to\":[1,1,1]}}"),
    );
    assert_eq!(text_at(&missing, "code"), "malformed");
    assert_eq!(text_at(&missing, "field"), "$.from");
    let empty = ok(
        &mut server,
        "grit_world_read",
        &format!("{{\"world\":{tiled},\"form\":\"absorbed\"}}"),
    );
    assert_eq!(int_at(&empty, "set"), 0);
    assert_eq!(int_at(empty.get("tiles").unwrap(), "count"), 64);
    let described = ok(&mut server, "grit_describe", "{}");
    let codes: Vec<String> = described
        .get("codes")
        .and_then(Json::list)
        .unwrap()
        .iter()
        .map(|one| text_at(one, "code"))
        .collect();
    for code in ["tiles_side", "tiles_wall", "tiles_absorb", "read_form"] {
        assert!(codes.iter().any(|one| one == code), "{code} not described");
    }
    let limits = described.get("limits").unwrap();
    assert_eq!(int_at(limits, "absorbed_entries"), 65_536);
    assert_eq!(int_at(limits, "tiles_side_least"), 8);
    assert!(limits.get("tiles").is_some());
    let docs = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/law-worlds.md"),
    )
    .unwrap();
    for code in ["tiles_side", "tiles_wall", "tiles_absorb", "`absorbed`"] {
        assert!(
            docs.contains(code),
            "docs/law-worlds.md does not name {code}"
        );
    }
}

#[test]
fn t8_a_read_lists_at_most_65536_entries_and_continues_by_cursor() {
    let Some(host) = device("survey_tiles t8") else {
        return;
    };
    let mut server = Server::new(Some(&host));
    let law = quoted(&law_text(&mut server));
    let size = [128, 128, 128];
    let (world, _) = server_world(&mut server, &law, size, "{\"side\":[8,8,8],\"wall\":1}");
    let mut rng = Rng(0x7808);
    let mut z = 0;
    let layers = 4;
    while z < size[2] {
        let mut words = Vec::with_capacity(model::cells_of([size[0], size[1], layers]));
        for _ in 0..model::cells_of([size[0], size[1], layers]) {
            words.push(if rng.below(1000) < 300 { u32::MAX } else { 0 });
        }
        let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
        ok(
            &mut server,
            "grit_world_write",
            &format!(
                "{{\"world\":{world},\"form\":\"page\",\"from\":[0,0,{z}],\"to\":[{},{},{}],\"data\":\"{}\",\"budget_ms\":600000}}",
                size[0] - 1,
                size[1] - 1,
                z + layers - 1,
                base64(&bytes)
            ),
        );
        z += layers;
    }
    step(&mut server, world, 2);
    let tiles = 16 * 16 * 16;
    let mut cursor = 0;
    let mut calls = 0;
    let mut seen = 0;
    let mut last = (-1, -1);
    loop {
        let got = ok(
            &mut server,
            "grit_world_read",
            &format!("{{\"world\":{world},\"form\":\"absorbed\",\"cursor\":{cursor}}}"),
        );
        calls += 1;
        assert_eq!(int_at(got.get("tiles").unwrap(), "count"), tiles);
        assert_eq!(
            int_at(&got, "set"),
            tiles * 32,
            "every bit of every tile reaches a wall"
        );
        assert_eq!(int_at(&got, "cursor"), cursor);
        let listed = got.get("entries").and_then(Json::list).unwrap();
        assert!(!listed.is_empty() && listed.len() <= tools::ABSORBED_MOST);
        let bytes: usize = listed.iter().map(|entry| shown(entry).len() + 1).sum();
        assert!(bytes <= tools::ABSORBED_BYTES, "{bytes} bytes of entries");
        for entry in listed {
            let entry = entry.list().unwrap();
            let key = (entry[0].int().unwrap(), entry[1].int().unwrap());
            assert!(key > last, "entries out of order at {key:?}");
            assert_eq!(
                key.0 * 32 + key.1,
                seen,
                "every entry is set, so none is skipped"
            );
            last = key;
            seen += 1;
            assert!(matches!(entry[2].int().unwrap(), 1 | 2));
        }
        match got.get("next") {
            Some(next) => {
                let next = next.int().unwrap();
                assert_eq!(next, seen, "next is the first entry not listed");
                let room = tools::ABSORBED_BYTES - bytes;
                let following = format!("[{},{},2]", next / 32, next % 32).len() + 1;
                assert!(
                    listed.len() == tools::ABSORBED_MOST || room < following,
                    "the call stopped at {} entries with {room} bytes left",
                    listed.len()
                );
                cursor = next;
            }
            None => break,
        }
    }
    assert_eq!(seen, tiles * 32);
    assert!(calls > 1);
    println!(
        "t8 {size:?}, tiles 8, wall 1: {seen} set entries read in {calls} calls, each at most {} entries and {} bytes of entries",
        tools::ABSORBED_MOST,
        tools::ABSORBED_BYTES
    );
}

fn base64(bytes: &[u8]) -> String {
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
