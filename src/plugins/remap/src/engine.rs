//! Leader、双击和编辑框的状态，仅存活于启用插件的会话。

use core::ffi::c_void;
use keyhelm_plugin_api::remap::{self as wire, Api, Clock, Decision, Event, Find, Rule};

#[derive(Clone, Copy)]
enum Lead { Up, Held { live: bool, at: u64 }, Dead }

struct Engine {
    key: u16,
    wait: u64,
    lead: Lead,
    last: Option<(usize, u64)>,
}

impl Engine {
    fn spent(&mut self) {
        if let Lead::Held { live, .. } = &mut self.lead { *live = false; }
    }

    /// 只匹配同一条规则的两次物理按键。宿主换表时会清掉上一代状态。
    fn fires(&mut self, rule: Rule, clock: &impl Fn() -> u64) -> bool {
        if rule.double == 0 { return true; }
        let now = clock();
        let again = self.last.is_some_and(|(index, at)| index == rule.index && now.saturating_sub(at) < 400);
        self.last = (!again).then_some((rule.index, now));
        again
    }

    fn leader(&mut self, e: Event, find: &impl Fn(u16, u16, bool) -> Rule, clock: &impl Fn() -> u64) -> Decision {
        let make = |kind| Decision::new(kind, 0, false);
        match self.lead {
            Lead::Up if e.up == 0 && e.repeat == 0 => {
                let rule = find(0, e.mods & !e.own_mod, true);
                match rule.kind {
                    wire::RUN | wire::MODE => Decision::new(rule.kind, rule.index, self.fires(rule, clock)),
                    wire::MAP => {
                        self.lead = Lead::Dead;
                        Decision::new(rule.kind, rule.index, true)
                    }
                    _ => {
                        self.lead = Lead::Held { live: true, at: if self.wait == 0 { 0 } else { clock() } };
                        make(wire::SWALLOW)
                    }
                }
            }
            Lead::Up => make(wire::PASS),
            Lead::Held { live, .. } if e.up != 0 => {
                self.lead = Lead::Up;
                make(if live { wire::LEADER } else { wire::SWALLOW })
            }
            Lead::Dead if e.up != 0 => {
                self.lead = Lead::Up;
                make(wire::SWALLOW)
            }
            _ => make(wire::SWALLOW),
        }
    }

    fn key(&mut self, e: Event, find: &impl Fn(u16, u16, bool) -> Rule, clock: &impl Fn() -> u64) -> Decision {
        let make = |kind| Decision::new(kind, 0, false);
        if e.key == self.key { return self.leader(e, find, clock); }
        if e.up != 0 { return make(wire::PASS); }
        let held = matches!(self.lead, Lead::Held { .. });
        if let Lead::Held { at, live } = self.lead {
            if self.wait != 0 && clock().saturating_sub(at) < self.wait {
                self.spent();
                return make(if live { wire::LEADER_THEN_PASS } else { wire::PASS });
            }
        }
        let rule = find(e.key, e.mods, held);
        match rule.kind {
            wire::PASS => {
                if held { self.spent(); }
                make(wire::PASS)
            }
            wire::RUN | wire::MODE if e.repeat != 0 => make(wire::PASS),
            wire::MAP if rule.double != 0 && (e.repeat != 0 || !self.fires(rule, clock)) => make(wire::PENDING),
            kind => {
                let fire = kind == wire::MAP || self.fires(rule, clock);
                self.spent();
                Decision::new(kind, rule.index, fire)
            }
        }
    }

    /// 输入框保留原生输入与 IME 行为。未匹配的 Leader 可以由宿主按原顺序补发。
    fn event(&mut self, e: Event, find: impl Fn(u16, u16, bool) -> Rule, clock: impl Fn() -> u64) -> Decision {
        let before = self.lead;
        let decision = self.key(e, &find, &clock);
        if e.editor == 0 || e.up != 0 { return decision; }
        if e.key == self.key {
            if matches!(before, Lead::Up) && e.mods & !e.own_mod != 0 && matches!(self.lead, Lead::Held { .. }) {
                self.lead = Lead::Up;
                return Decision::new(wire::PASS, 0, false);
            }
            if e.repeat != 0 && e.own_mod == 0 && matches!(before, Lead::Held { live: true, .. }) {
                self.lead = Lead::Up;
                return Decision::new(wire::LEADER_THEN_PASS, 0, false);
            }
        } else if matches!(before, Lead::Held { live: true, .. }) {
            match decision.kind {
                wire::PASS | wire::LEADER_THEN_PASS if e.own_mod != 0 => {
                    self.lead = before;
                    return Decision::new(wire::PASS, 0, false);
                }
                wire::PASS | wire::LEADER_THEN_PASS => {
                    self.lead = Lead::Up;
                    return Decision::new(wire::LEADER_THEN_PASS, 0, false);
                }
                wire::PENDING => self.spent(),
                _ => {}
            }
        }
        decision
    }
}

pub const API: Api = Api { new, drop, reset, cancel_double, leader, event };

unsafe extern "C" fn new(key: u16, wait: u32) -> *mut c_void {
    Box::into_raw(Box::new(Engine { key, wait: u64::from(wait), lead: Lead::Up, last: None })).cast()
}

unsafe extern "C" fn drop(state: *mut c_void) { std::mem::drop(Box::from_raw(state.cast::<Engine>())); }

unsafe extern "C" fn reset(state: *mut c_void) {
    let state = &mut *state.cast::<Engine>();
    state.lead = Lead::Up;
    state.last = None;
}

unsafe extern "C" fn cancel_double(state: *mut c_void) { (*state.cast::<Engine>()).last = None; }

unsafe extern "C" fn leader(state: *const c_void) -> u8 {
    match (*state.cast::<Engine>()).lead { Lead::Up => 0, Lead::Held { .. } => 1, Lead::Dead => 2 }
}

unsafe extern "C" fn event(state: *mut c_void, key: Event, ctx: *const c_void, find: Find, clock: Clock) -> Decision {
    (*state.cast::<Engine>()).event(key, |vk, mods, held| find(ctx, vk, mods, u8::from(held)), || clock(ctx))
}
