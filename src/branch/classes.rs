//! The classes read: every tile and bit of a world whose tiles keep a tail,
//! classified on the device from the ring of its last frames and its
//! `first_absorbed` entry, with only the tiles and bits of the wanted
//! classes brought back.
//!
//! Three passes run in one submission. The entries, tile times 32 plus bit,
//! are cut into windows of consecutive entries, one window a lane. The first
//! pass classifies every entry of its window, adds each class to the totals
//! and stores how many entries of the window from the cursor on are of a
//! wanted class. The second, one workgroup, turns those counts into their
//! exclusive prefix sum, so each window knows where its first hit goes, and
//! stores the sum of them all. The last classifies its window again and
//! writes each hit at its place, so the hits lie in entry order. Only the
//! head, with the totals, and the hits come back.
//!
//! A class is a candidate: the hash is a sum of mixed offsets from the least
//! corner, so two different patterns can share count and hash. The read
//! does not confirm it; a host that needs certainty compares the cells.

use simdr::kernel::{Kernel, Shape};
use simdr::lanes::{LaneError, U32};
use simdr::module::{Id, op};

use crate::border::{BITS, NEVER, Tiles};
use crate::resident::Groups;

use super::survey::{
    self, DROPPED, HASH, LEAST_X, OVERFLOWED, RECORD, Tail, add, atomic_at, bit_of, both, con,
    head, mul, num, pick, sub, truth,
};
use super::{Failed, Refused, World};

/// The most windows the entries are cut into; a larger world puts more
/// entries in each window.
pub const WINDOWS_MOST: u32 = 1 << 14;

/// The most hits one read writes and brings back: a page of `2^16` entries
/// and the entry after it, which names the next page.
pub const HITS_MOST: u32 = (1 << 16) + 1;

/// Words of one hit: entry, class, period, the move along x, y and z, the
/// count, and a word left 0.
pub const HIT: u32 = 8;

const FRAME: u32 = 0;
const WANT: u32 = 1;
const CURSOR: u32 = 2;
const FOUND: u32 = 3;
const TOTALS: u32 = 4;
const EXCLUDED: u32 = 10;
const EXCLUDING: u32 = 11;
const BACK: u32 = 16;
const EXCLUDE: u32 = 16;
pub const EXCLUDE_MOST: u32 = 64;
const HEAD: u32 = EXCLUDE + EXCLUDE_MOST;

/// What the device decides an entry is, in the order the classes are
/// listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Class {
    Dead,
    Still,
    Periodic,
    Moving,
    Wall,
    Other,
}

impl Class {
    pub const ALL: [Self; 6] = [
        Self::Dead,
        Self::Still,
        Self::Periodic,
        Self::Moving,
        Self::Wall,
        Self::Other,
    ];

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Dead => "dead",
            Self::Still => "still",
            Self::Periodic => "periodic",
            Self::Moving => "moving",
            Self::Wall => "wall",
            Self::Other => "other",
        }
    }

    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|class| class.name() == name)
    }

    /// The word the device writes for the class.
    #[must_use]
    pub const fn code(self) -> u32 {
        self as u32
    }

    #[must_use]
    pub fn of_code(code: u32) -> Option<Self> {
        Self::ALL.into_iter().find(|class| class.code() == code)
    }
}

/// One tile and bit of a wanted class, as the device wrote it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hit {
    pub entry: u64,
    pub class: Class,
    pub period: u32,
    pub moved: [i32; 3],
    pub count: u32,
}

/// What one classes read brings back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Classified {
    /// The entries of each class over the whole world, in the order of
    /// [`Class::ALL`].
    pub totals: [u64; 6],
    /// The entries of a wanted class from the cursor on.
    pub found: u64,
    pub excluded: u64,
    /// The first of them, at most [`HITS_MOST`], in entry order.
    pub hits: Vec<Hit>,
}

/// The binding and passes of the classes read, fixed when the world is
/// built.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Classes {
    binding: usize,
    pass: usize,
    windows: u32,
    held: u32,
    groups: u32,
}

impl Classes {
    #[must_use]
    pub const fn words(&self) -> usize {
        (HEAD + self.windows + self.held * HIT) as usize
    }
}

/// How the entries are cut: the entries a window takes, the windows, and
/// the hits held.
const fn cut(entries: u32) -> (u32, u32, u32) {
    let run = if entries > WINDOWS_MOST {
        entries.div_ceil(WINDOWS_MOST)
    } else {
        1
    };
    let windows = if entries == 0 {
        1
    } else {
        entries.div_ceil(run)
    };
    let held = if entries < HITS_MOST {
        entries
    } else {
        HITS_MOST
    };
    (run, windows, if held == 0 { 1 } else { held })
}

/// The words the classes read keeps on the device for a world of `size`
/// whose tiles keep a tail; 0 for tiles without one.
#[must_use]
pub fn words_for(tiles: Tiles, size: [u32; 3]) -> usize {
    if tiles.tail().is_none() {
        return 0;
    }
    let entries = u32::try_from(tiles.entries(size)).unwrap_or(u32::MAX);
    let (_, windows, held) = cut(entries);
    (HEAD as usize)
        .saturating_add(windows as usize)
        .saturating_add((held as usize).saturating_mul(HIT as usize))
}

#[derive(Debug, Clone, Copy)]
struct Layout {
    subgroup: u32,
    ring: u32,
    firsts: u32,
    binding: u32,
    slots: u32,
    slot_words: u32,
    entries: u32,
    run: u32,
    windows: u32,
    held: u32,
}

impl Layout {
    const fn hits_at(&self) -> u32 {
        HEAD + self.windows
    }
}

/// The decision for one entry, as device values.
struct Judged {
    class: Id,
    period: Id,
    moved: [Id; 3],
    count: Id,
}

fn opened(layout: &Layout) -> Result<Kernel<U32>, LaneError> {
    Kernel::<U32>::new(Shape::new(
        layout.subgroup,
        layout.subgroup,
        layout.binding + 1,
    ))
}

/// The slot frame `frame` takes: `frame mod slots`.
fn slot_of(kernel: &mut Kernel<U32>, layout: &Layout, frame: Id) -> Result<Id, LaneError> {
    let slots = con(kernel, layout.slots)?;
    let whole = num(kernel, op::U_DIV, frame, slots)?;
    let taken = mul(kernel, whole, slots)?;
    sub(kernel, frame, taken)
}

/// The first word of the record of `entry` in slot `slot` of the ring.
fn record_at(
    kernel: &mut Kernel<U32>,
    layout: &Layout,
    slot: Id,
    entry: Id,
) -> Result<Id, LaneError> {
    let width = con(kernel, layout.slot_words)?;
    let along = mul(kernel, slot, width)?;
    let first = con(kernel, survey::HEAD + layout.slots)?;
    let base = add(kernel, first, along)?;
    let per = con(kernel, RECORD)?;
    let inside = mul(kernel, entry, per)?;
    add(kernel, base, inside)
}

fn word_at(kernel: &mut Kernel<U32>, binding: u32, at: Id, offset: u32) -> Result<Id, LaneError> {
    let offset = con(kernel, offset)?;
    let place = add(kernel, at, offset)?;
    kernel.load_at(binding, place)
}

/// Whether the ring holds frame `frame`: its slot's stamp is `frame`.
fn held_frame(
    kernel: &mut Kernel<U32>,
    layout: &Layout,
    frame: Id,
    slot: Id,
) -> Result<Id, LaneError> {
    let first = con(kernel, survey::HEAD)?;
    let at = add(kernel, first, slot)?;
    let stamp = kernel.load_at(layout.ring, at)?;
    truth(kernel, op::I_EQUAL, stamp, frame)
}

/// The class of `entry` at the frame the head names, from the ring and the
/// entry's `first_absorbed`, in the order the read documents: wall, dead,
/// then the least `q` with equal count and hash `q` frames back, else
/// other.
fn classify(kernel: &mut Kernel<U32>, layout: &Layout, entry: Id) -> Result<Judged, LaneError> {
    let uint = kernel.index_type();
    let zero = con(kernel, 0)?;
    let frame = head(kernel, layout.binding, FRAME)?;
    let newest = slot_of(kernel, layout, frame)?;
    let stamped = held_frame(kernel, layout, frame, newest)?;
    let run = truth(kernel, op::I_NOT_EQUAL, frame, zero)?;
    let held = both(kernel, stamped, run)?;
    let now = record_at(kernel, layout, newest, entry)?;
    let count = kernel.load_at(layout.ring, now)?;
    let hash = word_at(kernel, layout.ring, now, HASH)?;
    let found = if layout.slots > 1 {
        kernel.repeat_rolled(layout.slots - 1, uint, zero, |kernel, found, counter| {
            let one = con(kernel, 1)?;
            let back = add(kernel, counter, one)?;
            let then = sub(kernel, frame, back)?;
            let early = truth(kernel, op::U_LESS_THAN, back, frame)?;
            let slot = slot_of(kernel, layout, then)?;
            let stamped = held_frame(kernel, layout, then, slot)?;
            let kept = both(kernel, early, stamped)?;
            let at = record_at(kernel, layout, slot, entry)?;
            let other = kernel.load_at(layout.ring, at)?;
            let mixed = word_at(kernel, layout.ring, at, HASH)?;
            let counted = truth(kernel, op::I_EQUAL, other, count)?;
            let hashed = truth(kernel, op::I_EQUAL, mixed, hash)?;
            let same = both(kernel, counted, hashed)?;
            let same = both(kernel, kept, same)?;
            let none = con(kernel, 0)?;
            let first = truth(kernel, op::I_EQUAL, found, none)?;
            let first = both(kernel, same, first)?;
            pick(kernel, first, back, found)
        })?
    } else {
        zero
    };
    let matched = truth(kernel, op::I_NOT_EQUAL, found, zero)?;
    let then = sub(kernel, frame, found)?;
    let slot = slot_of(kernel, layout, then)?;
    let before = record_at(kernel, layout, slot, entry)?;
    let mut moved = [zero; 3];
    let mut any = zero;
    for (axis, slot) in (0_u32..).zip(moved.iter_mut()) {
        let least = word_at(kernel, layout.ring, now, LEAST_X + axis)?;
        let earlier = word_at(kernel, layout.ring, before, LEAST_X + axis)?;
        *slot = sub(kernel, least, earlier)?;
        any = num(kernel, op::BITWISE_OR, any, *slot)?;
    }
    let shifted = truth(kernel, op::I_NOT_EQUAL, any, zero)?;
    let first = kernel.load_at(layout.firsts, entry)?;
    let never = con(kernel, NEVER)?;
    let walled = truth(kernel, op::I_NOT_EQUAL, first, never)?;
    let [dead, still, periodic, moving, wall, other] =
        Class::ALL.map(|class| con(kernel, class.code()));
    let (dead, still, periodic, moving, wall, other) =
        (dead?, still?, periodic?, moving?, wall?, other?);
    let one = con(kernel, 1)?;
    let single = truth(kernel, op::I_EQUAL, found, one)?;
    let kind = pick(kernel, single, still, periodic)?;
    let kind = pick(kernel, shifted, moving, kind)?;
    let kind = pick(kernel, matched, kind, other)?;
    let empty = truth(kernel, op::I_EQUAL, count, zero)?;
    let kind = pick(kernel, empty, dead, kind)?;
    let kind = pick(kernel, held, kind, other)?;
    let class = pick(kernel, walled, wall, kind)?;
    let lifted = sub(kernel, class, still)?;
    let three = con(kernel, 3)?;
    let repeating = truth(kernel, op::U_LESS_THAN, lifted, three)?;
    let period = pick(kernel, repeating, found, zero)?;
    let going = truth(kernel, op::I_EQUAL, class, moving)?;
    for slot in &mut moved {
        *slot = pick(kernel, going, *slot, zero)?;
    }
    let count = pick(kernel, held, count, zero)?;
    Ok(Judged {
        class,
        period,
        moved,
        count,
    })
}

/// The lane's window, run over its entries with `body`, which takes the
/// entry, whether it is one of the world's, the entry to read at and the
/// carried words; `carried` is what a lane starts with.
fn each_window<S, F>(
    kernel: &mut Kernel<U32>,
    layout: &Layout,
    start: S,
    body: F,
) -> Result<(), LaneError>
where
    S: FnOnce(&mut Kernel<U32>, Id) -> Result<Vec<Id>, LaneError>,
    F: FnOnce(&mut Kernel<U32>, Id, Vec<Id>) -> Result<(), LaneError>,
{
    let group = kernel.workgroup_index();
    let lane = kernel.local_index();
    let width = con(kernel, layout.subgroup)?;
    let base = mul(kernel, group, width)?;
    let window = add(kernel, base, lane)?;
    let windows = con(kernel, layout.windows)?;
    let inside = truth(kernel, op::U_LESS_THAN, window, windows)?;
    crate::live::lane_if(kernel, inside, |kernel| {
        let carried = start(kernel, window)?;
        body(kernel, window, carried)
    })
}

struct Weighed {
    real: Id,
    judged: Judged,
    hit: Id,
    dropped: Id,
}

fn excluded(kernel: &mut Kernel<U32>, layout: &Layout, count: Id) -> Result<Id, LaneError> {
    let mut base = con(kernel, 0)?;
    let mut half = EXCLUDE_MOST / 2;
    while half > 0 {
        let first = con(kernel, EXCLUDE + half - 1)?;
        let place = add(kernel, base, first)?;
        let held = kernel.load_at(layout.binding, place)?;
        let less = truth(kernel, op::U_LESS_THAN, held, count)?;
        let step = con(kernel, half)?;
        let zero = con(kernel, 0)?;
        let step = pick(kernel, less, step, zero)?;
        base = add(kernel, base, step)?;
        half /= 2;
    }
    let first = con(kernel, EXCLUDE)?;
    let place = add(kernel, base, first)?;
    let held = kernel.load_at(layout.binding, place)?;
    let equal = truth(kernel, op::I_EQUAL, held, count)?;
    let on = head(kernel, layout.binding, EXCLUDING)?;
    let zero = con(kernel, 0)?;
    let on = truth(kernel, op::I_NOT_EQUAL, on, zero)?;
    both(kernel, equal, on)
}

fn wanted(kernel: &mut Kernel<U32>, layout: &Layout, entry: Id) -> Result<Weighed, LaneError> {
    let entries = con(kernel, layout.entries)?;
    let real = truth(kernel, op::U_LESS_THAN, entry, entries)?;
    let zero = con(kernel, 0)?;
    let at = pick(kernel, real, entry, zero)?;
    let judged = classify(kernel, layout, at)?;
    let want = head(kernel, layout.binding, WANT)?;
    let picked = bit_of(kernel, want, judged.class)?;
    let picked = truth(kernel, op::I_NOT_EQUAL, picked, zero)?;
    let cursor = head(kernel, layout.binding, CURSOR)?;
    let early = truth(kernel, op::U_LESS_THAN, entry, cursor)?;
    let kind = kernel.module().type_bool()?;
    let late = kernel.module().unary(LOGICAL_NOT, kind, early)?;
    let chosen = both(kernel, real, picked)?;
    let dropped = excluded(kernel, layout, judged.count)?;
    let dropped = both(kernel, chosen, dropped)?;
    let kept = kernel.module().unary(LOGICAL_NOT, kind, dropped)?;
    let hit = both(kernel, chosen, late)?;
    let hit = both(kernel, hit, kept)?;
    Ok(Weighed {
        real,
        judged,
        hit,
        dropped,
    })
}

const LOGICAL_NOT: u16 = 168;

/// The first pass: every entry of the window classified, each class added
/// to the totals, and the window's hits from the cursor on counted.
fn count_module(layout: &Layout) -> Result<Vec<u32>, LaneError> {
    let mut kernel = opened(layout)?;
    let binding = layout.binding;
    each_window(
        &mut kernel,
        layout,
        |kernel, _| {
            let zero = con(kernel, 0)?;
            Ok(vec![zero; Class::ALL.len() + 2])
        },
        |kernel, window, initial| {
            let uint = kernel.index_type();
            let run = con(kernel, layout.run)?;
            let begin = mul(kernel, window, run)?;
            let held = kernel.repeat_rolled_many(
                layout.run,
                uint,
                &initial,
                |kernel, held, counter| {
                    let entry = add(kernel, begin, counter)?;
                    let Weighed {
                        real,
                        judged,
                        hit,
                        dropped,
                    } = wanted(kernel, layout, entry)?;
                    let one = con(kernel, 1)?;
                    let zero = con(kernel, 0)?;
                    let mut out = Vec::with_capacity(held.len());
                    for (class, &total) in Class::ALL.iter().zip(held) {
                        let code = con(kernel, class.code())?;
                        let this = truth(kernel, op::I_EQUAL, judged.class, code)?;
                        let this = both(kernel, real, this)?;
                        let step = pick(kernel, this, one, zero)?;
                        out.push(add(kernel, total, step)?);
                    }
                    let found = held
                        .get(Class::ALL.len())
                        .copied()
                        .ok_or(LaneError::BadCarry {
                            given: held.len(),
                            wanted: Class::ALL.len() + 2,
                        })?;
                    let step = pick(kernel, hit, one, zero)?;
                    out.push(add(kernel, found, step)?);
                    let left =
                        held.get(Class::ALL.len() + 1)
                            .copied()
                            .ok_or(LaneError::BadCarry {
                                given: held.len(),
                                wanted: Class::ALL.len() + 2,
                            })?;
                    let step = pick(kernel, dropped, one, zero)?;
                    out.push(add(kernel, left, step)?);
                    Ok(out)
                },
            )?;
            for (at, &total) in (TOTALS..).zip(held.iter().take(Class::ALL.len())) {
                let place = con(kernel, at)?;
                atomic_at(kernel, op::ATOMIC_I_ADD, binding, place, total)?;
            }
            let found = held
                .get(Class::ALL.len())
                .copied()
                .ok_or(LaneError::BadCarry {
                    given: held.len(),
                    wanted: Class::ALL.len() + 2,
                })?;
            let left = held
                .get(Class::ALL.len() + 1)
                .copied()
                .ok_or(LaneError::BadCarry {
                    given: held.len(),
                    wanted: Class::ALL.len() + 2,
                })?;
            let place = con(kernel, EXCLUDED)?;
            atomic_at(kernel, op::ATOMIC_I_ADD, binding, place, left)?;
            let first = con(kernel, HEAD)?;
            let place = add(kernel, first, window)?;
            kernel.store_at(binding, place, found)
        },
    )?;
    kernel.finish()
}

/// The second pass, one workgroup: each lane sums a run of window counts,
/// the lanes' sums meet in shared memory, and each lane rewrites its run as
/// the exclusive prefix sum; the first lane stores the sum of all.
fn scan_module(layout: &Layout) -> Result<Vec<u32>, LaneError> {
    let mut kernel = opened(layout)?;
    let binding = layout.binding;
    let uint = kernel.index_type();
    let lanes = layout.subgroup.max(1);
    let chunk = layout.windows.div_ceil(lanes).max(1);
    let lane = kernel.local_index();
    let size = con(&mut kernel, chunk)?;
    let start = mul(&mut kernel, lane, size)?;
    let window_count = |kernel: &mut Kernel<U32>, counter: Id| -> Result<(Id, Id, Id), LaneError> {
        let window = add(kernel, start, counter)?;
        let windows = con(kernel, layout.windows)?;
        let real = truth(kernel, op::U_LESS_THAN, window, windows)?;
        let zero = con(kernel, 0)?;
        let at = pick(kernel, real, window, zero)?;
        let first = con(kernel, HEAD)?;
        let place = add(kernel, first, at)?;
        let held = kernel.load_at(binding, place)?;
        let held = pick(kernel, real, held, zero)?;
        Ok((real, place, held))
    };
    let nothing = con(&mut kernel, 0)?;
    let mine = kernel.repeat_rolled(chunk, uint, nothing, |kernel, sum, counter| {
        let (_, _, held) = window_count(kernel, counter)?;
        add(kernel, sum, held)
    })?;
    let shared = kernel.shared(lanes)?;
    kernel.store_shared(shared, lane, mine)?;
    kernel.barrier()?;
    let mut base = nothing;
    let mut all = nothing;
    for index in 0..lanes {
        let held = kernel.load_shared(shared, index)?;
        let at = con(&mut kernel, index)?;
        let before = truth(&mut kernel, op::U_LESS_THAN, at, lane)?;
        let taken = pick(&mut kernel, before, held, nothing)?;
        base = add(&mut kernel, base, taken)?;
        all = add(&mut kernel, all, held)?;
    }
    kernel.repeat_rolled(chunk, uint, base, |kernel, running, counter| {
        let (real, place, held) = window_count(kernel, counter)?;
        crate::live::lane_if(kernel, real, |kernel| {
            kernel.store_at(binding, place, running)
        })?;
        add(kernel, running, held)
    })?;
    let leader = truth(&mut kernel, op::I_EQUAL, lane, nothing)?;
    crate::live::lane_if(&mut kernel, leader, |kernel| {
        let place = con(kernel, FOUND)?;
        kernel.store_at(binding, place, all)
    })?;
    kernel.finish()
}

/// The last pass: every entry of the window classified again and each hit
/// written at its place, as long as the place is held.
fn write_module(layout: &Layout) -> Result<Vec<u32>, LaneError> {
    let mut kernel = opened(layout)?;
    let binding = layout.binding;
    each_window(
        &mut kernel,
        layout,
        |kernel, window| {
            let first = con(kernel, HEAD)?;
            let place = add(kernel, first, window)?;
            Ok(vec![kernel.load_at(binding, place)?])
        },
        |kernel, window, initial| {
            let uint = kernel.index_type();
            let run = con(kernel, layout.run)?;
            let begin = mul(kernel, window, run)?;
            let start = initial.first().copied().ok_or(LaneError::BadCarry {
                given: initial.len(),
                wanted: 1,
            })?;
            kernel.repeat_rolled(layout.run, uint, start, |kernel, place, counter| {
                let entry = add(kernel, begin, counter)?;
                let Weighed { judged, hit, .. } = wanted(kernel, layout, entry)?;
                let held = con(kernel, layout.held)?;
                let room = truth(kernel, op::U_LESS_THAN, place, held)?;
                let written = both(kernel, hit, room)?;
                crate::live::lane_if(kernel, written, |kernel| {
                    let width = con(kernel, HIT)?;
                    let along = mul(kernel, place, width)?;
                    let first = con(kernel, layout.hits_at())?;
                    let at = add(kernel, first, along)?;
                    let zero = con(kernel, 0)?;
                    let [dx, dy, dz] = judged.moved;
                    let words = [
                        entry,
                        judged.class,
                        judged.period,
                        dx,
                        dy,
                        dz,
                        judged.count,
                        zero,
                    ];
                    for (offset, value) in (0_u32..).zip(words) {
                        let offset = con(kernel, offset)?;
                        let slot = add(kernel, at, offset)?;
                        kernel.store_at(binding, slot, value)?;
                    }
                    Ok(())
                })?;
                let one = con(kernel, 1)?;
                let zero = con(kernel, 0)?;
                let step = pick(kernel, hit, one, zero)?;
                add(kernel, place, step)
            })?;
            Ok(())
        },
    )?;
    kernel.finish()
}

/// Builds the passes of the classes read of a world whose ring is `tail`,
/// whose `first_absorbed` entries are at binding `firsts`, with its own
/// words at `binding` and its passes to start at `pass`.
pub(crate) fn classifier(
    subgroup: u32,
    (binding, pass): (usize, usize),
    firsts: usize,
    tail: Tail,
) -> Result<(Classes, [Vec<u32>; 3]), Failed> {
    let entries = tail
        .tiles()
        .checked_mul(BITS)
        .ok_or_else(|| Refused::Malformed {
            what: format!(
                "{} tiles of 32 bits pass the entries one read can number",
                tail.tiles()
            ),
        })?;
    let (run, windows, held) = cut(entries);
    let layout = Layout {
        subgroup,
        ring: u32::try_from(tail.binding)?,
        firsts: u32::try_from(firsts)?,
        binding: u32::try_from(binding)?,
        slots: tail.slots(),
        slot_words: u32::try_from(tail.slot_words())?,
        entries,
        run,
        windows,
        held,
    };
    let counted = count_module(&layout)?;
    let scanned = scan_module(&layout)?;
    let written = write_module(&layout)?;
    Ok((
        Classes {
            binding,
            pass,
            windows,
            held,
            groups: windows.div_ceil(subgroup.max(1)),
        },
        [counted, scanned, written],
    ))
}

impl World<'_> {
    /// The classes read at the world's frame: every tile and bit classified
    /// on the device, the totals of each class, and the tiles and bits of a
    /// class in `want` from entry `cursor` on, at most [`HITS_MOST`] of them.
    pub fn tile_classes(
        &mut self,
        want: &[Class],
        exclude: &[u32],
        cursor: u64,
    ) -> Result<Classified, Failed> {
        let (Some(tail), Some(classes)) = (self.tail, self.classes) else {
            return Err(Box::new(Refused::Malformed {
                what: "the world's tiles have no tail, so it has no classes read".to_owned(),
            }));
        };
        if want.is_empty() {
            return Err(Box::new(Refused::Malformed {
                what: "a classes read wants at least one class".to_owned(),
            }));
        }
        if exclude.len() > EXCLUDE_MOST as usize {
            return Err(Box::new(Refused::Malformed {
                what: format!(
                    "{} counts to leave out pass the {EXCLUDE_MOST} one classes read takes",
                    exclude.len()
                ),
            }));
        }
        let entries = u64::from(tail.tiles()) * u64::from(BITS);
        if cursor > entries {
            return Err(Box::new(Refused::Malformed {
                what: format!("entry {cursor} is past the world's {entries} entries"),
            }));
        }
        let flags = self.live.read(tail.binding, survey::HEAD as usize)?;
        self.words_read = self.words_read.saturating_add(flags.len() as u64);
        if flags.get(OVERFLOWED as usize).copied().unwrap_or_default() != 0 {
            return Err(Box::new(crate::host::Error::PoolFull {
                slots: self.pool.map_or(0, |held| held.capacity()),
            }));
        }
        if flags.get(DROPPED as usize).copied().unwrap_or_default() != 0 {
            return Err(Box::new(crate::host::Error::LostWrite));
        }
        let mask = want
            .iter()
            .fold(0_u32, |mask, class| mask | (1 << class.code()));
        let mut words = vec![0_u32; HEAD as usize];
        for (at, value) in [
            (FRAME, self.frame),
            (WANT, mask),
            (CURSOR, u32::try_from(cursor)?),
        ] {
            if let Some(slot) = words.get_mut(at as usize) {
                *slot = value;
            }
        }
        let mut sorted = exclude.to_vec();
        sorted.sort_unstable();
        if let Some(&last) = sorted.last() {
            if let Some(slot) = words.get_mut(EXCLUDING as usize) {
                *slot = 1;
            }
            for (at, slot) in words
                .iter_mut()
                .skip(EXCLUDE as usize)
                .take(EXCLUDE_MOST as usize)
                .enumerate()
            {
                *slot = sorted.get(at).copied().unwrap_or(last);
            }
        }
        self.live.write(classes.binding, &words)?;
        let quiet = vec![Groups::Fixed(0); classes.pass];
        let rest = vec![Groups::Fixed(0); self.passes.len().saturating_sub(classes.pass + 3)];
        let got = self.live.run_reading(
            &[
                &quiet,
                &[Groups::Fixed(classes.groups)],
                &[Groups::Fixed(1)],
                &[Groups::Fixed(classes.groups)],
                &rest,
            ],
            classes.binding,
            BACK as usize,
        )?;
        self.words_read = self.words_read.saturating_add(got.len() as u64);
        let found = got.get(FOUND as usize).copied().unwrap_or_default();
        let excluded = got.get(EXCLUDED as usize).copied().unwrap_or_default();
        let mut totals = [0_u64; 6];
        for (slot, at) in totals.iter_mut().zip(TOTALS..) {
            *slot = u64::from(got.get(at as usize).copied().unwrap_or_default());
        }
        let brought = found.min(classes.held);
        let hits = if brought == 0 {
            Vec::new()
        } else {
            let words = self.live.read_at(
                classes.binding,
                (HEAD + classes.windows) as usize,
                (brought * HIT) as usize,
            )?;
            self.words_read = self.words_read.saturating_add(words.len() as u64);
            words
                .as_chunks::<{ HIT as usize }>()
                .0
                .iter()
                .map(|hit| {
                    let class = Class::of_code(hit[1]).ok_or_else(|| {
                        Box::new(Refused::Malformed {
                            what: format!("the device wrote class {} for entry {}", hit[1], hit[0]),
                        }) as Failed
                    })?;
                    Ok(Hit {
                        entry: u64::from(hit[0]),
                        class,
                        period: hit[2],
                        moved: [hit[3], hit[4], hit[5]].map(|word| word.cast_signed()),
                        count: hit[6],
                    })
                })
                .collect::<Result<Vec<_>, Failed>>()?
        };
        Ok(Classified {
            totals,
            found: u64::from(found),
            excluded: u64::from(excluded),
            hits,
        })
    }

    /// The words the classes read keeps on the device; 0 for a world whose
    /// tiles keep no tail.
    #[must_use]
    pub const fn classes_words(&self) -> usize {
        match self.classes {
            Some(classes) => classes.words(),
            None => 0,
        }
    }
}
