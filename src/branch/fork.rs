use crate::layout::Windows;
use crate::live;
use crate::resident::Resident;

use super::survey::Tail;
use super::{Absorbed, Failed, Refused, World, bound_of, built_from};

/// The words of the ring copied at a time.
const RING_CHUNK: usize = 1 << 22;

fn copied(
    from: &mut Resident<'_>,
    into: &mut Resident<'_>,
    (sizes, absorbed, tail): (&[usize], Option<Absorbed>, Option<Tail>),
    reach: Option<(Windows, usize)>,
) -> Result<(), Failed> {
    if let Some(absorbed) = absorbed {
        let held = from.read(absorbed.binding, absorbed.words)?;
        into.write(absorbed.binding, &held)?;
    }
    if let Some(tail) = tail {
        let mut at = 0;
        while at < tail.words() {
            let run = RING_CHUNK.min(tail.words() - at);
            let held = from.read_at(tail.binding, at, run)?;
            into.write_at(tail.binding, at, &held)?;
            at += run;
        }
    }
    let windows = reach.map(|(windows, _)| windows);
    for (binding, &words) in sizes.iter().enumerate() {
        let pooled = windows.is_some_and(|windows| {
            (0..windows.count()).any(|window| Windows::binding(window) as usize == binding)
        });
        if pooled {
            continue;
        }
        let held = from.read(binding, words)?;
        into.write(binding, &held)?;
    }
    if let Some((windows, reach)) = reach {
        let held = live::read_state(from, windows, reach)?;
        live::write_state(into, windows, 0, &held)?;
        drop(held);
        super::zeroed(into, &[], Some((windows, reach)))?;
    }
    Ok(())
}

impl<'host> World<'host> {
    pub fn fork(&mut self) -> Result<Self, Failed> {
        let rule = self.rule.again(self.host, &self.params)?;
        let modules: Vec<&[u32]> = self.passes.iter().map(Vec::as_slice).collect();
        let mut live = self
            .host
            .resident(
                &bound_of(
                    &self.scanner,
                    &self.sizes,
                    (self.absorbed, self.survey, self.tail, self.classes),
                ),
                &modules,
            )
            .map_err(built_from(&self.rule))?;
        let reach = self.reach()?;
        copied(
            &mut self.live,
            &mut live,
            (&self.sizes, self.absorbed, self.tail),
            reach,
        )?;
        Ok(Self {
            host: self.host,
            rule,
            passes: self.passes.clone(),
            stages: self.stages.clone(),
            sizes: self.sizes.clone(),
            grid: self.grid,
            plan: self.plan,
            pool: self.pool,
            params: self.params.clone(),
            frame: self.frame,
            live,
            words_read: 0,
            back: self.back.clone(),
            backward: self.backward,
            seen: self.seen,
            scanner: self.scanner,
            marks: self.marks.clone(),
            absorb: self.absorb,
            clearer: self.clearer,
            absorbed: self.absorbed,
            survey: self.survey,
            tail: self.tail,
            classes: self.classes,
        })
    }

    pub fn restore(&mut self, from: &mut World<'_>) -> Result<(), Failed> {
        let unlike = |what| Err(Box::new(Refused::Unlike { what }) as Failed);
        if self.rule.name() != from.rule.name()
            || self.law().map(crate::law::Law::hash) != from.law().map(crate::law::Law::hash)
        {
            return unlike("rules");
        }
        if self.size() != from.size() {
            return unlike("sizes");
        }
        if self.pool != from.pool {
            return unlike("layouts");
        }
        if self.absorb != from.absorb {
            return unlike("borders");
        }
        if self.sizes != from.sizes || self.passes != from.passes {
            return unlike("bindings");
        }
        let reach = from.reach()?;
        self.seen = None;
        copied(
            &mut from.live,
            &mut self.live,
            (&self.sizes, self.absorbed, self.tail),
            reach,
        )?;
        self.params.clone_from(&from.params);
        self.frame = from.frame;
        self.backward = from.backward;
        if let (super::Stepper::Law(_, into), super::Stepper::Law(_, taken)) =
            (&mut self.rule, &from.rule)
        {
            *into = *taken;
        }
        Ok(())
    }
}
