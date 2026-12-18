//! 键名、组合键、动作的文本写法. 设置文件和设置窗口共用这一套.
//!
//! 触发组合用 `+` 连起来: `space+h`、`space+shift+o`、`alt+space`、`lctrl+j`; 连按两次写成 `space+d*2`.
//! 动作是一串按键, 用空格隔开: `Left`、`Home Enter Up`、`Ctrl+Space`.
//! 鼠标和 KeyHelm 自己的功能写在花括号里: `{mouse:left}`、`{mouse:wheel:2}`、`{mouse:move:-20,0}`、`{keyhelm:hints}`.
//! 也认 AutoHotkey 的写法: `^{Space}`、`{End}{Enter}`、`{Shift Down}{Left}`、`{WheelUp}`.

pub const CTRL: u8 = 1;
pub const ALT: u8 = 2;
pub const SHIFT: u8 = 4;
pub const WIN: u8 = 8;

/// 触发修饰键分三组: 通用键占位 0..3，左键占位 4..7，右键占位 8..11。
pub const SIDE_MODS: u16 = 0x0ff0;
/// 录制消息中的 Leader 标志，避开全部触发修饰键。
pub const REC_LEADER: u16 = 0x1000;
const LEFT_SHIFT: u32 = 4;
const RIGHT_SHIFT: u32 = 8;

/// 修饰键的位, 以及写出来、按下去时用的顺序.
pub const MOD_BITS: [u8; 4] = [CTRL, ALT, SHIFT, WIN];
const MOD_NAMES: [&str; 4] = ["Ctrl", "Alt", "Shift", "Win"];
/// 发送按键时修饰键一律用左边的那个.
const MOD_VK: [u16; 4] = [0xA2, 0xA4, 0xA0, 0x5B];

/// 左右两个修饰键并成一类, 其余的键原样.
pub fn norm(vk: u16) -> u16 {
    match vk {
        0xA0 | 0xA1 => 0x10,
        0xA2 | 0xA3 => 0x11,
        0xA4 | 0xA5 => 0x12,
        0x5C => 0x5B,
        v => v,
    }
}

pub fn mod_bit(vk: u16) -> Option<u8> {
    Some(match norm(vk) {
        0x11 => CTRL,
        0x12 => ALT,
        0x10 => SHIFT,
        0x5B => WIN,
        _ => return None,
    })
}

/// 将键盘钩子的原始修饰键 VK 转成触发位，物理 Windows 键和其他修饰键一样保留左右。
pub fn trigger_mod(vk: u16) -> u16 {
    let shift = match vk {
        0xA0 | 0xA2 | 0xA4 | 0x5B => LEFT_SHIFT,
        0xA1 | 0xA3 | 0xA5 | 0x5C => RIGHT_SHIFT,
        _ => 0,
    };
    u16::from(mod_bit(vk).unwrap_or(0)) << shift
}

/// 把属于同一类的通用、左、右修饰键合到原来的四位，供通用匹配和输入注入使用。
pub fn mod_classes(mask: u16) -> u8 {
    ((mask | (mask >> LEFT_SHIFT) | (mask >> RIGHT_SHIFT)) & 0x000f) as u8
}

pub fn mod_vk(bit: u8) -> u16 {
    MOD_VK[MOD_BITS.iter().position(|&b| b == bit).unwrap_or(0)]
}

pub fn mod_name(bit: u8) -> &'static str {
    MOD_NAMES[MOD_BITS.iter().position(|&b| b == bit).unwrap_or(0)]
}

/// 键名 -> 虚拟键码. 同一个键有多个名字时, 排在前面的那个是正式名字.
const NAMES: &[(&str, u16)] = &[
    ("ctrl", 0x11),
    ("alt", 0x12),
    ("shift", 0x10),
    ("win", 0x5B),
    ("lctrl", 0xA2),
    ("rctrl", 0xA3),
    ("lalt", 0xA4),
    ("ralt", 0xA5),
    ("lshift", 0xA0),
    ("rshift", 0xA1),
    ("lwin", 0x5B),
    ("rwin", 0x5C),
    ("space", 0x20),
    ("tab", 0x09),
    ("enter", 0x0D),
    ("return", 0x0D),
    ("esc", 0x1B),
    ("escape", 0x1B),
    ("backspace", 0x08),
    ("bs", 0x08),
    ("capslock", 0x14),
    ("left", 0x25),
    ("up", 0x26),
    ("right", 0x27),
    ("down", 0x28),
    ("home", 0x24),
    ("end", 0x23),
    ("pgup", 0x21),
    ("pgdn", 0x22),
    ("pageup", 0x21),
    ("pagedown", 0x22),
    ("prior", 0x21),
    ("next", 0x22),
    ("insert", 0x2D),
    ("ins", 0x2D),
    ("delete", 0x2E),
    ("del", 0x2E),
    ("printscreen", 0x2C),
    ("scrolllock", 0x91),
    ("pause", 0x13),
    ("numlock", 0x90),
    ("apps", 0x5D),
    ("menu", 0x5D),
    ("contextmenu", 0x5D),
    ("backquote", 0xC0),
    ("grave", 0xC0),
    ("`", 0xC0),
    ("minus", 0xBD),
    ("-", 0xBD),
    ("equal", 0xBB),
    ("=", 0xBB),
    ("lbracket", 0xDB),
    ("[", 0xDB),
    ("rbracket", 0xDD),
    ("]", 0xDD),
    ("backslash", 0xDC),
    ("\\", 0xDC),
    ("semicolon", 0xBA),
    (";", 0xBA),
    ("quote", 0xDE),
    ("'", 0xDE),
    ("comma", 0xBC),
    (",", 0xBC),
    ("period", 0xBE),
    (".", 0xBE),
    ("slash", 0xBF),
    ("/", 0xBF),
    ("numpad0", 0x60),
    ("numpad1", 0x61),
    ("numpad2", 0x62),
    ("numpad3", 0x63),
    ("numpad4", 0x64),
    ("numpad5", 0x65),
    ("numpad6", 0x66),
    ("numpad7", 0x67),
    ("numpad8", 0x68),
    ("numpad9", 0x69),
    ("numpadmul", 0x6A),
    ("numpadadd", 0x6B),
    ("numpadsub", 0x6D),
    ("numpaddot", 0x6E),
    ("numpaddiv", 0x6F),
];

/// 文字跟着界面语言走: `en` 为真用英文.
pub fn tr(en: bool, zh: &'static str, en_text: &'static str) -> &'static str {
    if en { en_text } else { zh }
}

/// 显示用的名字 (英文).
const LABELS: &[(&str, &str)] = &[
    ("ctrl", "Ctrl"),
    ("alt", "Alt"),
    ("shift", "Shift"),
    ("win", "Win"),
    ("lctrl", "LCtrl"),
    ("rctrl", "RCtrl"),
    ("lalt", "LAlt"),
    ("ralt", "RAlt"),
    ("lshift", "LShift"),
    ("rshift", "RShift"),
    ("lwin", "LWin"),
    ("rwin", "RWin"),
    ("space", "Space"),
    ("tab", "Tab"),
    ("enter", "Enter"),
    ("esc", "Esc"),
    ("backspace", "Backspace"),
    ("capslock", "CapsLock"),
    ("left", "←"),
    ("up", "↑"),
    ("right", "→"),
    ("down", "↓"),
    ("home", "Home"),
    ("end", "End"),
    ("pgup", "PgUp"),
    ("pgdn", "PgDn"),
    ("insert", "Insert"),
    ("delete", "Delete"),
    ("printscreen", "PrtSc"),
    ("scrolllock", "ScrollLock"),
    ("pause", "Pause"),
    ("numlock", "NumLock"),
    ("apps", "Menu"),
    ("backquote", "`"),
    ("minus", "-"),
    ("equal", "="),
    ("lbracket", "["),
    ("rbracket", "]"),
    ("backslash", "\\"),
    ("semicolon", ";"),
    ("quote", "'"),
    ("comma", ","),
    ("period", "."),
    ("slash", "/"),
];

/// 中文里叫法不一样的键.
const ZH: &[(&str, &str)] = &[
    ("lctrl", "左Ctrl"),
    ("rctrl", "右Ctrl"),
    ("lalt", "左Alt"),
    ("ralt", "右Alt"),
    ("lshift", "左Shift"),
    ("rshift", "右Shift"),
    ("lwin", "左Win"),
    ("rwin", "右Win"),
    ("backspace", "退格"),
    ("apps", "菜单键"),
];

pub fn parse_key(name: &str) -> Option<u16> {
    let low = name.trim().to_ascii_lowercase();
    if let Some(&(_, vk)) = NAMES.iter().find(|(k, _)| *k == low) {
        return Some(vk);
    }
    let b = low.as_bytes();
    match b {
        [c] if c.is_ascii_alphabetic() => Some(0x41 + (c.to_ascii_lowercase() - b'a') as u16),
        [c] if c.is_ascii_digit() => Some(0x30 + (c - b'0') as u16),
        _ => {
            if let Some(f) = low.strip_prefix('f') {
                if let Ok(k) = f.parse::<u16>() {
                    if (1..=24).contains(&k) {
                        return Some(0x70 + k - 1);
                    }
                }
            }
            None
        }
    }
}

/// 正式键名 (小写, 写进设置文件用的).
pub fn key_name(vk: u16) -> String {
    match vk {
        0x41..=0x5A => ((vk as u8) as char).to_ascii_lowercase().to_string(),
        0x30..=0x39 => ((vk as u8) as char).to_string(),
        0x70..=0x87 => format!("f{}", vk - 0x6F),
        v => NAMES.iter().find(|(_, k)| *k == v).map(|(n, _)| n.to_string()).unwrap_or_else(|| format!("{v:#x}")),
    }
}

/// 给人看的键名.
pub fn key_label(vk: u16, en: bool) -> String {
    match vk {
        0x41..=0x5A => ((vk as u8) as char).to_string(),
        0x30..=0x39 => ((vk as u8) as char).to_string(),
        0x70..=0x87 => format!("F{}", vk - 0x6F),
        0x60..=0x69 => format!("{}{}", tr(en, "小键盘", "Num"), vk - 0x60),
        v => named_label(key_name(v), en),
    }
}

/// 按规范键名查找界面语言对应的显示名。
fn named_label(name: String, en: bool) -> String {
    if !en {
        if let Some((_, zh)) = ZH.iter().find(|(k, _)| *k == name) {
            return zh.to_string();
        }
    }
    LABELS.iter().find(|(k, _)| *k == name).map(|(_, label)| label.to_string()).unwrap_or(name)
}

/// 一个触发组合: 可选的 leader、若干修饰键、一个主键.
/// `key == 0` 表示主键就是 leader 自己 (`alt+space`).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Chord {
    /// 要求 leader 按着.
    pub leader: bool,
    pub mods: u16,
    pub key: u16,
    /// 主键是否要求明确的物理侧。特别地，`win` 和 `lwin` 的 VK 相同。
    pub exact_key: bool,
    /// 连按两次才触发.
    pub double: bool,
}

/// 启动器使用独立组合键，不把物理键解释成当前的 Leader。
pub fn parse_launcher_shortcut(value: &str, en: bool) -> Result<Option<Chord>, String> {
    let value = value.trim();
    if value.is_empty() || value.eq_ignore_ascii_case("none") {
        return Ok(None);
    }
    let chord = parse_chord(value, None, en)?;
    let main_mod = mod_bit(chord.key).unwrap_or(0);
    if chord.leader || chord.double || chord.key == 0x87 ||
        (main_mod != 0 && (chord.mods == 0 || mod_classes(chord.mods) & main_mod != 0))
    {
        return Err(tr(en, "请使用组合键或普通键（如 Alt+Ctrl、Ctrl+Space、F10），也可填 none",
            "Use a chord or a regular key such as Alt+Ctrl, Ctrl+Space or F10, or enter none").into());
    }
    Ok(Some(chord))
}

/// 对仅含修饰键的组合，将主键也并入掩码，使按下顺序无关。
pub fn launcher_mods(chord: Chord) -> u16 {
    let main = if chord.exact_key { trigger_mod(chord.key) } else { u16::from(mod_bit(chord.key).unwrap_or(0)) };
    chord.mods | main
}

fn is_leader(token: &str, leader: Option<u16>) -> bool {
    token.eq_ignore_ascii_case("leader") || leader.is_some_and(|l| parse_key(token) == Some(l))
}

/// 通用 `win` 与物理 `lwin` 共享一个 VK，只能通过输入的键名区分。
fn parse_trigger_key(token: &str, en: bool) -> Result<(u16, bool), String> {
    let vk = parse_key(token).ok_or_else(|| unknown_key(token, en))?;
    let exact = if vk == 0x5B { token.eq_ignore_ascii_case("lwin") } else { trigger_mod(vk) & SIDE_MODS != 0 };
    Ok((vk, exact))
}

/// 写法: leader 在最前面就是"leader 加别的键" (`space+h`); leader 在最后面就是"别的键加 leader" (`alt+space`).
/// 出错的原因按界面语言给 (`en`).
pub fn parse_chord(s: &str, leader: Option<u16>, en: bool) -> Result<Chord, String> {
    let s = s.trim();
    let double = s.ends_with("*2");
    let body = if double { &s[..s.len() - 2] } else { s };
    let mut toks: Vec<&str> = body.split('+').map(str::trim).collect();
    if toks.iter().any(|t| t.is_empty()) {
        return Err(if en { format!("empty part around + in \"{s}\"") } else { format!("“{s}”里 + 前后有空项") });
    }
    let at = toks.iter().position(|t| is_leader(t, leader));
    let lead = at.is_some();
    // leader 在最后: 别的键加 leader, 主键就是 leader 自己
    let leader_last = at == Some(toks.len() - 1);
    if let Some(i) = at {
        toks.remove(i);
    }
    let (key, exact_key) = if leader_last {
        (0, false)
    } else {
        let last = toks.pop().ok_or_else(|| no_main_key(s, en))?;
        let (vk, exact) = parse_trigger_key(last, en)?;
        (if exact { vk } else { norm(vk) }, exact)
    };
    // 其余的都是修饰键
    let mut mods = 0u16;
    for t in &toks {
        let (vk, exact) = parse_trigger_key(t, en)?;
        let family = mod_bit(vk).ok_or_else(|| not_a_modifier(t, en))?;
        mods |= if exact { trigger_mod(vk) } else { u16::from(family) };
    }
    // 明确要求某侧时，同一类的通用前缀已经被它涵盖。
    mods &= !u16::from(mod_classes(mods & SIDE_MODS));
    let chord = Chord { leader: lead, mods, key, exact_key, double };
    if lead && key == 0 && mods == 0 {
        return Err(tr(en, "leader 单独按不是快捷键", "the leader alone is not a shortcut").to_string());
    }
    if !lead && key == 0 {
        return Err(no_main_key(s, en));
    }
    Ok(chord)
}

fn unknown_key(k: &str, en: bool) -> String {
    if en { format!("unknown key \"{k}\"") } else { format!("不认识的键 “{k}”") }
}

fn not_a_modifier(k: &str, en: bool) -> String {
    if en {
        format!("\"{k}\" is not a modifier; it can only be the last part")
    } else {
        format!("“{k}”不是修饰键, 只能放在最后当主键")
    }
}

fn no_main_key(s: &str, en: bool) -> String {
    if en { format!("\"{s}\" has no main key") } else { format!("“{s}”里没有主键") }
}

/// 触发配置中写入物理左 Win 时保留侧别，其余键用现有的规范键名。
fn trigger_key_name(vk: u16, exact: bool) -> String {
    if exact && vk == 0x5B {
        "lwin".to_string()
    } else {
        key_name(vk)
    }
}

/// 列出组合里的通用和物理修饰键，配置与界面显示使用同一顺序。
fn trigger_modifiers(mods: u16) -> impl Iterator<Item = (u16, bool)> {
    MOD_BITS.into_iter().zip(MOD_VK).flat_map(move |(bit, left_vk)| {
        let bit = u16::from(bit);
        // 这四类修饰键的物理右键 VK 都紧跟左键。
        [(bit, norm(left_vk), false), (bit << LEFT_SHIFT, left_vk, true), (bit << RIGHT_SHIFT, left_vk + 1, true)]
            .into_iter()
            .filter_map(move |(mask, vk, exact)| (mods & mask != 0).then_some((vk, exact)))
    })
}

/// 写进设置文件的写法. leader 一律写成 `leader`, 这样换 leader 键的时候映射不用跟着改.
pub fn chord_text(c: &Chord) -> String {
    let mut parts = Vec::new();
    if c.leader && c.key != 0 {
        parts.push("leader".to_string());
    }
    parts.extend(trigger_modifiers(c.mods).map(|(vk, exact)| trigger_key_name(vk, exact)));
    parts.push(if c.key == 0 { "leader".to_string() } else { trigger_key_name(c.key, c.exact_key) });
    if c.double {
        parts.last_mut().expect("at least the key").push_str("*2");
    }
    parts.join("+")
}

/// 给人看的写法.
pub fn chord_label(c: &Chord, leader: Option<u16>, en: bool) -> String {
    let lead = || leader.map(|k| key_label(k, en)).unwrap_or_else(|| "Leader".to_string());
    let key = |vk, exact| {
        if exact && vk == 0x5B { named_label(trigger_key_name(vk, exact), en) } else { key_label(vk, en) }
    };
    let mut parts: Vec<String> = Vec::new();
    if c.leader && c.key != 0 {
        parts.push(lead());
    }
    parts.extend(trigger_modifiers(c.mods).map(|(vk, exact)| key(vk, exact)));
    parts.push(if c.key == 0 { lead() } else { key(c.key, c.exact_key) });
    let mut s = parts.join(" + ");
    if c.double {
        s.push_str(tr(en, "（连按两次）", " (double tap)"));
    }
    s
}

/// 鼠标动作. 都在当前指针位置做; `Move` 是相对移动多少像素.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mouse {
    Click(u8),
    Double,
    Move(i32, i32),
    /// 滚轮, 一格算 1, 正数向上.
    Wheel(i32),
    /// 横向滚轮, 正数向右.
    HWheel(i32),
}

/// KeyHelm 自己的功能.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Builtin {
    /// 贴标签 (和点一下触发键一样).
    Hints,
    /// 直接进网格.
    Grid,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Key { mods: u8, vk: u16 },
    Mouse(Mouse),
    Builtin(Builtin),
}

/// 外部程序及其独立参数. Windows 路径的反斜杠按原样保留.
#[derive(Debug, PartialEq, Eq)]
pub struct Run {
    pub program: String,
    pub args: Vec<String>,
}

/// 解析独立的 `{run:程序 参数...}`. 双引号保留空格, 引号内用 `""` 表示字面引号.
pub fn parse_run(s: &str, en: bool) -> Result<Option<Run>, String> {
    const PREFIX: &str = "{run:";
    let s = s.trim();
    let Some(prefix) = s.get(..PREFIX.len()) else { return Ok(None) };
    if !prefix.eq_ignore_ascii_case(PREFIX) {
        return Ok(None);
    }
    let invalid = || tr(en, "运行命令应写成 {run:程序 参数...}, 并闭合双引号和花括号", "use {run:program arguments...} with matching quotes and braces").to_string();
    let mut chars = s[PREFIX.len()..].chars().peekable();
    let mut args = Vec::new();
    let mut arg = String::new();
    let mut quoted = false;
    let mut started = false;
    loop {
        match chars.next().ok_or_else(&invalid)? {
            '"' if quoted && chars.next_if_eq(&'"').is_some() => arg.push('"'),
            '"' => {
                quoted = !quoted;
                started = true;
            }
            '}' if !quoted => {
                if chars.any(|ch| !ch.is_ascii_whitespace()) {
                    return Err(invalid());
                }
                if started {
                    args.push(arg);
                }
                break;
            }
            ch if !quoted && ch.is_ascii_whitespace() => {
                if started {
                    args.push(std::mem::take(&mut arg));
                    started = false;
                }
            }
            '\0' => return Err(invalid()),
            ch => {
                arg.push(ch);
                started = true;
            }
        }
    }
    if args.first().is_none_or(|program| program.trim().is_empty()) {
        return Err(tr(en, "运行命令缺少程序名", "run action is missing a program").to_string());
    }
    let mut args = args.into_iter();
    let program = args.next().expect("program was checked above");
    Ok(Some(Run { program, args: args.collect() }))
}

/// 一个按键组合, `Ctrl+Space` 或 AutoHotkey 的 `^Space`.
fn combo(tok: &str, en: bool) -> Result<(u8, u16), String> {
    let mut parts = tok.split('+').map(str::trim);
    let last = parts.next_back().filter(|p| !p.is_empty()).ok_or_else(|| no_main_key(tok, en))?;
    let vk = norm(parse_key(last).ok_or_else(|| unknown_key(last, en))?);
    let mut mods = 0;
    for p in parts {
        let m = parse_key(p).ok_or_else(|| unknown_key(p, en))?;
        mods |= mod_bit(m).ok_or_else(|| not_a_modifier(p, en))?;
    }
    Ok((mods, vk))
}

enum Piece {
    /// `{Shift Down}` / `{Shift Up}`: 改修饰键的按住状态.
    Hold(u8, bool),
    Step(Step),
}

/// 花括号里的内容.
fn brace(inner: &str, en: bool) -> Result<Piece, String> {
    let low = inner.to_ascii_lowercase().replace(' ', "");
    for &b in &MOD_BITS {
        if let Some(rest) = low.strip_prefix(mod_name(b).to_ascii_lowercase().as_str()) {
            match rest {
                "down" => return Ok(Piece::Hold(b, true)),
                "up" => return Ok(Piece::Hold(b, false)),
                _ => {}
            }
        }
    }
    let bad = || {
        if en {
            format!("nothing known inside the braces: \"{inner}\"")
        } else {
            format!("花括号里不认识 “{inner}”")
        }
    };
    let mut parts = low.split(':');
    let step = match parts.next() {
        Some("mouse") => {
            let arg = parts.next().unwrap_or("");
            let num = |s: &str| s.trim().parse::<i32>().map_err(|_| bad());
            Step::Mouse(match (arg, parts.next()) {
                ("left", None) => Mouse::Click(0),
                ("right", None) => Mouse::Click(1),
                ("middle", None) => Mouse::Click(2),
                ("double", None) => Mouse::Double,
                ("wheel", Some(n)) => Mouse::Wheel(num(n)?),
                ("hwheel", Some(n)) => Mouse::HWheel(num(n)?),
                ("move", Some(xy)) => {
                    let (x, y) = xy.trim().split_once(',').ok_or_else(bad)?;
                    Mouse::Move(num(x)?, num(y)?)
                }
                _ => return Err(bad()),
            })
        }
        Some("keyhelm") => Step::Builtin(match parts.next() {
            Some("hints") => Builtin::Hints,
            Some("grid") => Builtin::Grid,
            _ => return Err(bad()),
        }),
        // AutoHotkey 的鼠标键名
        Some("lbutton") => Step::Mouse(Mouse::Click(0)),
        Some("rbutton") => Step::Mouse(Mouse::Click(1)),
        Some("mbutton") => Step::Mouse(Mouse::Click(2)),
        Some("wheelup") => Step::Mouse(Mouse::Wheel(1)),
        Some("wheeldown") => Step::Mouse(Mouse::Wheel(-1)),
        _ => match parse_key(&low) {
            Some(vk) => Step::Key { mods: 0, vk: norm(vk) },
            None => return Err(bad()),
        },
    };
    Ok(Piece::Step(step))
}

/// 解析动作. 出错的原因按界面语言给 (`en`).
pub fn parse_action(s: &str, en: bool) -> Result<Vec<Step>, String> {
    let mut steps = Vec::new();
    // `{Shift Down}` 设下的修饰键, 对后面的按键一直有效, 直到 `{Shift Up}`
    let mut pending: u8 = 0;
    // AutoHotkey 的前缀 `^ ! + #`, 只对紧跟的那一个键有效
    let mut prefix: u8 = 0;
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if c == b'^' || c == b'!' || c == b'+' || c == b'#' {
            prefix |= match c {
                b'^' => CTRL,
                b'!' => ALT,
                b'+' => SHIFT,
                _ => WIN,
            };
            i += 1;
            continue;
        }
        let piece = if c == b'{' {
            let end = s[i..].find('}').ok_or(()).map_err(|()| tr(en, "少了右花括号 }", "missing closing brace }").to_string())?;
            let inner = &s[i + 1..i + end];
            i += end + 1;
            brace(inner, en)?
        } else {
            let start = i;
            while i < b.len() && !b[i].is_ascii_whitespace() && b[i] != b'{' {
                i += 1;
            }
            let (mods, vk) = combo(&s[start..i], en)?;
            Piece::Step(Step::Key { mods, vk })
        };
        match piece {
            Piece::Hold(bit, down) => pending = if down { pending | bit } else { pending & !bit },
            Piece::Step(Step::Key { mods, vk }) => {
                steps.push(Step::Key { mods: mods | prefix | pending, vk });
                prefix = 0;
            }
            Piece::Step(other) => {
                steps.push(other);
                prefix = 0;
            }
        }
    }
    Ok(steps)
}

/// 给人看的写法.
pub fn action_label(steps: &[Step], en: bool) -> String {
    let t = |zh: &'static str, eng: &'static str| tr(en, zh, eng).to_string();
    steps
        .iter()
        .map(|s| match s {
            Step::Key { mods, vk } => {
                let mut out = String::new();
                for &b in &MOD_BITS {
                    if mods & b != 0 {
                        out.push_str(mod_name(b));
                        out.push('+');
                    }
                }
                out.push_str(&key_label(*vk, en));
                out
            }
            Step::Mouse(m) => match m {
                Mouse::Click(0) => t("左键", "Left click"),
                Mouse::Click(1) => t("右键", "Right click"),
                Mouse::Click(_) => t("中键", "Middle click"),
                Mouse::Double => t("双击", "Double click"),
                Mouse::Move(x, y) => {
                    if en {
                        format!("Move pointer to ({x}, {y})")
                    } else {
                        format!("指针移到 ({x}, {y})")
                    }
                }
                Mouse::Wheel(n) => {
                    if en {
                        format!("Wheel {n}")
                    } else {
                        format!("滚轮 {n}")
                    }
                }
                Mouse::HWheel(n) => {
                    if en {
                        format!("Horizontal wheel {n}")
                    } else {
                        format!("横向滚轮 {n}")
                    }
                }
            },
            Step::Builtin(Builtin::Hints) => t("KeyHelm: 贴标签", "KeyHelm: hints"),
            Step::Builtin(Builtin::Grid) => t("KeyHelm: 网格", "KeyHelm: grid"),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(mods: u8, vk: u16) -> Step {
        Step::Key { mods, vk }
    }

    // 测试里的用例都是中文的报错
    fn parse_chord(s: &str, leader: Option<u16>) -> Result<Chord, String> {
        super::parse_chord(s, leader, false)
    }

    fn parse_action(s: &str) -> Result<Vec<Step>, String> {
        super::parse_action(s, false)
    }

    fn chord_label(c: &Chord, leader: Option<u16>) -> String {
        super::chord_label(c, leader, false)
    }

    fn action_label(steps: &[Step]) -> String {
        super::action_label(steps, false)
    }

    #[test]
    fn key_names_go_both_ways() {
        assert_eq!(parse_key("Space"), Some(0x20));
        assert_eq!(parse_key("h"), Some(0x48));
        assert_eq!(parse_key("H"), Some(0x48));
        assert_eq!(parse_key("7"), Some(0x37));
        assert_eq!(parse_key("f12"), Some(0x7B));
        assert_eq!(parse_key("F24"), Some(0x87));
        assert_eq!(parse_key("pgdn"), Some(0x22));
        assert_eq!(parse_key(","), Some(0xBC));
        assert_eq!(parse_key("rwin"), Some(0x5C));
        assert_eq!(parse_key("nope"), None);
        assert_eq!(key_name(0x48), "h");
        assert_eq!(key_name(0x7B), "f12");
        assert_eq!(key_name(0x5C), "rwin");
        assert_eq!(norm(0xA3), 0x11);
        assert_eq!((mod_bit(0xA5), mod_vk(SHIFT)), (Some(ALT), 0xA0));
    }

    #[test]
    fn labels_follow_the_language() {
        assert_eq!(key_label(0x25, false), "←");
        assert_eq!(key_label(0x25, true), "←");
        assert_eq!(key_label(0x08, false), "退格");
        assert_eq!(key_label(0x08, true), "Backspace");
        assert_eq!(key_label(0x5C, false), "右Win");
        assert_eq!(key_label(0x5C, true), "RWin");
        assert_eq!(key_label(0x61, false), "小键盘1");
        assert_eq!(key_label(0x61, true), "Num1");
        assert_eq!(key_label(0x7B, true), "F12");
    }

    #[test]
    fn leader_first_means_leader_plus_key() {
        let sp = Some(0x20);
        assert_eq!(parse_chord("space+h", sp), Ok(Chord { leader: true, key: 0x48, ..Default::default() }));
        assert_eq!(parse_chord(" space + shift + o ", sp), Ok(Chord { leader: true, mods: u16::from(SHIFT), key: 0x4F, ..Default::default() }));
        // Space & Ctrl: 主键是 Ctrl 自己
        assert_eq!(parse_chord("space+ctrl", sp), Ok(Chord { leader: true, key: 0x11, ..Default::default() }));
        assert_eq!(parse_chord("space+-", sp), Ok(Chord { leader: true, key: 0xBD, ..Default::default() }));
        assert_eq!(parse_chord("space+d*2", sp), Ok(Chord { leader: true, key: 0x44, double: true, ..Default::default() }));
    }

    #[test]
    fn leader_last_means_key_plus_leader() {
        let sp = Some(0x20);
        // Lalt & Space: 主键就是 leader
        assert_eq!(parse_chord("alt+space", sp), Ok(Chord { leader: true, mods: u16::from(ALT), ..Default::default() }));
        assert_eq!(parse_chord("ctrl+j", sp), Ok(Chord { mods: u16::from(CTRL), key: 0x4A, ..Default::default() }));
        assert_eq!(parse_chord("capslock", sp), Ok(Chord { key: 0x14, ..Default::default() }));
        // 没有 leader 的组合里 space 只是一个普通键
        assert_eq!(parse_chord("leader+h", sp), Ok(Chord { leader: true, key: 0x48, ..Default::default() }));
    }

    #[test]
    fn sided_trigger_prefixes_preserve_both_physical_keys_and_remove_generic_duplicates() {
        let sp = Some(0x20);
        let chord = parse_chord("space+Ctrl+RCtrl+LCtrl+LWin+Shift+Delete*2", sp).unwrap();
        let expected = (u16::from(CTRL) << LEFT_SHIFT) | (u16::from(CTRL) << RIGHT_SHIFT)
            | (u16::from(WIN) << LEFT_SHIFT) | u16::from(SHIFT);
        assert_eq!(chord.mods, expected);
        assert_eq!(mod_classes(chord.mods | REC_LEADER), CTRL | SHIFT | WIN);
        let text = chord_text(&chord);
        assert_eq!(text, "leader+lctrl+rctrl+shift+lwin+delete*2");
        assert_eq!(parse_chord(&text, sp), Ok(chord));
        assert_eq!(chord_label(&chord, sp), "Space + 左Ctrl + 右Ctrl + Shift + 左Win + Delete（连按两次）");
        assert_eq!(super::chord_label(&chord, sp, true), "Space + LCtrl + RCtrl + Shift + LWin + Delete (double tap)");
    }

    #[test]
    fn trigger_main_keys_distinguish_generic_from_sided_modifiers() {
        for (name, vk) in [("lctrl", 0xA2), ("rctrl", 0xA3), ("lalt", 0xA4), ("ralt", 0xA5),
            ("lshift", 0xA0), ("rshift", 0xA1), ("lwin", 0x5B), ("rwin", 0x5C)] {
            let chord = parse_chord(name, None).unwrap();
            assert_eq!((chord.key, chord.exact_key), (vk, true));
            assert_eq!(chord_text(&chord), name);
        }
        for (name, vk) in [("ctrl", 0x11), ("alt", 0x12), ("shift", 0x10), ("win", 0x5B)] {
            let chord = parse_chord(name, None).unwrap();
            assert_eq!((chord.key, chord.exact_key), (vk, false));
            assert_eq!(chord_text(&chord), name);
        }
        let lwin = parse_chord("lwin", None).unwrap();
        assert_eq!(chord_label(&lwin, None), "左Win");
        assert_eq!(super::chord_label(&lwin, None, true), "LWin");
        // 输出动作仍沿用原来的通用键解释。
        assert_eq!(parse_action("rwin rctrl+lshift"), parse_action("win ctrl+shift"));
    }

    #[test]
    fn trigger_mod_uses_native_side_without_affecting_generic_or_leader_bits() {
        assert_eq!(trigger_mod(0x11), u16::from(CTRL));
        assert_eq!(trigger_mod(0xA2), u16::from(CTRL) << LEFT_SHIFT);
        assert_eq!(trigger_mod(0xA3), u16::from(CTRL) << RIGHT_SHIFT);
        assert_eq!(trigger_mod(0x5B), u16::from(WIN) << LEFT_SHIFT);
        assert_eq!(trigger_mod(0x5C), u16::from(WIN) << RIGHT_SHIFT);
        assert_eq!(trigger_mod(b'A'.into()), 0);
        assert_eq!(mod_classes(REC_LEADER), 0);
    }

    #[test]
    fn bad_chords_say_why() {
        let sp = Some(0x20);
        assert!(parse_chord("space", sp).is_err());
        assert!(parse_chord("", sp).is_err());
        assert!(parse_chord("space+h+", sp).is_err());
        assert!(parse_chord("space+nope", sp).is_err());
        assert!(parse_chord("h+space+o", sp).is_err(), "两个主键");
    }

    #[test]
    fn chord_text_uses_the_word_leader() {
        let sp = Some(0x20);
        let canon = |t: &str| chord_text(&parse_chord(t, sp).unwrap());
        // 手写 space 和写 leader 是一回事, 存下来一律是 leader
        assert_eq!(canon("space+h"), "leader+h");
        assert_eq!(canon("leader+shift+o"), "leader+shift+o");
        assert_eq!(canon("space+ctrl"), "leader+ctrl");
        assert_eq!(canon("alt+space"), "alt+leader");
        assert_eq!(canon("ctrl+j"), "ctrl+j");
        assert_eq!(canon("space+d*2"), "leader+d*2");
        assert_eq!(canon("space+comma"), "leader+comma");
        // 正式写法再解析一遍还是它自己
        for t in ["leader+h", "leader+shift+o", "leader+ctrl", "alt+leader", "ctrl+j", "leader+d*2"] {
            assert_eq!(canon(t), t, "{t}");
        }
        assert_eq!(chord_label(&parse_chord("space+shift+left", sp).unwrap(), sp), "Space + Shift + ←");
        assert_eq!(chord_label(&parse_chord("alt+leader", sp).unwrap(), sp), "Alt + Space");
    }

    #[test]
    fn actions_parse_from_plain_names_and_autohotkey() {
        let p = |s: &str| parse_action(s);
        assert_eq!(p("Left").unwrap(), vec![key(0, 0x25)]);
        assert_eq!(p("Ctrl+Space").unwrap(), vec![key(CTRL, 0x20)]);
        assert_eq!(p("Home Enter Up").unwrap(), vec![key(0, 0x24), key(0, 0x0D), key(0, 0x26)]);
        // AutoHotkey 写法
        assert_eq!(p("^{Space}").unwrap(), vec![key(CTRL, 0x20)]);
        assert_eq!(p("{End}{Enter}").unwrap(), vec![key(0, 0x23), key(0, 0x0D)]);
        assert_eq!(p("{Shift Down}{Left}").unwrap(), vec![key(SHIFT, 0x25)]);
        assert_eq!(
            p("{Home}{ShiftDown}{End}{Right}{ShiftUp}{Del}").unwrap(),
            vec![key(0, 0x24), key(SHIFT, 0x23), key(SHIFT, 0x27), key(0, 0x2E)]
        );
        assert_eq!(p("^!{Left}").unwrap(), vec![key(CTRL | ALT, 0x25)]);
        assert_eq!(p("+a").unwrap(), vec![key(SHIFT, 0x41)]);
    }

    #[test]
    fn actions_parse_mouse_and_keyhelm() {
        assert_eq!(parse_action("{mouse:left}").unwrap(), vec![Step::Mouse(Mouse::Click(0))]);
        assert_eq!(parse_action("{mouse:wheel:2} {mouse:move:-20,5}").unwrap(), vec![Step::Mouse(Mouse::Wheel(2)), Step::Mouse(Mouse::Move(-20, 5))]);
        assert_eq!(parse_action("{WheelUp}").unwrap(), vec![Step::Mouse(Mouse::Wheel(1))]);
        for (name, mode) in [("hints", Builtin::Hints), ("grid", Builtin::Grid)] {
            assert_eq!(parse_action(&format!("{{keyhelm:{name}}}")).unwrap(), vec![Step::Builtin(mode)]);
        }
        assert!(parse_action("{mouse:nope}").is_err());
        assert!(parse_action("{Left").is_err());
        assert!(parse_action("nope").is_err());
    }

    #[test]
    fn run_preserves_quoted_arguments_and_windows_paths() {
        let run = parse_run(r#"{RUN:"D:\程序 文件\tool.exe" "" "C:\with space\" "a>={b}" "say ""hello"""}"#, true).unwrap().unwrap();
        assert_eq!(run.program, r"D:\程序 文件\tool.exe");
        assert_eq!(run.args, ["", r"C:\with space\", "a>={b}", "say \"hello\""]);
        assert!(parse_run("{run:}", true).is_err());
        assert!(parse_run("{run:tool.exe} left", true).is_err());
        assert!(parse_run(r#"{run:"tool.exe}"#, true).is_err());
        assert_eq!(parse_run("{mouse:left}", true).unwrap(), None);
    }

    #[test]
    fn action_labels_are_for_humans() {
        let p = |t: &str| parse_action(t).unwrap();
        assert_eq!(action_label(&p("ctrl+c {mouse:left}")), "Ctrl+C 左键");
        assert_eq!(action_label(&p("home shift+end shift+right delete")), "Home Shift+End Shift+→ Delete");
        assert_eq!(action_label(&p("{mouse:move:-20,5} {keyhelm:hints}")), "指针移到 (-20, 5) KeyHelm: 贴标签");
        assert_eq!(p("^ {Enter}"), vec![key(CTRL, 0x0D)]);
        // 英文
        assert_eq!(super::action_label(&p("ctrl+backspace {mouse:right} {keyhelm:grid}"), true), "Ctrl+Backspace Right click KeyHelm: grid");
        let c = parse_chord("space+d*2", Some(0x20)).unwrap();
        assert_eq!(super::chord_label(&c, Some(0x20), true), "Space + D (double tap)");
        assert_eq!(super::parse_chord("space+nope", Some(0x20), true).unwrap_err(), "unknown key \"nope\"");
        assert_eq!(super::parse_action("{Left", true).unwrap_err(), "missing closing brace }");
    }
}
