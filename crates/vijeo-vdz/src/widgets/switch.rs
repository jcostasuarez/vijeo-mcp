//! Class data for Switch (button) version 6 in Vijeo-Designer 6.3 (Switch.dll FUN_618ad920 →
//! FUN_6189fb20): payload following the common object header (0x1CED50DA marker).
//! Grammar and XML mapping documented in NOTAS.md.

use std::collections::BTreeMap;

use super::action::{self, Action, Op};
use super::bin::{Reader, Writer, R};
use super::expr::Expr;
use super::hmi::{ColorBlock, ImageInfo, ImageStorage, LabelStorage, LanguageFont, NativePart, PartBody};
use crate::objects::Node;

pub const SWITCH_VERSION: u32 = 6;
/// Clipboard save flags (bit 0: embed libraries, images, and native part; bit 3).
pub const CLIPBOARD_SAVE_FLAGS: u32 = 9;

/// Bits of the u16 mask following save_flags (XML attribute names;
/// entries marked "no corpus" are deduced from Switch.dll without corpus examples).
pub mod mask {
    /// Has `LampControl` (Mode="WithLamp").
    pub const LAMP: u16 = 1 << 0;
    /// Has `MonitorTag` (MonitorEnabled). No corpus.
    pub const MONITOR: u16 = 1 << 1;
    /// `ReverseOnTouch` (no payload). No corpus (always false).
    pub const REVERSE_ON_TOUCH: u16 = 1 << 2;
    /// Has `InterlockControl` (InterlockEnabled). No corpus in clips.
    pub const INTERLOCK: u16 = 1 << 3;
    /// Has `VisibilityAnimation VisibilityControl`.
    pub const VISIBILITY: u16 = 1 << 4;
    /// Has `BlinkControl` + u16 `BlinkSpeed`. No corpus.
    pub const BLINK: u16 = 1 << 5;
    /// Radio button: u16 RadioGroupID, u16 RadioDelay, `RadioTag`. No corpus.
    pub const RADIO: u16 = 1 << 6;
    /// RadioDelayCheck. No corpus.
    pub const RADIO_DELAY: u16 = 1 << 7;
    /// `BuzzerOnTouchEnabled`.
    pub const BUZZER: u16 = 1 << 8;
    /// `HoldDelayEnabled` (the value is always stored in `hold_delay`).
    pub const HOLD_DELAY: u16 = 1 << 9;
}

/// Switch style: when `save_flags & 1 != 0`, the full native part copy; otherwise, only its name.
#[derive(Debug, Clone, PartialEq)]
pub enum Style {
    Part(NativePart),
    Name(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Radio {
    pub group_id: u16,
    pub delay: u16,
    pub tag: Expr,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Switch {
    pub version: u32,
    pub save_flags: u32,
    /// Bitmask (see `mask`). Data-presence bits are recomputed on write; remaining bits are written as-is.
    pub mask: u16,
    pub lamp: Option<Expr>,
    pub monitor: Option<Expr>,
    pub interlock: Option<Expr>,
    pub visibility: Option<Expr>,
    /// (BlinkControl, BlinkSpeed)
    pub blink: Option<(Expr, u16)>,
    pub radio: Option<Radio>,
    /// HoldDelayValue (1 across the corpus; written even when HOLD_DELAY bit is 0).
    pub hold_delay: u16,
    /// SecurityGroup ("" across the corpus).
    pub security_group: String,
    /// XML WhenTouch, WhenRelease, and WhileTouch (stream order is WhenTouch, WhileTouch, WhenRelease).
    pub on_touch: Vec<Action>,
    pub on_release: Vec<Action>,
    pub while_pressed: Vec<Action>,
    pub colors: ColorBlock,
    pub labels: LabelStorage,
    /// Per-state images (empty except for Bitmap-category switches).
    pub images: ImageStorage,
    /// UseOverlayOn + "On" overlay image.
    pub use_overlay_on: u16,
    pub overlay_on: ImageInfo,
    /// UseOverlayOff + "Off" overlay image (XML `<OverlayImage StateName="Off">`).
    pub use_overlay_off: u16,
    pub overlay_off: ImageInfo,
    /// IsOverlayTrans + OverlayTransColor (defaults to 0 and 0x7B08FF).
    pub overlay_trans: u16,
    pub overlay_trans_color: u32,
    pub style: Style,
}

impl Switch {
    /// Copy only the presentation of a plain switch in the same VDZ panel.
    pub(crate) fn copy_appearance(&mut self, source: Self) -> R<()> {
        for sw in [&*self, &source] {
            if !matches!(sw.style, Style::Name(_)) || sw.lamp.is_some() || sw.monitor.is_some()
                || sw.radio.is_some() || sw.use_overlay_on != 0 || sw.use_overlay_off != 0
            {
                return Err("appearance_from requires two plain disk switches without lamps, monitors, radio or overlays".into());
            }
        }
        self.style = source.style;
        self.colors = source.colors;
        self.images = source.images;
        Ok(())
    }

    pub fn parse(b: &[u8]) -> R<Switch> {
        let mut r = Reader::new(b);
        let s = Switch::parse_from(&mut r)?;
        if r.left() != 0 {
            return Err(format!("{} trailing bytes at {:#x}", r.left(), r.p));
        }
        Ok(s)
    }

    pub fn parse_from(r: &mut Reader) -> R<Switch> {
        r.expect_u32(SWITCH_VERSION, "Switch version")?;
        let save_flags = r.u32()?;
        let m = r.u16()?;
        let opt = |r: &mut Reader, bit: u16| -> R<Option<Expr>> {
            if m & bit != 0 {
                Ok(Some(Expr::parse(r)?))
            } else {
                Ok(None)
            }
        };
        let lamp = opt(r, mask::LAMP)?;
        let monitor = opt(r, mask::MONITOR)?;
        let interlock = opt(r, mask::INTERLOCK)?;
        let visibility = opt(r, mask::VISIBILITY)?;
        let blink = if m & mask::BLINK != 0 { Some((Expr::parse(r)?, r.u16()?)) } else { None };
        let radio = if m & mask::RADIO != 0 {
            Some(Radio { group_id: r.u16()?, delay: r.u16()?, tag: Expr::parse(r)? })
        } else {
            None
        };
        let hold_delay = r.u16()?;
        let security_group = r.bstr()?;
        let on_touch = action::parse_list(r)?;
        // Stream order verified in Vijeo: second list is WhileTouch and third is WhenRelease.
        let while_pressed = action::parse_list(r)?;
        let on_release = action::parse_list(r)?;
        let colors = ColorBlock::parse(r)?;
        let labels = LabelStorage::parse(r, save_flags)?;
        let images = ImageStorage::parse(r, save_flags)?;
        let use_overlay_on = r.u16()?;
        let overlay_on = ImageInfo::parse(r, save_flags)?;
        let use_overlay_off = r.u16()?;
        let overlay_off = ImageInfo::parse(r, save_flags)?;
        let overlay_trans = r.u16()?;
        let overlay_trans_color = r.u32()?;
        let style = if save_flags & 1 != 0 { Style::Part(NativePart::parse(r)?) } else { Style::Name(r.bstr()?) };
        Ok(Switch {
            version: SWITCH_VERSION,
            save_flags,
            mask: m,
            lamp,
            monitor,
            interlock,
            visibility,
            blink,
            radio,
            hold_delay,
            security_group,
            on_touch,
            on_release,
            while_pressed,
            colors,
            labels,
            images,
            use_overlay_on,
            overlay_on,
            use_overlay_off,
            overlay_off,
            overlay_trans,
            overlay_trans_color,
            style,
        })
    }

    /// Effective mask: data-presence bits come from populated fields; the rest come from `mask`.
    pub fn effective_mask(&self) -> u16 {
        let data = mask::LAMP | mask::MONITOR | mask::INTERLOCK | mask::VISIBILITY | mask::BLINK | mask::RADIO;
        let mut m = self.mask & !data;
        for (bit, on) in [
            (mask::LAMP, self.lamp.is_some()),
            (mask::MONITOR, self.monitor.is_some()),
            (mask::INTERLOCK, self.interlock.is_some()),
            (mask::VISIBILITY, self.visibility.is_some()),
            (mask::BLINK, self.blink.is_some()),
            (mask::RADIO, self.radio.is_some()),
        ] {
            if on {
                m |= bit;
            }
        }
        m
    }

    pub fn write(&self, w: &mut Writer) {
        w.u32(self.version);
        w.u32(self.save_flags);
        w.u16(self.effective_mask());
        for e in [&self.lamp, &self.monitor, &self.interlock, &self.visibility].into_iter().flatten() {
            e.write(w);
        }
        if let Some((e, speed)) = &self.blink {
            e.write(w);
            w.u16(*speed);
        }
        if let Some(r) = &self.radio {
            w.u16(r.group_id);
            w.u16(r.delay);
            r.tag.write(w);
        }
        w.u16(self.hold_delay);
        w.bstr(&self.security_group);
        action::write_list(w, &self.on_touch);
        action::write_list(w, &self.while_pressed);
        action::write_list(w, &self.on_release);
        self.colors.write(w);
        self.labels.write(w);
        self.images.write(w);
        w.u16(self.use_overlay_on);
        self.overlay_on.write(w);
        w.u16(self.use_overlay_off);
        self.overlay_off.write(w);
        w.u16(self.overlay_trans);
        w.u32(self.overlay_trans_color);
        match &self.style {
            Style::Part(p) => p.write(w),
            Style::Name(n) => w.bstr(n),
        }
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut w = Writer::new();
        self.write(&mut w);
        w.o
    }

    /// New switch using the most common corpus defaults.
    pub fn button(spec: &ButtonSpec) -> Switch {
        let label = spec.label.map(|t| {
            LabelStorage::static_text(t, spec.font.clone().unwrap_or_else(LanguageFont::modern_6x10), 1, 1, 0)
        });
        let kinds = |l: &[Op]| l.iter().map(|o| o.kind()).collect::<Vec<u32>>();
        let acts = |l: &[Op], first: u32| {
            l.iter().enumerate().map(|(i, o)| Action::new(o.clone(), first + i as u32)).collect::<Vec<_>>()
        };
        let on_touch = acts(&spec.on_touch, 1);
        let on_release = acts(&spec.on_release, 1 + on_touch.len() as u32);
        let while_pressed = acts(&spec.while_pressed, 1 + (on_touch.len() + on_release.len()) as u32);
        let mut m = 0;
        if spec.buzzer {
            m |= mask::BUZZER;
        }
        let mut s = Switch {
            version: SWITCH_VERSION,
            save_flags: CLIPBOARD_SAVE_FLAGS,
            mask: m,
            lamp: spec.lamp.map(Expr::cond),
            monitor: None,
            interlock: spec.interlock.map(Expr::cond),
            visibility: spec.visibility.map(Expr::cond),
            blink: None,
            radio: None,
            hold_delay: 1,
            security_group: String::new(),
            on_touch,
            on_release,
            while_pressed,
            colors: spec.colors.clone(),
            labels: label.clone().unwrap_or_else(LabelStorage::none),
            images: ImageStorage::empty(2),
            use_overlay_on: 0,
            overlay_on: ImageInfo::empty(),
            use_overlay_off: 0,
            overlay_off: ImageInfo::empty(),
            overlay_trans: 0,
            overlay_trans_color: 0x7B08FF,
            style: Style::Part(NativePart::switch(
                spec.style,
                [kinds(&spec.on_touch), kinds(&spec.while_pressed), kinds(&spec.on_release)],
                label.is_some(),
                spec.lamp.is_some(),
                spec.visibility.is_some(),
                spec.interlock.is_some(),
            )),
        };
        s.mask = s.effective_mask();
        s
    }
}

/// Parameters for a new switch (`Switch::button`).
#[derive(Debug, Clone)]
pub struct ButtonSpec<'a> {
    /// Label text (language 1); `None` for no label.
    pub label: Option<&'a str>,
    /// Label font; defaults to GPFontModern6x10.
    pub font: Option<LanguageFont>,
    pub on_touch: Vec<Op>,
    pub on_release: Vec<Op>,
    pub while_pressed: Vec<Op>,
    /// Lamp variable (`LampControl`), e.g. `MyController.System.xStatManMode`.
    pub lamp: Option<&'a str>,
    /// Interlock variable (`InterlockControl`).
    pub interlock: Option<&'a str>,
    /// Visibility variable (`VisibilityControl`).
    pub visibility: Option<&'a str>,
    pub colors: ColorBlock,
    /// Native style (file in `Vijeo-Frame\NativeStyles\Primitive`): defaults to "Square03".
    pub style: &'a str,
    pub buzzer: bool,
}

impl Switch {
    /// Sets or clears the `InterlockControl` expression (`mask::INTERLOCK`), keeping `mask` and
    /// any embedded clipboard `NativePart` flags synchronized.
    pub fn set_interlock(&mut self, expr: Option<Expr>) {
        let on = expr.is_some();
        self.interlock = expr;
        self.mask = self.effective_mask();
        if let Style::Part(p) = &mut self.style {
            if let PartBody::Switch { interlock, .. } = &mut p.body {
                *interlock = u32::from(on);
            }
        }
    }

    /// Sets or clears the `VisibilityControl` expression (`mask::VISIBILITY`), keeping `mask` and
    /// any embedded clipboard `NativePart` flags synchronized.
    pub fn set_visibility(&mut self, expr: Option<Expr>) {
        let on = expr.is_some();
        self.visibility = expr;
        self.mask = self.effective_mask();
        if let Style::Part(p) = &mut self.style {
            p.visibility = u32::from(on);
        }
    }

    /// Sets or clears the `LampControl` expression (`mask::LAMP`), keeping `mask` and
    /// any embedded clipboard `NativePart` flags synchronized.
    pub fn set_lamp(&mut self, expr: Option<Expr>) {
        let on = expr.is_some();
        self.lamp = expr;
        self.mask = self.effective_mask();
        if let Style::Part(p) = &mut self.style {
            if let PartBody::Switch { lamp, .. } = &mut p.body {
                *lamp = u32::from(on);
            }
        }
    }

    /// Sets or clears the `MonitorTag` expression (`mask::MONITOR`).
    pub fn set_monitor(&mut self, expr: Option<Expr>) {
        self.monitor = expr;
        self.mask = self.effective_mask();
    }

    /// Enables or disables `BuzzerOnTouchEnabled` (`mask::BUZZER`).
    pub fn set_buzzer(&mut self, enabled: bool) {
        if enabled {
            self.mask |= mask::BUZZER;
        } else {
            self.mask &= !mask::BUZZER;
        }
    }
}

fn parse_bool_prop(key: &str, v: &str) -> R<bool> {
    match v.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "si" | "sí" | "on" => Ok(true),
        "0" | "false" | "no" | "off" => Ok(false),
        _ => Err(format!("'{key}' expects a boolean (true/false), got '{v}'")),
    }
}

/// Updates properties on a `Switch` node (`interlock`, `visibility`, `lamp`, `monitor`,
/// `security_group`, `buzzer`, `hold_delay`). Passing an empty string for `interlock`,
/// `visibility`, `lamp`, or `monitor` clears that expression.
/// Returns `(changes, referenced_variables)`.
pub fn set_switch_properties(node: &mut Node, props: &BTreeMap<String, String>) -> R<(Vec<String>, Vec<String>)> {
    if node.kind() != "Switch" {
        return Err(format!("'{}' is a {}, not a Switch", node.name(), node.kind()));
    }
    if props.is_empty() {
        return Err("no properties specified".into());
    }
    let mut sw = Switch::parse(node.class_data())?;
    let mut changes = Vec::new();
    let mut vars = Vec::new();
    let mut add_vars = |e: &Expr| {
        for v in e.referenced_vars() {
            if !vars.contains(&v) {
                vars.push(v);
            }
        }
    };
    for (key, value) in props {
        let v = value.trim();
        match key.to_ascii_lowercase().as_str() {
            "interlock" | "interlock_control" | "interlockcontrol" => {
                if v.is_empty() {
                    sw.set_interlock(None);
                    changes.push("interlock = (cleared)".into());
                } else {
                    let e = Expr::parse_cond(v)?;
                    add_vars(&e);
                    let ui = e.ui_string();
                    sw.set_interlock(Some(e));
                    changes.push(format!("interlock = {ui}"));
                }
            }
            "visibility" | "visibility_control" | "visibilitycontrol" => {
                if v.is_empty() {
                    sw.set_visibility(None);
                    changes.push("visibility = (cleared)".into());
                } else {
                    let e = Expr::parse_cond(v)?;
                    add_vars(&e);
                    let ui = e.ui_string();
                    sw.set_visibility(Some(e));
                    changes.push(format!("visibility = {ui}"));
                }
            }
            "lamp" | "lamp_control" | "lampcontrol" => {
                if v.is_empty() {
                    sw.set_lamp(None);
                    changes.push("lamp = (cleared)".into());
                } else {
                    let e = Expr::parse_cond(v)?;
                    add_vars(&e);
                    let ui = e.ui_string();
                    sw.set_lamp(Some(e));
                    changes.push(format!("lamp = {ui}"));
                }
            }
            "monitor" | "monitor_tag" | "monitortag" => {
                if v.is_empty() {
                    sw.set_monitor(None);
                    changes.push("monitor = (cleared)".into());
                } else {
                    let e = Expr::parse_cond(v)?;
                    add_vars(&e);
                    let ui = e.ui_string();
                    sw.set_monitor(Some(e));
                    changes.push(format!("monitor = {ui}"));
                }
            }
            "security_group" | "securitygroup" => {
                sw.security_group = v.to_owned();
                changes.push(format!("security_group = {v}"));
            }
            "buzzer" | "buzzer_on_touch" | "buzzerontouchenabled" => {
                let on = parse_bool_prop(key, v)?;
                sw.set_buzzer(on);
                changes.push(format!("buzzer = {on}"));
            }
            "hold_delay" | "holddelay" => {
                if v.is_empty() || v == "0" {
                    sw.mask &= !mask::HOLD_DELAY;
                    if let Style::Part(p) = &mut sw.style {
                        if let PartBody::Switch { hold_delay, .. } = &mut p.body {
                            *hold_delay = 0;
                        }
                    }
                    changes.push("hold_delay = (disabled)".into());
                } else {
                    let secs: u16 = v.parse().map_err(|_| format!("invalid hold_delay '{v}': expected integer >= 0"))?;
                    validate_hold_delay(secs)?;
                    sw.hold_delay = secs;
                    sw.mask |= mask::HOLD_DELAY;
                    if let Style::Part(p) = &mut sw.style {
                        if let PartBody::Switch { hold_delay, .. } = &mut p.body {
                            *hold_delay = 1;
                        }
                    }
                    changes.push(format!("hold_delay = {secs}"));
                }
            }
            "variable" | "var" | "tag" => {
                return Err(format!(
                    "Switch '{}' has no single 'variable' property; use 'lamp', 'monitor', 'interlock', 'visibility', or op 'set_actions'",
                    node.name()
                ));
            }
            _ => {
                return Err(format!(
                    "Switch '{}' does not support property '{key}' (supported: interlock, visibility, lamp, monitor, security_group, buzzer, hold_delay)",
                    node.name()
                ));
            }
        }
    }
    node.set_class_data(&sw.to_bytes())?;
    Ok((changes, vars))
}

/// Replaces `old` with `new` inside structured condition expressions of a `Switch`
/// (`interlock`, `visibility`, `lamp`, `monitor`, `blink`, `radio`), recompiling matched
/// expressions so `raw`, `compiled`, `compiled2`, and `lists` stay in sync.
/// Returns how many expressions were updated.
pub fn replace_switch_expressions(node: &mut Node, old: &str, new: &str) -> R<usize> {
    if node.kind() != "Switch" {
        return Ok(0);
    }
    let Ok(mut sw) = Switch::parse(node.class_data()) else {
        return Ok(0);
    };
    let mut hits = 0;
    for e in [&mut sw.lamp, &mut sw.monitor, &mut sw.interlock, &mut sw.visibility].into_iter().flatten() {
        if e.replace_expr(old, new)? {
            hits += 1;
        }
    }
    if let Some((e, _)) = &mut sw.blink {
        if e.replace_expr(old, new)? {
            hits += 1;
        }
    }
    if let Some(r) = &mut sw.radio {
        if r.tag.replace_expr(old, new)? {
            hits += 1;
        }
    }
    if hits > 0 {
        node.set_class_data(&sw.to_bytes())?;
    }
    Ok(hits)
}

/// Switch and list input settings both use seconds. Zero in the property API
/// disables the option, but cannot be stored as an enabled delay.
pub(crate) fn validate_hold_delay(seconds: u16) -> Result<(), String> {
    if (1..=60).contains(&seconds) {
        Ok(())
    } else {
        Err(format!("Enabled hold_delay must be 1..=60 seconds (got {seconds})."))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::objects::{guid_bytes, EMPTY_EXTENSION};
    use crate::widgets::build::GUID_SWITCH;
    use crate::widgets::hmi::StateColors;

    fn sample_switch_node() -> Node {
        let spec = ButtonSpec {
            label: Some("Cmd"),
            font: None,
            on_touch: vec![Op::BitSet(Expr::bit_dest("LAB3_Cmd"))],
            on_release: vec![],
            while_pressed: vec![],
            lamp: None,
            interlock: None,
            visibility: None,
            colors: ColorBlock::own(StateColors::standard(0x00FF00), StateColors::standard(0xC0C0C0)),
            style: "Square03",
            buzzer: true,
        };
        let sw = Switch::button(&spec);
        Node::new_leaf(guid_bytes(GUID_SWITCH).unwrap(), "Interruptor01", [10, 20, 60, 24], &EMPTY_EXTENSION, &sw.to_bytes()).unwrap()
    }

    #[test]
    fn appearance_keeps_switch_behavior_and_labels() {
        let mut dest = Switch::parse(sample_switch_node().class_data()).unwrap();
        dest.style = Style::Name("Switch_0001".into());
        dest.save_flags &= !1;
        dest.security_group = "Operators".into();
        dest.set_interlock(Some(Expr::parse_cond("Permit == 1").unwrap()));
        let mut source = dest.clone();
        source.style = Style::Name("Switch_0003".into());
        source.colors = ColorBlock::own(StateColors::standard(0), StateColors::standard(1));
        source.on_touch.clear();
        source.set_interlock(None);
        source.security_group.clear();
        let mut expected = dest.clone();
        expected.style = source.style.clone();
        expected.colors = source.colors.clone();
        dest.copy_appearance(source.clone()).unwrap();
        assert_eq!(dest, expected);
        source.use_overlay_off = 1;
        assert!(dest.copy_appearance(source).is_err());
        assert_eq!(dest, expected);
    }
    #[test]
    fn enabled_hold_delay_has_a_bounded_value_and_zero_disables_it() {
        let mut node = sample_switch_node();
        for (text, expected) in [("1", Some(1)), ("60", Some(60)), ("0", None)] {
            set_switch_properties(&mut node, &[("hold_delay".into(), text.into())].into()).unwrap();
            assert_eq!(crate::actions::parse_switch_events(node.class_data()).unwrap().0, expected);
        }
        let before = node.class_data().to_vec();
        assert!(set_switch_properties(&mut node, &[("hold_delay".into(), "61".into())].into()).is_err());
        assert_eq!(node.class_data(), before);
    }

    #[test]
    fn sets_replaces_and_clears_switch_interlock_roundtrip() {
        let mut node = sample_switch_node();
        let props: BTreeMap<String, String> = [("interlock".into(), "HMI_Local_SET == 3".into())].into();
        let (ch, vars) = set_switch_properties(&mut node, &props).unwrap();
        assert_eq!(ch, vec!["interlock = HMI_Local_SET == 3"]);
        assert_eq!(vars, vec!["HMI_Local_SET"]);

        let sw = Switch::parse(node.class_data()).unwrap();
        assert_eq!(sw.to_bytes(), node.class_data());
        assert_ne!(sw.mask & mask::INTERLOCK, 0);
        let il = sw.interlock.as_ref().unwrap();
        assert_eq!(il.ui_string(), "HMI_Local_SET == 3");
        assert_eq!(il.compiled, "(TagDB.HMI_Local_SET.getIntValue(0)) ==3");
        if let Style::Part(p) = &sw.style {
            if let PartBody::Switch { interlock, .. } = p.body {
                assert_eq!(interlock, 1);
            } else {
                panic!("expected Switch part body");
            }
        }

        // Replace `HMI_Local_SET == 3` -> `HMI_Local_SET == 5` updates both raw and compiled.
        assert_eq!(replace_switch_expressions(&mut node, "HMI_Local_SET == 3", "HMI_Local_SET == 5").unwrap(), 1);
        let sw2 = Switch::parse(node.class_data()).unwrap();
        assert_eq!(sw2.to_bytes(), node.class_data());
        let il2 = sw2.interlock.as_ref().unwrap();
        assert_eq!(il2.ui_string(), "HMI_Local_SET == 5");
        assert_eq!(il2.compiled, "(TagDB.HMI_Local_SET.getIntValue(0)) ==5");

        // Clear interlock.
        let clear: BTreeMap<String, String> = [("interlock".into(), "".into())].into();
        let (ch2, vars2) = set_switch_properties(&mut node, &clear).unwrap();
        assert_eq!(ch2, vec!["interlock = (cleared)"]);
        assert!(vars2.is_empty());
        let sw3 = Switch::parse(node.class_data()).unwrap();
        assert_eq!(sw3.mask & mask::INTERLOCK, 0);
        assert!(sw3.interlock.is_none());
    }

    #[test]
    fn edits_real_unifilar_lab3_switch_interlock_roundtrip() {
        let p = std::path::Path::new(r"tests/fixtures/SAMPLE_LAB3_B.vdz");
        if !p.is_file() {
            return;
        }
        let mut cfb = crate::swx::open_vdz(p).unwrap();
        let screens = crate::screens::list_screens(&mut cfb, 0, false);
        let scr = screens.iter().find(|s| s.name == "Unifilar_LAB3").expect("Unifilar_LAB3");
        let go = crate::swx::stream(&mut cfb, &format!("{}/GraphicalObject", scr.dir)).unwrap();
        let mut po = crate::objects::PanelObjects::parse(&go).unwrap();
        let (_, mut sw_node) = po.objects.iter().find(|(_, n)| n.name() == "Interruptor01").unwrap().clone();
        let orig = Switch::parse(sw_node.class_data()).unwrap();
        assert_eq!(orig.to_bytes(), sw_node.class_data());
        assert_eq!(orig.interlock.as_ref().unwrap().ui_string(), "HMI_Local_SET == 3");

        // Replacing "HMI_Local_SET == 3" -> "HMI_Local_SET == 5" updates both raw and compiled.
        assert_eq!(replace_switch_expressions(&mut sw_node, "HMI_Local_SET == 3", "HMI_Local_SET == 5").unwrap(), 1);
        let edited = Switch::parse(sw_node.class_data()).unwrap();
        assert_eq!(edited.to_bytes(), sw_node.class_data());
        assert_eq!(edited.interlock.as_ref().unwrap().ui_string(), "HMI_Local_SET == 5");
        assert_eq!(edited.interlock.as_ref().unwrap().compiled, "(TagDB.HMI_Local_SET.getIntValue(0)) ==5");
        // Put back in PanelObjects and verify PanelObjects roundtrip.
        let slot = po.objects.iter_mut().find(|(_, n)| n.name() == "Interruptor01").unwrap();
        slot.1 = sw_node;
        let encoded = po.stream();
        crate::objects::PanelObjects::parse(&encoded).unwrap();
    }

    #[test]
    fn switch_variable_property_returns_helpful_hint() {
        let mut node = sample_switch_node();
        let err = set_switch_properties(&mut node, &[("variable".into(), "LAB5_Cmd".into())].into()).unwrap_err();
        assert!(err.contains("no single 'variable' property"), "err={err}");
        assert!(err.contains("set_actions"), "err={err}");
    }
}
