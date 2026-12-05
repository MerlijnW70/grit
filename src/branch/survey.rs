//! The tiles read: for every tile and bit of a world with tiles, the live
//! count, the least and greatest tile-local corner of the cells with that
//! bit set, and a fingerprint of those cells relative to the least corner,
//! all made on the device.
//!
//! The passes run in one submission over a window of tiles: one resets the
//! window's records, the next adds each cell to the count and the corners of
//! its tile and bit, and the last, which sees the finished least corner, adds
//! `fmix32` of every cell's offset from it into the hash.
//! A lane takes a segment of cells along x that lies inside one tile, and in
//! a sparse world inside one brick, so the cells of a segment share their
//! tile, y and z. A sparse lane reads the pool only for a held brick, takes
//! a uniform brick's value for each of its cells, and leaves a uniform
//! brick of 0 at once.

use simdr::kernel::{Kernel, Shape};
use simdr::lanes::{LaneError, U32};
use simdr::module::{Id, op};
use simdr::spec::{MemorySemantics, Scope};

use crate::border::{BITS, Tiles};
use crate::bricks::{self, Bricks, ENTRY, UNIFORM, VALUE};
use crate::layout::Windows;
use crate::live::{lane_if, state_load};
use crate::resident::Groups;

use super::{Failed, Refused, World};

/// The most tiles one window of the read covers; a world with more tiles
/// is read a window at a time.
pub const WINDOW_TILES: u32 = 1 << 12;

/// Words of one record: count, least x, y and z, greatest x, y and z, hash.
pub const RECORD: u32 = 8;

/// The longest segment of cells one lane takes.
const SEGMENT_MOST: u32 = 32;

const FIRST: u32 = 0;
const COUNT: u32 = 1;
const START: u32 = 2;
const VALUES: u32 = 3;
const STRIDE: u32 = 4;
const OVERFLOWED: u32 = 5;
const DROPPED: u32 = 6;
const HEAD: u32 = 8;

const LOGICAL_NOT: u16 = 168;

const ATOMIC_U_MIN: u16 = 237;
const ATOMIC_U_MAX: u16 = 239;

const LEAST_X: u32 = 1;
const MOST_X: u32 = 4;
const HASH: u32 = 7;

/// The numbers of one tile and bit, as the device made them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Surveyed {
    pub count: u32,
    pub least: [u32; 3],
    pub most: [u32; 3],
    pub hash: u32,
}

/// MurmurHash3's 32-bit finaliser, on the host; the device computes the
/// same words.
#[must_use]
pub const fn fmix32(mut h: u32) -> u32 {
    h ^= h >> 16;
    h = h.wrapping_mul(0x85eb_ca6b);
    h ^= h >> 13;
    h = h.wrapping_mul(0xc2b2_ae35);
    h ^= h >> 16;
    h
}

/// The binding and passes the read uses, fixed when the world is built.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Survey {
    binding: usize,
    window: u32,
    pass: usize,
    groups: [u32; 3],
}

impl Survey {
    #[must_use]
    pub const fn words(&self) -> usize {
        (HEAD + self.window * BITS * RECORD) as usize
    }
}

/// The words the read keeps on the device for a world of `size` cut into
/// `tiles`.
#[must_use]
pub fn words_for(tiles: Tiles, size: [u32; 3]) -> usize {
    let window = tiles.count(size).min(u64::from(WINDOW_TILES));
    usize::try_from(u64::from(HEAD) + window * u64::from(BITS * RECORD)).unwrap_or(usize::MAX)
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum Source {
    Dense(Windows),
    Sparse(Bricks),
}

struct Built {
    subgroup: u32,
    binding: u32,
    size: [u32; 3],
    tiles: Tiles,
    segment: u32,
    units: u32,
    trips: u32,
    source: Source,
}

fn con(kernel: &mut Kernel<U32>, value: u32) -> Result<Id, LaneError> {
    Ok(kernel.module().constant_u32(value)?)
}

fn num(kernel: &mut Kernel<U32>, code: u16, left: Id, right: Id) -> Result<Id, LaneError> {
    let uint = kernel.index_type();
    Ok(kernel.module().binary(code, uint, left, right)?)
}

fn add(kernel: &mut Kernel<U32>, left: Id, right: Id) -> Result<Id, LaneError> {
    let uint = kernel.index_type();
    Ok(kernel.module().i_add(uint, left, right)?)
}

fn sub(kernel: &mut Kernel<U32>, left: Id, right: Id) -> Result<Id, LaneError> {
    let uint = kernel.index_type();
    Ok(kernel.module().i_sub(uint, left, right)?)
}

fn mul(kernel: &mut Kernel<U32>, left: Id, right: Id) -> Result<Id, LaneError> {
    let uint = kernel.index_type();
    Ok(kernel.module().i_mul(uint, left, right)?)
}

fn shr(kernel: &mut Kernel<U32>, value: Id, by: u32) -> Result<Id, LaneError> {
    let by = con(kernel, by)?;
    num(kernel, op::SHIFT_RIGHT_LOGICAL, value, by)
}

fn shl(kernel: &mut Kernel<U32>, value: Id, by: u32) -> Result<Id, LaneError> {
    let by = con(kernel, by)?;
    num(kernel, op::SHIFT_LEFT_LOGICAL, value, by)
}

/// `value` modulo `side`, a power of two.
fn low(kernel: &mut Kernel<U32>, value: Id, side: u32) -> Result<Id, LaneError> {
    let mask = con(kernel, side.wrapping_sub(1))?;
    num(kernel, op::BITWISE_AND, value, mask)
}

fn truth(kernel: &mut Kernel<U32>, code: u16, left: Id, right: Id) -> Result<Id, LaneError> {
    let kind = kernel.module().type_bool()?;
    Ok(kernel.module().binary(code, kind, left, right)?)
}

fn both(kernel: &mut Kernel<U32>, left: Id, right: Id) -> Result<Id, LaneError> {
    let kind = kernel.module().type_bool()?;
    Ok(kernel.module().logical_and(kind, left, right)?)
}

fn pick(kernel: &mut Kernel<U32>, when: Id, yes: Id, other: Id) -> Result<Id, LaneError> {
    let uint = kernel.index_type();
    Ok(kernel.module().select(uint, when, yes, other)?)
}

fn head(kernel: &mut Kernel<U32>, binding: u32, at: u32) -> Result<Id, LaneError> {
    let place = con(kernel, at)?;
    kernel.load_at(binding, place)
}

fn atomic_at(
    kernel: &mut Kernel<U32>,
    code: u16,
    binding: u32,
    index: Id,
    value: Id,
) -> Result<(), LaneError> {
    let pointer = kernel.element_pointer_to(binding, index)?;
    let element = kernel.element();
    let scope = kernel.module().scope(Scope::Device)?;
    let semantics = kernel.module().memory_semantics(MemorySemantics::None)?;
    kernel
        .module()
        .atomic(code, element, pointer, scope, semantics, value)?;
    Ok(())
}

fn bit_of(kernel: &mut Kernel<U32>, word: Id, bit: Id) -> Result<Id, LaneError> {
    let shifted = num(kernel, op::SHIFT_RIGHT_LOGICAL, word, bit)?;
    let one = con(kernel, 1)?;
    num(kernel, op::BITWISE_AND, shifted, one)
}

/// `fmix32` on the device, on wrapping 32-bit words.
fn fmix(kernel: &mut Kernel<U32>, word: Id) -> Result<Id, LaneError> {
    let mut h = word;
    for (by, times) in [(16, Some(0x85eb_ca6b)), (13, Some(0xc2b2_ae35)), (16, None)] {
        let shifted = shr(kernel, h, by)?;
        h = num(kernel, op::BITWISE_XOR, h, shifted)?;
        if let Some(times) = times {
            let times = con(kernel, times)?;
            h = mul(kernel, h, times)?;
        }
    }
    Ok(h)
}

/// The lane's unit, `trips` units a lane, each at most `units`.
fn each_unit<F>(kernel: &mut Kernel<U32>, built: &Built, mut body: F) -> Result<(), LaneError>
where
    F: FnMut(&mut Kernel<U32>, Id) -> Result<(), LaneError>,
{
    let uint = kernel.index_type();
    let group = kernel.workgroup_index();
    let lane = kernel.local_index();
    let width = con(kernel, built.subgroup)?;
    let base = mul(kernel, group, width)?;
    let at = add(kernel, base, lane)?;
    let per = con(kernel, built.trips)?;
    let begin = mul(kernel, at, per)?;
    let mut one = |kernel: &mut Kernel<U32>, unit: Id| {
        let units = con(kernel, built.units)?;
        let valid = truth(kernel, op::U_LESS_THAN, unit, units)?;
        lane_if(kernel, valid, |kernel| body(kernel, unit))
    };
    if built.trips <= 1 {
        return one(kernel, begin);
    }
    let nothing = con(kernel, 0)?;
    kernel.repeat_rolled(built.trips, uint, nothing, |kernel, carried, counter| {
        let unit = add(kernel, begin, counter)?;
        one(kernel, unit)?;
        Ok(carried)
    })?;
    Ok(())
}

/// Where a unit's segment lies: its first cell, and the word offset of that
/// cell from the start of its plane (dense) or of its brick (sparse), with
/// the brick.
struct Segment {
    point: [Id; 3],
    offset: Id,
    brick: Id,
}

fn segment_of(kernel: &mut Kernel<U32>, built: &Built, unit: Id) -> Result<Segment, LaneError> {
    let segment = built.segment;
    match &built.source {
        Source::Dense(_) => {
            let [wide, deep, _] = built.size;
            let along = wide / segment;
            let seg = low(kernel, unit, along)?;
            let row = shr(kernel, unit, along.trailing_zeros())?;
            let x = shl(kernel, seg, segment.trailing_zeros())?;
            let y = low(kernel, row, deep)?;
            let z = shr(kernel, row, deep.trailing_zeros())?;
            let offset = shl(kernel, unit, segment.trailing_zeros())?;
            Ok(Segment {
                point: [x, y, z],
                offset,
                brick: unit,
            })
        }
        Source::Sparse(held) => {
            let sides = held.sides();
            let per = u32::try_from(held.cells()).unwrap_or(u32::MAX) / segment;
            let brick = shr(kernel, unit, per.trailing_zeros())?;
            let seg = low(kernel, unit, per)?;
            let along = sides[0] / segment;
            let sx = low(kernel, seg, along)?;
            let row = shr(kernel, seg, along.trailing_zeros())?;
            let ly = low(kernel, row, sides[1])?;
            let lz = shr(kernel, row, sides[1].trailing_zeros())?;
            let lattice = held.lattice();
            let bx = low(kernel, brick, lattice[0])?;
            let rest = shr(kernel, brick, lattice[0].trailing_zeros())?;
            let by = low(kernel, rest, lattice[1])?;
            let bz = shr(kernel, rest, lattice[1].trailing_zeros())?;
            let inside = [shl(kernel, sx, segment.trailing_zeros())?, ly, lz];
            let mut point = [bx, by, bz];
            for ((slot, side), within) in point.iter_mut().zip(sides).zip(inside) {
                let origin = shl(kernel, *slot, side.trailing_zeros())?;
                *slot = add(kernel, origin, within)?;
            }
            let offset = shl(kernel, seg, segment.trailing_zeros())?;
            Ok(Segment {
                point,
                offset,
                brick,
            })
        }
    }
}

/// The tile of `point`, numbered x fastest, then y, then z.
fn tile_of(kernel: &mut Kernel<U32>, built: &Built, point: [Id; 3]) -> Result<Id, LaneError> {
    let lattice = built.tiles.lattice(built.size);
    let mut at = point;
    for (slot, side) in at.iter_mut().zip(built.tiles.side()) {
        *slot = shr(kernel, *slot, side.trailing_zeros())?;
    }
    let layer = shl(kernel, at[2], lattice[1].trailing_zeros())?;
    let row = add(kernel, layer, at[1])?;
    let lifted = shl(kernel, row, lattice[0].trailing_zeros())?;
    add(kernel, lifted, at[0])
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Bounds,
    Hash,
}

/// The work of one segment whose words `word` gives, cell by cell.
fn segment_work<W>(
    kernel: &mut Kernel<U32>,
    built: &Built,
    stage: Stage,
    (record, local): (Id, [Id; 3]),
    word: &mut W,
) -> Result<(), LaneError>
where
    W: FnMut(&mut Kernel<U32>, Id) -> Result<Id, LaneError>,
{
    let uint = kernel.index_type();
    let segment = built.segment;
    let nothing = con(kernel, 0)?;
    let any = kernel.repeat_rolled(segment, uint, nothing, |kernel, carried, cell| {
        let here = word(kernel, cell)?;
        num(kernel, op::BITWISE_OR, carried, here)
    })?;
    let none = con(kernel, 0)?;
    let some = truth(kernel, op::I_NOT_EQUAL, any, none)?;
    lane_if(kernel, some, |kernel| {
        let nothing = con(kernel, 0)?;
        kernel.repeat_rolled(BITS, uint, nothing, |kernel, carried, bit| {
            let on = bit_of(kernel, any, bit)?;
            let zero = con(kernel, 0)?;
            let on = truth(kernel, op::I_NOT_EQUAL, on, zero)?;
            lane_if(kernel, on, |kernel| {
                let width = con(kernel, RECORD)?;
                let along = mul(kernel, bit, width)?;
                let at = add(kernel, record, along)?;
                match stage {
                    Stage::Bounds => bounded(kernel, built, (at, local), bit, word),
                    Stage::Hash => hashed(kernel, built, (at, local), bit, word),
                }
            })?;
            Ok(carried)
        })?;
        Ok(())
    })
}

fn bounded<W>(
    kernel: &mut Kernel<U32>,
    built: &Built,
    (at, local): (Id, [Id; 3]),
    bit: Id,
    word: &mut W,
) -> Result<(), LaneError>
where
    W: FnMut(&mut Kernel<U32>, Id) -> Result<Id, LaneError>,
{
    let uint = kernel.index_type();
    let nothing = con(kernel, 0)?;
    let full = con(kernel, u32::MAX)?;
    let held = kernel.repeat_rolled_many(
        built.segment,
        uint,
        &[nothing, full, nothing],
        |kernel, held, cell| {
            let missing = || LaneError::BadCarry {
                given: held.len(),
                wanted: 3,
            };
            let count = held.first().copied().ok_or_else(missing)?;
            let least = held.get(1).copied().ok_or_else(missing)?;
            let most = held.get(2).copied().ok_or_else(missing)?;
            let here = word(kernel, cell)?;
            let low_bit = bit_of(kernel, here, bit)?;
            let zero = con(kernel, 0)?;
            let set = truth(kernel, op::I_NOT_EQUAL, low_bit, zero)?;
            let count = add(kernel, count, low_bit)?;
            let sooner = truth(kernel, op::U_LESS_THAN, cell, least)?;
            let first = both(kernel, set, sooner)?;
            let least = pick(kernel, first, cell, least)?;
            let most = pick(kernel, set, cell, most)?;
            Ok(vec![count, least, most])
        },
    )?;
    let missing = || LaneError::BadCarry {
        given: held.len(),
        wanted: 3,
    };
    let count = held.first().copied().ok_or_else(missing)?;
    let least = held.get(1).copied().ok_or_else(missing)?;
    let most = held.get(2).copied().ok_or_else(missing)?;
    let binding = built.binding;
    atomic_at(kernel, op::ATOMIC_I_ADD, binding, at, count)?;
    let least_x = add(kernel, local[0], least)?;
    let most_x = add(kernel, local[0], most)?;
    let least = [least_x, local[1], local[2]];
    let most = [most_x, local[1], local[2]];
    for (axis, (low, high)) in (0_u32..).zip(least.into_iter().zip(most)) {
        let offset = con(kernel, LEAST_X + axis)?;
        let place = add(kernel, at, offset)?;
        atomic_at(kernel, ATOMIC_U_MIN, binding, place, low)?;
        let offset = con(kernel, MOST_X + axis)?;
        let place = add(kernel, at, offset)?;
        atomic_at(kernel, ATOMIC_U_MAX, binding, place, high)?;
    }
    Ok(())
}

fn hashed<W>(
    kernel: &mut Kernel<U32>,
    built: &Built,
    (at, local): (Id, [Id; 3]),
    bit: Id,
    word: &mut W,
) -> Result<(), LaneError>
where
    W: FnMut(&mut Kernel<U32>, Id) -> Result<Id, LaneError>,
{
    let uint = kernel.index_type();
    let binding = built.binding;
    let mut least = [at; 3];
    for (axis, slot) in (0_u32..).zip(least.iter_mut()) {
        let offset = con(kernel, LEAST_X + axis)?;
        let place = add(kernel, at, offset)?;
        *slot = kernel.load_at(binding, place)?;
    }
    let dy = sub(kernel, local[1], least[1])?;
    let dy = shl(kernel, dy, 10)?;
    let dz = sub(kernel, local[2], least[2])?;
    let dz = shl(kernel, dz, 20)?;
    let high = num(kernel, op::BITWISE_OR, dy, dz)?;
    let start = sub(kernel, local[0], least[0])?;
    let nothing = con(kernel, 0)?;
    let sum = kernel.repeat_rolled(built.segment, uint, nothing, |kernel, carried, cell| {
        let here = word(kernel, cell)?;
        let low_bit = bit_of(kernel, here, bit)?;
        let zero = con(kernel, 0)?;
        let set = truth(kernel, op::I_NOT_EQUAL, low_bit, zero)?;
        let dx = add(kernel, start, cell)?;
        let key = num(kernel, op::BITWISE_OR, dx, high)?;
        let mixed = fmix(kernel, key)?;
        let taken = pick(kernel, set, mixed, zero)?;
        add(kernel, carried, taken)
    })?;
    let offset = con(kernel, HASH)?;
    let place = add(kernel, at, offset)?;
    atomic_at(kernel, op::ATOMIC_I_ADD, binding, place, sum)
}

fn opened(built: &Built) -> Result<Kernel<U32>, LaneError> {
    Kernel::<U32>::new(Shape::new(
        built.subgroup,
        built.subgroup,
        built.binding + 1,
    ))
}

/// The bounds or the hash pass: every cell of the window's tiles added to its
/// tile and bit.
fn stage_module(built: &Built, stage: Stage) -> Result<Vec<u32>, LaneError> {
    let mut kernel = opened(built)?;
    let binding = built.binding;
    if let (Stage::Bounds, Source::Sparse(held)) = (stage, &built.source) {
        let group = kernel.workgroup_index();
        let lane = kernel.local_index();
        let nothing = con(&mut kernel, 0)?;
        let first = num(&mut kernel, op::BITWISE_OR, group, lane)?;
        let leader = truth(&mut kernel, op::I_EQUAL, first, nothing)?;
        let slots = held.slots();
        lane_if(&mut kernel, leader, |kernel| {
            for (from, into) in [(bricks::OVERFLOW, OVERFLOWED), (bricks::LOST, DROPPED)] {
                let flag = head(kernel, slots, from as u32)?;
                let place = con(kernel, into)?;
                kernel.store_at(binding, place, flag)?;
            }
            Ok(())
        })?;
    }
    each_unit(&mut kernel, built, |kernel, unit| {
        let Segment {
            point,
            offset,
            brick,
        } = segment_of(kernel, built, unit)?;
        let tile = tile_of(kernel, built, point)?;
        let first = head(kernel, binding, FIRST)?;
        let relative = sub(kernel, tile, first)?;
        let count = head(kernel, binding, COUNT)?;
        let inside = truth(kernel, op::U_LESS_THAN, relative, count)?;
        lane_if(kernel, inside, |kernel| {
            let per = con(kernel, BITS * RECORD)?;
            let along = mul(kernel, relative, per)?;
            let start = con(kernel, HEAD)?;
            let record = add(kernel, start, along)?;
            let mut local = point;
            for (slot, side) in local.iter_mut().zip(built.tiles.side()) {
                *slot = low(kernel, *slot, side)?;
            }
            let start = head(kernel, binding, START)?;
            match &built.source {
                Source::Dense(windows) => {
                    let windows = *windows;
                    let base = add(kernel, start, offset)?;
                    segment_work(
                        kernel,
                        built,
                        stage,
                        (record, local),
                        &mut |kernel, cell| {
                            let at = add(kernel, base, cell)?;
                            state_load(kernel, windows, at)
                        },
                    )
                }
                Source::Sparse(held) => {
                    let table = held.table();
                    let windows = held.windows();
                    let four = con(kernel, ENTRY as u32)?;
                    let entry_at = mul(kernel, brick, four)?;
                    let slot = kernel.load_at(table, entry_at)?;
                    let uniform = con(kernel, UNIFORM)?;
                    let pooled = truth(kernel, op::I_NOT_EQUAL, slot, uniform)?;
                    lane_if(kernel, pooled, |kernel| {
                        let cells = con(kernel, u32::try_from(held.cells()).unwrap_or(u32::MAX))?;
                        let lifted = mul(kernel, slot, cells)?;
                        let base = add(kernel, start, lifted)?;
                        let base = add(kernel, base, offset)?;
                        segment_work(
                            kernel,
                            built,
                            stage,
                            (record, local),
                            &mut |kernel, cell| {
                                let at = add(kernel, base, cell)?;
                                state_load(kernel, windows, at)
                            },
                        )
                    })?;
                    let kind = kernel.module().type_bool()?;
                    let flat = kernel.module().unary(LOGICAL_NOT, kind, pooled)?;
                    lane_if(kernel, flat, |kernel| {
                        let values = head(kernel, binding, VALUES)?;
                        let stride = head(kernel, binding, STRIDE)?;
                        let along = mul(kernel, brick, stride)?;
                        let at = add(kernel, values, along)?;
                        let value = kernel.load_at(table, at)?;
                        segment_work(kernel, built, stage, (record, local), &mut |_, _| Ok(value))
                    })
                }
            }
        })
    })?;
    kernel.finish()
}

/// The reset pass: every record of the window back to no cell.
fn reset_module(built: &Built, window: u32) -> Result<(Vec<u32>, u32), LaneError> {
    let records = window * BITS;
    let (trips, groups) = trips_of(u64::from(records), built.subgroup);
    let reset = Built {
        units: records,
        trips,
        ..*built
    };
    let mut kernel = opened(&reset)?;
    let binding = reset.binding;
    each_unit(&mut kernel, &reset, |kernel, unit| {
        let count = head(kernel, binding, COUNT)?;
        let bits = con(kernel, BITS)?;
        let listed = mul(kernel, count, bits)?;
        let inside = truth(kernel, op::U_LESS_THAN, unit, listed)?;
        lane_if(kernel, inside, |kernel| {
            let width = con(kernel, RECORD)?;
            let along = mul(kernel, unit, width)?;
            let start = con(kernel, HEAD)?;
            let record = add(kernel, start, along)?;
            for slot in 0..RECORD {
                let value = if (LEAST_X..MOST_X).contains(&slot) {
                    u32::MAX
                } else {
                    0
                };
                let offset = con(kernel, slot)?;
                let place = add(kernel, record, offset)?;
                let value = con(kernel, value)?;
                kernel.store_at(binding, place, value)?;
            }
            Ok(())
        })
    })?;
    Ok((kernel.finish()?, groups))
}

fn trips_of(units: u64, subgroup: u32) -> (u32, u32) {
    let reach = u64::from(subgroup.max(1)) * u64::from(bricks::MOST_GROUPS);
    let trips = units.div_ceil(reach).max(1);
    let groups = units.div_ceil(u64::from(subgroup.max(1)) * trips).max(1);
    (
        u32::try_from(trips).unwrap_or(u32::MAX),
        u32::try_from(groups).unwrap_or(u32::MAX),
    )
}

impl Built {
    const fn source_cells(&self) -> u64 {
        match &self.source {
            Source::Dense(_) => self.size[0] as u64 * self.size[1] as u64 * self.size[2] as u64,
            Source::Sparse(held) => held.count() as u64 * held.cells() as u64,
        }
    }
}

/// Builds the passes of the read for a world of `size` cut into
/// `tiles`, with its records at `binding`, its passes to start at `pass`.
pub(crate) fn surveyor(
    subgroup: u32,
    (binding, pass): (usize, usize),
    (size, tiles): ([u32; 3], Tiles),
    source: Source,
) -> Result<(Survey, [Vec<u32>; 3]), Failed> {
    let mut segment = tiles.side()[0].min(SEGMENT_MOST);
    if let Source::Sparse(held) = &source {
        segment = segment.min(held.sides()[0]);
    }
    let window = u32::try_from(tiles.count(size).min(u64::from(WINDOW_TILES)))?;
    let mut built = Built {
        subgroup,
        binding: u32::try_from(binding)?,
        size,
        tiles,
        segment,
        units: 0,
        trips: 1,
        source,
    };
    let units = built.source_cells() / u64::from(segment);
    let (trips, groups) = trips_of(units, subgroup);
    built.units = u32::try_from(units)?;
    built.trips = trips;
    let (reset, reset_groups) = reset_module(&built, window)?;
    let bounds = stage_module(&built, Stage::Bounds)?;
    let hash = stage_module(&built, Stage::Hash)?;
    Ok((
        Survey {
            binding,
            window,
            pass,
            groups: [reset_groups, groups, groups],
        },
        [reset, bounds, hash],
    ))
}

impl World<'_> {
    /// The numbers of every tile and bit of tiles `first` to `first + count
    /// - 1` on `plane`, made on the device; `count` is at most the window
    /// [`WINDOW_TILES`] allows.
    pub fn tile_survey(
        &mut self,
        plane: u32,
        first: u32,
        count: u32,
    ) -> Result<Vec<Surveyed>, Failed> {
        let Some(survey) = self.survey else {
            return Err(Box::new(Refused::Malformed {
                what: "the world has no tiles, so it has no tiles read".to_owned(),
            }));
        };
        if plane >= self.planes() {
            return Err(Box::new(Refused::Malformed {
                what: format!("plane {plane} is past the world's {} planes", self.planes()),
            }));
        }
        let tiles = self.tiles().map_or(0, |tiles| tiles.count(self.size()));
        if count == 0 || count > survey.window || u64::from(first) + u64::from(count) > tiles {
            return Err(Box::new(Refused::Malformed {
                what: format!(
                    "tiles {first} and {count} after it are not inside one window of {} of the world's {tiles} tiles",
                    survey.window
                ),
            }));
        }
        let (start, values, stride) = match self.pool {
            Some(held) => {
                let (values, stride) = if plane == 0 {
                    (VALUE as u32, ENTRY as u32)
                } else {
                    (held.plane_values(plane as usize), 1)
                };
                (held.plane_start(plane as usize), values, stride)
            }
            None => (u32::try_from(plane as usize * self.grid.cells())?, 0, 0),
        };
        let mut words = vec![0_u32; HEAD as usize];
        for (at, value) in [
            (FIRST, first),
            (COUNT, count),
            (START, start),
            (VALUES, values),
            (STRIDE, stride),
        ] {
            if let Some(slot) = words.get_mut(at as usize) {
                *slot = value;
            }
        }
        self.live.write(survey.binding, &words)?;
        let quiet = vec![Groups::Fixed(0); survey.pass];
        let [reset, bounds, hash] = survey.groups;
        let rest = vec![Groups::Fixed(0); self.passes.len().saturating_sub(survey.pass + 3)];
        let length = (HEAD + count * BITS * RECORD) as usize;
        let got = self.live.run_reading(
            &[
                &quiet,
                &[Groups::Fixed(reset)],
                &[Groups::Fixed(bounds)],
                &[Groups::Fixed(hash)],
                &rest,
            ],
            survey.binding,
            length,
        )?;
        self.words_read = self.words_read.saturating_add(got.len() as u64);
        if got.get(OVERFLOWED as usize).copied().unwrap_or_default() != 0 {
            return Err(Box::new(crate::host::Error::PoolFull {
                slots: self.pool.map_or(0, |held| held.capacity()),
            }));
        }
        if got.get(DROPPED as usize).copied().unwrap_or_default() != 0 {
            return Err(Box::new(crate::host::Error::LostWrite));
        }
        let records = got.get(HEAD as usize..).unwrap_or_default();
        Ok(records
            .as_chunks::<{ RECORD as usize }>()
            .0
            .iter()
            .map(|record| Surveyed {
                count: record[0],
                least: [record[1], record[2], record[3]],
                most: [record[4], record[5], record[6]],
                hash: record[7],
            })
            .collect())
    }

    /// The tiles one window of the tiles read covers; 0 for a world without
    /// tiles.
    #[must_use]
    pub const fn survey_window(&self) -> u32 {
        match self.survey {
            Some(survey) => survey.window,
            None => 0,
        }
    }

    /// The words the tiles read keeps on the device; 0 for a world without
    /// tiles.
    #[must_use]
    pub const fn survey_words(&self) -> usize {
        match self.survey {
            Some(survey) => survey.words(),
            None => 0,
        }
    }
}
