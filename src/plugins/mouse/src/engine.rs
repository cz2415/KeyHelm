//! 鼠标插件的键位、动作及加速模型。

use std::time::Duration;

use keyhelm_plugin_api::grid::{Point, Rect};
use keyhelm_plugin_api::mouse as api;

const W: u8 = 1;
const A: u8 = 2;
const S: u8 = 4;
const D: u8 = 8;
const TICK_S: f32 = 0.008;
const RESIST: f32 = 0.99094;
const FORCE: f32 = 0.454;

pub(crate) static MOUSE_API: api::MouseApi = api::MouseApi { key, action, advance, jump, title };

/// 判断按键是否属于移动层，并保留点按、长按与 Shift 的组合语义。
extern "C" fn key(code: u16, flags: u8) -> api::Key {
    let Ok(code) = u8::try_from(code) else { return api::Key::default() };
    let up = flags & api::UP != 0;
    let repeat = flags & api::REPEAT != 0;
    let shift = flags & api::SHIFT != 0;
    match code {
        b'W' | b'A' | b'S' | b'D' if !repeat && shift && !up => {
            let (a, b) = match code {
                b'W' => (1, 0),
                b'A' => (0, 1),
                b'S' => (1, 1),
                _ => (2, 1),
            };
            api::Key { kind: api::KEY_JUMP, a, b }
        }
        b'W' | b'A' | b'S' | b'D' if !repeat => {
            let a = match code {
                b'W' => W,
                b'A' => A,
                b'S' => S,
                _ => D,
            };
            api::Key { kind: api::KEY_DIRECTION, a, b: u8::from(!up) }
        }
        b'Z' | b'C' if !up && shift => {
            let a = if code == b'Z' { b'H' } else { b'L' };
            api::Key { kind: api::KEY_ACTION, a, b: 0 }
        }
        b'Q' | b'E' | b'X' | b'Z' | b'C' if !up => {
            api::Key { kind: api::KEY_ACTION, a: code, b: 0 }
        }
        b'F' | b'R' | b'T' if !up && !repeat => {
            api::Key { kind: api::KEY_ACTION, a: code, b: 0 }
        }
        b'W' | b'A' | b'S' | b'D' | b'Q' | b'E' | b'X' | b'Z' | b'C' | b'F' | b'R' | b'T' => {
            api::Key { kind: api::KEY_CONSUME, ..Default::default() }
        }
        _ => api::Key::default(),
    }
}

/// 已经抓住时先松开。Q、R、T 此时只负责放下。
extern "C" fn action(code: u8, holding: u8) -> api::Action {
    let release = u8::from(holding != 0);
    let mut out = api::Action { release, ..Default::default() };
    if release != 0 && matches!(code, b'Q' | b'R' | b'T') {
        return out;
    }
    match code {
        b'Q' | b'E' | b'X' | b'F' => {
            out.kind = api::ACT_CLICK;
            out.button = match code { b'E' => 1, b'X' => 2, _ => 0 };
            out.count = if code == b'F' { 2 } else { 1 };
        }
        b'Z' | b'C' => {
            out.kind = api::ACT_WHEEL;
            out.wheel = if code == b'Z' { 120 } else { -120 };
        }
        b'H' | b'L' => {
            out.kind = api::ACT_SIDEWAYS;
            out.wheel = if code == b'H' { -120 } else { 120 };
        }
        b'R' => out.kind = api::ACT_GRAB,
        b'T' => out.kind = api::ACT_WINDOW,
        _ => {}
    }
    out
}

/// 根据实际时间和方向位推进一次移动，宿主负责发送输入。
unsafe extern "C" fn advance(state: *mut api::Motion, directions: u8, speed: u32, ns: u64) -> Point {
    let state = unsafe { &mut *state };
    let on = |bit| if directions & bit != 0 { 1.0 } else { 0.0 };
    drive(state, Duration::from_nanos(ns), speed as f32, on(D) - on(A), on(S) - on(W))
}

/// ax 和 ay 是轴方向，松开的轴立即停。保留原版 8 毫秒模型和亚像素累积。
fn drive(state: &mut api::Motion, dt: Duration, speed: f32, ax: f32, ay: f32) -> Point {
    if ax == 0.0 {
        state.vx = 0.0;
    }
    if ay == 0.0 {
        state.vy = 0.0;
    }
    // 一次最多推进四步，避免线程卡顿后出现大幅位移。
    let mut left = (dt.as_secs_f32() / TICK_S).min(4.0);
    let force = FORCE * speed / 100.0;
    while left > 1e-3 {
        let f = left.min(1.0);
        let resistance = RESIST.powf(f);
        if ax != 0.0 {
            state.vx = state.vx * resistance + force * ax * f;
        }
        if ay != 0.0 {
            state.vy = state.vy * resistance + force * ay * f;
        }
        state.cx += state.vx * f;
        state.cy += state.vy * f;
        left -= f;
    }
    let (dx, dy) = (state.cx.trunc(), state.cy.trunc());
    state.cx -= dx;
    state.cy -= dy;
    Point::new(dx as i32, dy as i32)
}

/// 获取所在显示器指定格子的中心坐标。
extern "C" fn jump(monitor: Rect, col: u8, row: u8) -> Point {
    Point::new(
        monitor.l + (2 * i32::from(col) + 1) * monitor.w() / 6,
        monitor.t + (2 * i32::from(row) + 1) * monitor.h() / 6,
    )
}

/// 计算前台窗口标题栏中适合抓取的位置，考虑窗口所在显示器的 DPI。
extern "C" fn title(rect: Rect, dpi: u32) -> Point {
    let scale = dpi as f32 / 96.0;
    let x = (rect.r as f32 - 180.0 * scale).round() as i32;
    let y = (rect.t as f32 + 12.0 * scale).round() as i32;
    Point::new(x.clamp(rect.l, rect.r - 1), y.clamp(rect.t, rect.b - 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TICK: Duration = Duration::from_millis(api::TICK_MS);

    /// 按方向推进若干步，计算累计位移，避免触碰真实鼠标。
    fn distance(ticks: usize, dt: Duration, speed: f32) -> f32 {
        let mut state = api::Motion::default();
        (0..ticks).map(|_| drive(&mut state, dt, speed, 0.0, -1.0).y.abs() as f32).sum()
    }

    #[test]
    fn mover_accelerates_and_stops() {
        let mut state = api::Motion::default();
        let mut previous = 0.0;
        for _ in 0..20 {
            drive(&mut state, TICK, 100.0, 0.0, -1.0);
            assert!(-state.vy > previous);
            previous = -state.vy;
        }
        let delta = drive(&mut state, TICK, 100.0, 0.0, 0.0);
        assert_eq!((state.vy, delta.y), (0.0, 0));
    }

    #[test]
    fn mover_speed_does_not_depend_on_timer_granularity() {
        let fine = distance(25, TICK, 100.0);
        assert!((fine - 135.0).abs() < 4.0, "8 ms ticks: {fine}");
        let base = distance(24, TICK, 100.0);
        let coarse = distance(12, TICK * 2, 100.0);
        assert!((coarse - base).abs() < 0.5, "16 ms ticks: {coarse} vs {base}");
        let half = distance(48, TICK / 2, 100.0);
        assert!((half - base).abs() / base < 0.03, "4 ms ticks: {half} vs {base}");
    }

    #[test]
    fn speed_setting_scales_the_distance() {
        let run = |speed| distance(40, TICK, speed);
        let base = run(100.0);
        assert!((run(50.0) / base - 0.5).abs() < 0.01);
        assert!((run(200.0) / base - 2.0).abs() < 0.01);
    }
}
