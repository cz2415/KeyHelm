//! UI Automation 扫描.
//!
//! 正常情况用一次 `FindAllBuildCache` 把整棵子树连缓存一起取回来. 实测 (资源管理器 202 个节点 /
//! 记事本 54 个 / 字符映射表 26 个): 比逐个走快 30% 左右, 而且中途某个元素出错时不会丢掉它的兄弟节点
//! (逐个走会漏: 记事本少 4 个). 每个节点约 0.4 ms, 时间花在对方进程里生成元素上, 不在往返次数上:
//! 不缓存的走法 (只在 `KeyHelm probe` 里对照计时) 只慢 15% 到 70%, 每个元素少取几个属性也只快一成.
//!
//! 树太大或者对方卡住、一次调用没在时限内回来, 就退回逐个走: 按层序访问, 到预算为止, 能拿多少算多少.

use std::collections::VecDeque;
#[cfg(feature = "diagnostics")]
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use windows::core::{Interface, Result};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::WindowsAndMessaging::STATE_SYSTEM_READONLY;
use super::model::{ct, RawCand};
pub use super::model::ScanOut;
use crate::util::win_rect;

/// 最多访问这么多节点, 防止异常大的树.
pub const MAX_VISIT: usize = 60_000;

/// 连接对方进程最多等多久. 第一次访问 Chromium 系窗口时对方要先建无障碍树, 会慢.
const CONNECT_MS: u32 = 2000;
/// 逐个走时, 单次调用最多等多久.
const TRANSACTION_MS: u32 = 1000;

pub struct Uia {
    auto: IUIAutomation,
    /// 同一个对象, 多一个可以设超时的接口.
    auto2: IUIAutomation2,
    walker: IUIAutomationTreeWalker,
    req: IUIAutomationCacheRequest,
    any: IUIAutomationCondition,
}

fn has_action(el: &IUIAutomationElement) -> bool {
    unsafe {
        el.GetCachedPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId).is_ok()
            || el.GetCachedPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId).is_ok()
            || el.GetCachedPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId).is_ok()
            || el.GetCachedPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
                .is_ok()
    }
}

/// 优先读 UIA 的只读标记。旧式控件没有 Value Pattern 时再看 MSAA 状态。
unsafe fn is_writable_edit(el: &IUIAutomationElement) -> bool {
    if !el.CachedIsEnabled().is_ok_and(|v| v.as_bool()) {
        return false;
    }
    if let Ok(value) = el.GetCachedPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId) {
        if let Ok(read_only) = value.CachedIsReadOnly() {
            return !read_only.as_bool();
        }
    }
    !el.GetCachedPatternAs::<IUIAutomationLegacyIAccessiblePattern>(UIA_LegacyIAccessiblePatternId)
        .and_then(|legacy| legacy.CachedState())
        .is_ok_and(|state| state & STATE_SYSTEM_READONLY != 0)
}

/// 收集屏幕内的候选元素。诊断构建同时统计所有元素的类型。
unsafe fn take(out: &mut ScanOut, el: &IUIAutomationElement) {
    let ctl = el.CachedControlType().map(|v| v.0).unwrap_or(0);
    #[cfg(feature = "diagnostics")]
    out.count_type(ctl);
    if el.CachedIsOffscreen().map(|v| v.as_bool()).unwrap_or(false) {
        return;
    }
    let r = el.CachedBoundingRectangle().map(|r| win_rect(&r)).unwrap_or_default();
    let text = ct::is_text(ctl);
    let noise = ct::is_noise(ctl) && !text;
    if !r.is_empty() && (!noise || text) {
        let action = !noise && has_action(el);
        let focusable = !noise && el.CachedIsKeyboardFocusable().map(|v| v.as_bool()).unwrap_or(false);
        // 输入框保留在候选列表里，只有文档区域生成蓝色文字格。
        if ctl == ct::DOCUMENT {
            out.texts.push(r);
        }
        if text || action || focusable {
            out.cands.push(RawCand {
                rect: r,
                #[cfg(any(feature = "diagnostics", test))]
                name: el.CachedName().map(|s| s.to_string()).unwrap_or_default(),
                ctype: ctl,
                action,
                focusable,
                editable: ctl == ct::EDIT && focusable && is_writable_edit(el),
            });
        }
    }
}

impl Uia {
    pub fn new() -> Result<Uia> {
        unsafe {
            // CUIAutomation8 多一个 IUIAutomation2, 可以设超时, 免得被卡死的窗口一起拖住
            let auto2: IUIAutomation2 = CoCreateInstance(
                &CUIAutomation8,
                None::<&windows::core::IUnknown>,
                CLSCTX_INPROC_SERVER,
            )?;
            auto2.SetConnectionTimeout(CONNECT_MS)?;
            auto2.SetTransactionTimeout(TRANSACTION_MS)?;
            let auto: IUIAutomation = auto2.cast()?;
            let walker = auto.ControlViewWalker()?;
            let req = auto.CreateCacheRequest()?;
            req.SetTreeFilter(&auto.ControlViewCondition()?)?;
            for p in [
                #[cfg(any(feature = "diagnostics", test))]
                UIA_NamePropertyId,
                UIA_ControlTypePropertyId,
                UIA_BoundingRectanglePropertyId,
                UIA_IsOffscreenPropertyId,
                UIA_IsKeyboardFocusablePropertyId,
                UIA_IsEnabledPropertyId,
                UIA_ValueIsReadOnlyPropertyId,
                UIA_LegacyIAccessibleStatePropertyId,
            ] {
                req.AddProperty(p)?;
            }
            for p in [
                UIA_InvokePatternId,
                UIA_SelectionItemPatternId,
                UIA_TogglePatternId,
                UIA_ExpandCollapsePatternId,
                UIA_ValuePatternId,
                UIA_LegacyIAccessiblePatternId,
            ] {
                req.AddPattern(p)?;
            }
            let any = auto.CreateTrueCondition()?;
            Ok(Uia { auto, auto2, walker, req, any })
        }
    }

    /// 扫描一个窗口里的内容. 一次调用花掉预算的六成还没回来就不等了, 剩下的时间留给逐个走.
    #[cfg(feature = "diagnostics")]
    pub fn scan(&self, hwnd: HWND, budget: Duration, cancel: &AtomicBool) -> Result<ScanOut> {
        self.scan_until(hwnd, budget, || cancel.load(Ordering::Relaxed))
    }

    /// 屏幕搜索同时检查取消开关和请求编号。
    pub fn scan_until(&self, hwnd: HWND, budget: Duration, cancelled: impl Fn() -> bool) -> Result<ScanOut> {
        if cancelled() {
            return Ok(ScanOut { truncated: true, ..ScanOut::default() });
        }
        let start = Instant::now();
        if let Some(out) = self.bulk_until(hwnd, budget.mul_f32(0.6), &cancelled) {
            return Ok(out);
        }
        self.walk_until(hwnd, budget.saturating_sub(start.elapsed()), cancelled)
    }

    /// 一次调用取回整棵子树, 每个元素带着缓存. 时限内没回来或者出错都返回 None.
    #[cfg(feature = "diagnostics")]
    pub fn bulk(&self, hwnd: HWND, limit: Duration) -> Option<ScanOut> {
        self.bulk_until(hwnd, limit, || false)
    }

    /// 跨进程调用结束后可以中止读取缓存结果。
    fn bulk_until(&self, hwnd: HWND, limit: Duration, cancelled: impl Fn() -> bool) -> Option<ScanOut> {
        let start = Instant::now();
        unsafe {
            let ms = limit.as_millis().clamp(1, u32::MAX as u128) as u32;
            self.auto2.SetTransactionTimeout(ms).ok()?;
            let found = self
                .auto
                .ElementFromHandle(hwnd)
                .and_then(|root| root.FindAllBuildCache(TreeScope_Descendants, &self.any, &self.req));
            // 之后的调用恢复成较长的超时
            let _ = self.auto2.SetTransactionTimeout(TRANSACTION_MS);
            let all = found.ok()?;
            let n = all.Length().ok()?;
            let mut out = ScanOut::default();
            for i in 0..n.min(MAX_VISIT as i32) {
                if i % 16 == 0 && cancelled() {
                    out.truncated = true;
                    break;
                }
                if let Ok(el) = all.GetElement(i) {
                    out.visited += 1;
                    take(&mut out, &el);
                }
            }
            out.truncated |= n as usize > MAX_VISIT;
            out.ms = start.elapsed().as_millis() as u32;
            Some(out)
        }
    }

    /// 逐个走: 按层序访问, 每个元素一次调用把要用的属性全部取回. 屏幕外的子树整棵跳过.
    #[cfg(feature = "diagnostics")]
    pub fn walk(&self, hwnd: HWND, budget: Duration, cancel: &AtomicBool) -> Result<ScanOut> {
        self.walk_until(hwnd, budget, || cancel.load(Ordering::Relaxed))
    }

    /// 失效请求在跨进程读取返回后尽快停止，包括子节点较多的控件。
    fn walk_until(&self, hwnd: HWND, budget: Duration, cancelled: impl Fn() -> bool) -> Result<ScanOut> {
        let mut out = ScanOut::default();
        if cancelled() {
            out.truncated = true;
            return Ok(out);
        }
        let mut q = VecDeque::new();
        let start = Instant::now();
        unsafe {
            q.push_back(self.auto.ElementFromHandle(hwnd)?);
            'walk: while let Some(el) = q.pop_front() {
                out.visited += 1;
                let off = el.CachedIsOffscreen().map(|v| v.as_bool()).unwrap_or(false);
                take(&mut out, &el);
                if out.visited % 16 == 0
                    && (cancelled()
                        || start.elapsed() > budget
                        || out.visited >= MAX_VISIT)
                {
                    out.truncated = true;
                    break;
                }
                if off {
                    continue;
                }
                let mut child = self.walker.GetFirstChildElementBuildCache(&el, &self.req).ok();
                while let Some(c) = child {
                    if cancelled() {
                        out.truncated = true;
                        break 'walk;
                    }
                    child = self.walker.GetNextSiblingElementBuildCache(&c, &self.req).ok();
                    q.push_back(c);
                }
            }
        }
        out.ms = start.elapsed().as_millis() as u32;
        Ok(out)
    }

    /// 对照走法: 不用缓存, 每个元素逐个跨进程取属性. 返回 (访问数, 毫秒, 是否截断).
    #[cfg(feature = "diagnostics")]
    pub fn naive(&self, hwnd: HWND, cap: Duration) -> Result<(usize, u32, bool)> {
        let start = Instant::now();
        let (mut n, mut truncated) = (0usize, false);
        unsafe {
            let root = self.auto.ElementFromHandle(hwnd)?;
            let mut q = VecDeque::new();
            q.push_back(root);
            while let Some(el) = q.pop_front() {
                n += 1;
                let _ = el.CurrentName();
                let _ = el.CurrentControlType();
                let _ = el.CurrentBoundingRectangle();
                let off = el.CurrentIsOffscreen().map(|v| v.as_bool()).unwrap_or(false);
                if n % 16 == 0 && (start.elapsed() > cap || n >= MAX_VISIT) {
                    truncated = true;
                    break;
                }
                if off {
                    continue;
                }
                let mut child = self.walker.GetFirstChildElement(&el).ok();
                while let Some(c) = child {
                    child = self.walker.GetNextSiblingElement(&c).ok();
                    q.push_back(c);
                }
            }
        }
        Ok((n, start.elapsed().as_millis() as u32, truncated))
    }
}
