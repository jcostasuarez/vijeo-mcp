//! Editor constraints from CResourceManager and CNewLibraryDlg, Vijeo 6.3.0 and 6.3.1.
//! Check numbered states independently of the special rows (Off, Invalid, etc.).

use super::*;
use crate::tagdb::{prop, TagDb};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Text,
    Color,
    Image,
    Font,
}

impl Kind {
    fn limit(self, model: Option<&str>) -> usize {
        // CResourceManager::Validate and AddLibrary: the tablet exception is for text.
        if self == Self::Text && model.is_some_and(|m| m.eq_ignore_ascii_case("Model_Tablets") || m.eq_ignore_ascii_case("Model_iOS")) {
            10
        } else {
            256
        }
    }

    fn state_range(self, flags: u32) -> std::ops::RangeInclusive<usize> {
        let list = flags & OBJECT_SUPPORT_LIST != 0;
        let min = if self == Self::Text && flags & (OBJECT_SUPPORT_SELECTOR | OBJECT_SUPPORT_METER | OBJECT_SUPPORT_BAR_GRAPH) != 0 {
            2
        } else {
            usize::from(list)
        };
        let max = if list {
            255
        } else if flags & OBJECT_SUPPORT_SELECTOR != 0 {
            33
        } else {
            32
        };
        min..=max
    }

    // GetColumnArray / IsColumnSupported. A library may serve several
    // objects. Accept a column if any of those objects supports it.
    fn check_columns(
        self,
        flags: u32,
        blink: Option<u8>,
        pattern: Option<u8>,
        dynamic: bool,
    ) -> Result<(), (u32, &'static str, &'static str)> {
        let list = flags & OBJECT_SUPPORT_LIST != 0;
        if let Some(speed) = blink {
            let supported = match self {
                Kind::Color => {
                    list || flags & (OBJECT_SUPPORT_METER | OBJECT_SUPPORT_BAR_GRAPH | OBJECT_SUPPORT_LAMP | OBJECT_SUPPORT_DATA_DISPLAY)
                        != 0
                }
                Kind::Image => list,
                _ => false,
            };
            if !supported {
                return Err((99025, "blink", "Blink is unavailable for the objects using this resource."));
            }
            if speed > 2 {
                return Err((99024, "blink", "Resource blink must be 0 (None), 1 (Slow) or 2 (Fast)."));
            }
        }
        if let Some(fill) = pattern {
            if self != Kind::Color || flags & (OBJECT_SUPPORT_SWITCH | OBJECT_SUPPORT_LAMP | OBJECT_SUPPORT_COLOR_ANIMATION) == 0 {
                return Err((
                    99025,
                    "pattern",
                    "Pattern requires a switch, lamp or color animation resource. A list alone has no pattern column.",
                ));
            }
            if fill > 9 {
                return Err((99025, "pattern", "Fill pattern must be in 0..=9 (0 invisible, 1 solid, 2 to 9 patterned)."));
            }
        }
        if dynamic && !(list && matches!(self, Kind::Text | Kind::Image)) {
            return Err((99025, "value", "A trigger value requires a text or image list."));
        }
        Ok(())
    }

    pub(super) fn check_input(self, flags: u32, blink: Option<u8>, pattern: Option<u8>, dynamic: bool) -> VijeoResult<()> {
        self.check_columns(flags, blink, pattern, dynamic).map_err(|(_, field, msg)| VijeoError::invalid(field, msg))
    }

    pub(super) fn check_count(self, flags: u32, count: usize) -> Result<(), String> {
        let range = self.state_range(flags);
        if !range.contains(&count) {
            return Err(format!("{self:?} resource has {count} numbered states, expected {range:?} for object support {flags:#x}."));
        }
        Ok(())
    }

    pub(super) fn check_states(self, flags: u32, dynamic_type: Option<u8>, states: &[RawRmRow]) -> VijeoResult<()> {
        self.check_count(flags, states.len()).map_err(|e| VijeoError::invalid("states", e))?;
        check_values(states, dynamic_type).map_err(|(_, e)| VijeoError::invalid("states", e))
    }
}

// CPFUtility::StrInternalToInt converts via VarI4FromStr. Designer can export
// invalid inputs as 0 or round fractional values. Check the exact decimal
// representation before conversion, without rounding through a binary float.
fn integer_trigger(value: &str) -> Option<i32> {
    let s = value.trim();
    if let Ok(n) = s.parse::<i32>() {
        return Some(n);
    }
    let (mantissa, exponent) = match s.split_once(['e', 'E']) {
        Some((m, e)) => (m, e.parse::<i32>().ok()?),
        None => (s, 0),
    };
    let unsigned = mantissa.strip_prefix(['-', '+']).unwrap_or(mantissa);
    let (whole, fraction) = unsigned.split_once('.').unwrap_or((unsigned, ""));
    if unsigned.is_empty() || unsigned == "." || !whole.bytes().chain(fraction.bytes()).all(|c| c.is_ascii_digit()) {
        return None;
    }
    let digits = format!("{whole}{fraction}");
    let significant = digits.trim_start_matches('0');
    if significant.is_empty() {
        return Some(0);
    }
    let core = significant.trim_end_matches('0');
    let zeros = i32::try_from(significant.len() - core.len()).ok()?;
    let power = exponent.checked_sub(i32::try_from(fraction.len()).ok()?)?.checked_add(zeros)?;
    if !(0..=9).contains(&power) || core.len() + power as usize > 10 {
        return None;
    }
    let magnitude = core.parse::<i64>().ok()? * 10_i64.pow(power as u32);
    i32::try_from(if mantissa.starts_with('-') { -magnitude } else { magnitude }).ok()
}

fn check_values(states: &[RawRmRow], dynamic_type: Option<u8>) -> Result<(), (u32, String)> {
    let mut used = HashMap::new();
    let mut numbers = HashMap::new();
    for (i, row) in states.iter().enumerate() {
        if let Some(RawRmWidget::Dynamic(value)) = row.get(COL_DYNAMIC) {
            if value.value.is_empty() {
                return Err((99026, format!("State {i} has an empty trigger value.")));
            }
            if let Some(first) = used.insert(&value.value, i) {
                return Err((99019, format!("States {first} and {i} use the same trigger value '{}'.", value.value)));
            }
            if dynamic_type == Some(DYNAMIC_TYPE_INTEGER) {
                let n = integer_trigger(&value.value)
                    .ok_or_else(|| (99026, format!("State {i} needs an exact integer trigger in -2147483648..=2147483647.")))?;
                if let Some(first) = numbers.insert(n, i) {
                    return Err((99026, format!("States {first} and {i} both convert to integer trigger {n}.")));
                }
            }
        }
    }
    Ok(())
}

// Only load the selected target's variables for writes which contain variable
// insertions. Both offline validators already have a selected TagDb.
pub(super) fn label_db(cfb: &mut Cfb, target: usize, needed: bool) -> VijeoResult<Option<TagDb>> {
    if !needed {
        return Ok(None);
    }
    let mut db = crate::validator::validated_services(cfb)?;
    db.select(target)?;
    Ok(Some(db))
}

pub(super) fn uses_variables(st: &TextStateInput) -> bool {
    st.text.contains("<var:") || st.localized_texts.values().any(|s| s.contains("<var:"))
}

// CPFUtility::IsValidVariableInsertion. Structured members and indexed or
// system expressions that can't be resolved directly are left to Designer.
fn check_variable(db: &TagDb, name: &str, format: Option<&str>) -> Result<(), String> {
    let Some(var) = db.find_var(name) else {
        if name.starts_with(|c: char| c.is_ascii_alphabetic()) && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err(format!("Variable '{name}' is missing from this target."));
        }
        return Ok(());
    };
    let Some(fmt) = format else { return Ok(()) };
    let code = var.props.iter().find(|p| p.id == prop::TYPE).and_then(|p| p.int());
    let ty = db.data_type_name(code);
    let (limit, decimals) = match ty.as_str() {
        "BOOL" => (1, false),
        "STRING" => (100, false),
        "REAL" => (17, true),
        "INT" | "DINT" | "UINT" | "UDINT" | "Integer" => (10, true),
        _ => return Ok(()),
    };
    // Syntax and fractional digit count were checked by valid_digit_format.
    let width = fmt.split('.').next().and_then(|v| v.parse::<u32>().ok());
    if !width.is_some_and(|n| n <= limit) || (!decimals && fmt.contains('.')) {
        let suffix = if decimals { "" } else { " with no decimal point" };
        return Err(format!("Invalid format '{fmt}' for {ty} variable '{name}'. Use 1 to {limit} digits{suffix}."));
    }
    Ok(())
}

// Both releases recognize the same timestamp tokens, delimiters and
// single-quoted literals. A doubled quote leaves the current mode unchanged.
fn check_timestamp(body: &str) -> Result<(), (u32, String)> {
    let mut quoted = false;
    let mut prev = None;
    let mut run = 0;
    for ch in body.chars() {
        run = if prev == Some(ch) { run + 1 } else { 1 };
        prev = Some(ch);
        let limit = match ch {
            'y' | 'M' => 4,
            'd' | 'H' | 'h' | 'm' | 's' => 2,
            _ => usize::MAX,
        };
        if !quoted && run > limit {
            return Err((99023, format!("Timestamp token '{ch}' may repeat at most {limit} times.")));
        }
        if ch == '\'' {
            quoted = !quoted;
        } else if !quoted && !ch.is_whitespace() && !r"yMdHhmsa-:\/^$()<>{}[].*+".contains(ch) {
            return Err((99023, format!("Unexpected timestamp character '{ch}'. Enclose literal text in single quotes.")));
        }
    }
    if quoted {
        return Err((99021, "Unpaired quote in a resource timestamp.".into()));
    }
    Ok(())
}

// CPFUtility::IsValidDefinedMessage dispatches three case-sensitive searches.
fn check_label(text: &str, db: Option<&TagDb>) -> Result<(), (u32, String)> {
    if text.encode_utf16().count() > 255 {
        return Err((99020, "Resource label exceeds 255 UTF-16 code units.".into()));
    }
    for prefix in ["<var:", "<timestamp:", "<url:"] {
        let mut rest = text;
        while let Some((_, after)) = rest.split_once(prefix) {
            let Some((body, tail)) = after.split_once('>') else {
                return Err((99021, "Missing '>' in a dynamic resource label.".into()));
            };
            match prefix {
                "<var:" => {
                    let (name, format) = body.split_once(',').map_or((body, None), |(n, f)| (n, Some(f.trim())));
                    let name = name.trim();
                    if name.is_empty() {
                        return Err((99021, "Empty variable in a resource label.".into()));
                    }
                    if format.is_some_and(|fmt| !valid_digit_format(fmt)) {
                        return Err((99021, "Invalid variable format in a resource label. Use total or total.decimals with fewer decimals than total digits.".into()));
                    }
                    if let Some(db) = db {
                        check_variable(db, name, format).map_err(|msg| (99022, msg))?;
                    }
                }
                "<timestamp:" => check_timestamp(body)?,
                "<url:" if !body.split_once(',').is_some_and(|(a, b)| a.trim() == "AirPlus" && b.trim() == "Alarm") => {
                    return Err((99021, "The supported alarm link is <url: AirPlus,Alarm>.".into()));
                }
                _ => {}
            }
            rest = tail;
        }
    }
    Ok(())
}

fn valid_digit_format(format: &str) -> bool {
    fn digits(s: &str) -> Option<u32> {
        if !s.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        s.parse().ok()
    }
    // Strings allow 100 characters. Formats containing a decimal point
    // are numeric and even the widest supported numeric format has 17 digits.
    match format.split_once('.') {
        None => matches!(digits(format), Some(1..=100)),
        Some((width, decimals)) => matches!((digits(width), digits(decimals)), (Some(n @ 1..=17), Some(d)) if d < n),
    }
}

pub(super) fn check_text_input(state: &TextStateInput, db: Option<&TagDb>) -> VijeoResult<()> {
    check_label(&state.text, db).map_err(|(_, e)| VijeoError::invalid("text", e))?;
    for (lang, text) in &state.localized_texts {
        check_label(text, db).map_err(|(_, e)| VijeoError::invalid("localized_texts", format!("{lang}: {e}")))?;
    }
    Ok(())
}

impl RawResourceManager {
    fn names(&self) -> impl Iterator<Item = (Kind, usize, &str)> {
        let colors = self.color_libraries.iter().enumerate().map(|(i, l)| (Kind::Color, i, l.name.value.as_str()));
        let texts = self.text_libraries.iter().enumerate().map(|(i, l)| (Kind::Text, i, l.name.value.as_str()));
        let images = self.image_libraries.iter().enumerate().map(|(i, l)| (Kind::Image, i, l.name.value.as_str()));
        let fonts = self.font_libraries.iter().enumerate().map(|(i, l)| (Kind::Font, i, l.name.as_str()));
        colors.chain(texts).chain(images).chain(fonts)
    }

    pub(super) fn check_unique(&self, name: &str, skip: Option<(Kind, usize)>) -> VijeoResult<()> {
        let field = if skip.is_some() { "new_name" } else { "name" };
        if let Some((kind, _, _)) = self.names().find(|(kind, i, n)| Some((*kind, *i)) != skip && n.eq_ignore_ascii_case(name)) {
            return Err(VijeoError::invalid(field, format!("{kind:?} resource '{name}' already exists")));
        }
        Ok(())
    }

    pub(super) fn check_add(&self, cfb: &mut Cfb, target: usize, kind: Kind, name: &str) -> VijeoResult<()> {
        self.check_unique(name, None)?;
        let count = self.names().filter(|(k, _, _)| *k == kind).count();
        if count >= 256 || (kind == Kind::Text && count >= 10) {
            let targets = swx::read_targets(cfb, None);
            let limit = kind.limit(targets.get(target).and_then(|t| t.model.as_deref()));
            if count >= limit {
                return Err(VijeoError::invalid("name", format!("target already has the maximum of {limit} {kind:?} resources")));
            }
        }
        Ok(())
    }

    pub(crate) fn check_editor(
        &self,
        model: Option<&str>,
        lang: Option<&LangTable>,
        db: Option<&TagDb>,
        mut report: impl FnMut(u32, &str, String),
    ) {
        for (kind, count) in [
            (Kind::Text, self.text_libraries.len()),
            (Kind::Image, self.image_libraries.len()),
            (Kind::Color, self.color_libraries.len()),
            (Kind::Font, self.font_libraries.len()),
        ] {
            let max = kind.limit(model);
            if count > max {
                report(99017, "Resources", format!("Target has {count} {kind:?} resources, maximum {max}."));
            }
        }
        let mut seen = HashMap::new();
        for (kind, i, name) in self.names() {
            if let Err(e) = crate::validator::editor::check_identifier(name, false) {
                report(99017, name, format!("Invalid {kind:?} resource name: {e}"));
            }
            if let Some(first) = seen.insert(name.to_ascii_lowercase(), kind) {
                report(99017, name, format!("Duplicate resource name in {first:?} and {kind:?} libraries."));
            }
            let (flags, rows, states, dynamic_type) = match kind {
                Kind::Text => {
                    let l = &self.text_libraries[i];
                    (l.object_support, &l.rows, &l.states, Some(l.dynamic_type))
                }
                Kind::Image => {
                    let l = &self.image_libraries[i];
                    (l.object_support, &l.rows, &l.states, Some(l.dynamic_type))
                }
                Kind::Color => {
                    let l = &self.color_libraries[i];
                    (l.object_support, &l.rows, &l.states, None)
                }
                Kind::Font => continue,
            };
            for (i, row) in rows.iter().chain(states).enumerate() {
                let blink = match row.get(COL_BLINK) {
                    Some(RawRmWidget::Blink(b)) => Some(*b),
                    _ => None,
                };
                let pattern = match row.get(COL_PATTERN) {
                    Some(RawRmWidget::Pattern(p)) => Some(*p),
                    _ => None,
                };
                if let Err((code, field, msg)) = kind.check_columns(flags, blink, pattern, row.get(COL_DYNAMIC).is_some()) {
                    let position = if i < rows.len() { format!("special row {}", row.row_id) } else { format!("state {}", i - rows.len()) };
                    report(code, name, format!("{position}, {field}: {msg}"));
                }
            }
            if let Err(e) = kind.check_count(flags, states.len()) {
                report(99018, name, e);
            }
            if let Err((code, e)) = check_values(states, dynamic_type) {
                report(code, name, e);
            }
        }
        for lib in &self.text_libraries {
            for row in lib.rows.iter().chain(&lib.states) {
                let Some(RawRmWidget::Label(label)) = row.get(COL_LABEL) else { continue };
                match label {
                    LabelText::StringId(id) => {
                        if let Some(table) = lang {
                            for i in 0..=table.extra_languages.len() {
                                if let Some(text) = table.text_for_language(i, *id) {
                                    if let Err((code, e)) = check_label(text, db) {
                                        report(code, &lib.name.value, format!("String {id}, language index {i}: {e}"));
                                    }
                                }
                            }
                        }
                    }
                    LabelText::Texts(list) => {
                        for item in &list.items {
                            if !item.text_null {
                                if let Err((code, e)) = check_label(&item.text, db) {
                                    report(code, &lib.name.value, format!("{}: {e}", item.language));
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Imported translations share LangManagerData with unrelated, potentially longer project text.
/// The editor limit belongs to resource labels, not every string in the language table.
pub fn check_resource_translations(
    cfb: &mut Cfb,
    target: usize,
    lang: &LangTable,
    rows: &[crate::langdb::TranslationImportRow],
) -> VijeoResult<()> {
    let vars = label_db(cfb, target, rows.iter().any(|row| row.texts.values().any(|s| s.contains("<var:"))))?;
    let db = vars.as_ref();
    let invalid: HashMap<_, _> = rows
        .iter()
        .filter_map(|row| {
            let error = row.texts.iter().find_map(|(language, text)| {
                let (_, message) = check_label(text, db).err()?;
                // import_translations skips missing cells and leaves identical values alone.
                if let Ok(index) = lang.find_language(language) {
                    let current = lang.text_for_language(index, row.string_id)?;
                    if current == text {
                        return None;
                    }
                }
                Some((language, message))
            })?;
            Some((row.string_id, error))
        })
        .collect();
    if invalid.is_empty() {
        return Ok(());
    }
    if let Some((_, rm)) = load_resource_manager(cfb, target)? {
        for lib in &rm.text_libraries {
            for row in lib.rows.iter().chain(&lib.states) {
                if let Some(RawRmWidget::Label(LabelText::StringId(id))) = row.get(COL_LABEL) {
                    if let Some((language, error)) = invalid.get(id) {
                        return Err(VijeoError::invalid(
                            "rows",
                            format!("Resource '{}' string {id} ({language}): {error}", lib.name.value),
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(value: &str) -> TextStateInput {
        TextStateInput { text: value.into(), value: None, localized_texts: BTreeMap::new(), font: None }
    }

    #[test]
    fn dynamic_label_checks_scope_and_syntax() {
        for ok in [
            "10 < 20 > 3 <URL:a> <test: text>",
            "<timestamp:yyyy-MM-dd 'at' HH:mm:ss> <url: AirPlus, Alarm>",
            "<var:Count> <var:Temperature,017.16> <var:Description,100>",
        ] {
            assert_eq!(check_label(ok, None), Ok(()), "{ok}");
        }
        for bad in [
            "<var:Count",
            "<timestamp:yyyy",
            "<url:AirPlus,Alarm> <url:",
            "<timestamp:yyyy 'de>",
            "<url:AirPlus,Other>",
            "<var:>",
            "<var:,1>",
            "<var:A,>",
            "<var:A,1.0.0>",
            "<var:A,0>",
            "<var:A,3.3>",
            "<var:A,18.1>",
            "<var:A,101>",
            "<var:A,-2>",
        ] {
            assert!(matches!(check_label(bad, None), Err((99021, _))), "{bad}");
        }
    }

    #[test]
    fn integer_values_survive_native_conversion() {
        for (s, n) in [
            ("-2147483648", i32::MIN),
            ("2147483647", i32::MAX),
            ("0012", 12),
            ("+1", 1),
            (" 3", 3),
            ("-0", 0),
            ("1e2", 100),
            ("2.50e1", 25),
        ] {
            assert_eq!(integer_trigger(s), Some(n), "{s}");
        }
        for s in [
            "",
            " ",
            ".",
            "High",
            "0x10",
            "4294967296",
            "2147483648",
            "-2147483649",
            "1.25",
            "1.00000000000000001",
            "1e-2",
            "1e2147483647",
            "1e-2147483648",
        ] {
            assert_eq!(integer_trigger(s), None, "{s}");
        }
        let states = [make_text_row(ROW_STATE, "DefaultFont", 1, Some("01")), make_text_row(ROW_STATE, "DefaultFont", 2, Some("1"))];
        assert!(matches!(check_values(&states, Some(DYNAMIC_TYPE_INTEGER)), Err((99026, _))));
        assert!(check_values(&states, Some(3)).is_ok());
    }

    #[test]
    fn timestamp_tokens_separators_and_quoted_literals() {
        for body in ["yyyy-MM-dd HH:mm:ss", "dd 'de' MMMM 'del' yyyy", "HH:mm:ss 'UTC'", "hh:mm a", "'Can''t' MM/dd/yy", "'MMMMM'"] {
            assert_eq!(check_timestamp(body), Ok(()), "{body}");
        }
        for body in ["yyyyy", "MMMMM", "hhh", "sss", "yyyy_MM_dd", "dd de MM", "HH:mm:ssZ", "HH:mm:ss.fff"] {
            assert!(matches!(check_timestamp(body), Err((99023, _))), "{body}");
        }
    }

    #[test]
    fn resource_columns_depend_on_object_support() {
        for speed in 0..=2 {
            assert!(Kind::Image.check_input(OBJECT_SUPPORT_LIST, Some(speed), None, true).is_ok());
            assert!(Kind::Color.check_input(OBJECT_SUPPORT_LAMP, Some(speed), Some(1), false).is_ok());
        }
        for speed in [3, 4, 255] {
            assert!(Kind::Image.check_input(OBJECT_SUPPORT_LIST, Some(speed), None, false).is_err());
            assert!(Kind::Color.check_input(OBJECT_SUPPORT_LIST, Some(speed), None, false).is_err());
        }
        let combined = OBJECT_SUPPORT_COLOR_ANIMATION | OBJECT_SUPPORT_LIST;
        for pattern in 0..=9 {
            assert!(Kind::Color.check_input(combined, Some(2), Some(pattern), false).is_ok());
        }
        assert!(Kind::Color.check_input(combined, None, Some(10), false).is_err());
        assert!(Kind::Color.check_input(OBJECT_SUPPORT_LIST, None, Some(1), false).is_err());
        assert!(Kind::Color.check_input(OBJECT_SUPPORT_SWITCH, Some(1), None, false).is_err());
        assert!(Kind::Image.check_input(OBJECT_SUPPORT_SELECTOR, Some(1), None, false).is_err());
        assert!(Kind::Text.check_input(OBJECT_SUPPORT_LAMP, None, None, true).is_err());
    }

    #[test]
    fn failed_visual_edits_leave_resource_and_bitmap_streams_intact() {
        let seed = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/seed_project.vdz"));
        let mut c = swx::open_vdz(seed).unwrap();
        let color = |blink| ColorStateInput {
            foreground_color: 0,
            background_color: 0,
            frame_color: None,
            color_3d: None,
            blink: Some(blink),
            pattern: None,
        };
        let image = |blink| ImageStateInput { image: ImageSource::Empty, blink: Some(blink), value: None };
        add_color_resource(&mut c, 0, "Colors", &[color(2)]).unwrap();
        add_image_resource(&mut c, 0, "Images", &[image(1)], None).unwrap();
        let before = swx::all_streams(&mut c);
        let bad_color = ColorResourceEdit { new_name: Some("Renamed".into()), state_ops: vec![ColorResourceStateOp::SetDefault(color(3))] };
        assert!(edit_color_resource(&mut c, 0, "Colors", &bad_color).is_err());
        let bad_image =
            ImageResourceEdit { state_ops: vec![ImageResourceStateOp::Set { index: 0, state: image(4) }], ..Default::default() };
        assert!(edit_image_resource(&mut c, 0, "Images", &bad_image).is_err());
        assert_eq!(before, swx::all_streams(&mut c));
    }

    #[test]
    fn state_limits_follow_dialog_support_bits() {
        for (kind, flags, min, max) in [
            (Kind::Color, 0x80, 0, 32),
            (Kind::Text, 2, 2, 32),
            (Kind::Text, 4, 2, 32),
            (Kind::Image, 1, 0, 33),
            (Kind::Text, 1, 2, 33),
            (Kind::Text, 9, 2, 255),
            (Kind::Text, 8, 1, 255),
            (Kind::Image, 8, 1, 255),
            (Kind::Color, 0x88, 1, 255),
        ] {
            assert!(kind.check_count(flags, min).is_ok());
            if min > 0 {
                assert!(kind.check_count(flags, min - 1).is_err());
            }
            assert!(kind.check_count(flags, max).is_ok());
            assert!(kind.check_count(flags, max + 1).is_err());
        }
        assert_eq!(Kind::Text.limit(Some("Model_Tablets")), 10);
        assert_eq!(Kind::Text.limit(Some("Model_iOS")), 10);
        assert_eq!(Kind::Image.limit(Some("Model_iOS")), 256);
        assert_eq!(Kind::Text.limit(None), 256);
    }

    #[test]
    fn resource_names_share_a_namespace_and_triggers_exclude_the_invalid_row() {
        let seed = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/seed_project.vdz"));
        let mut c = swx::open_vdz(seed).unwrap();
        let mut duplicate = text("Duplicate");
        duplicate.value = Some("0".into());
        for name in ["Pump_1", "3Pump", "Pump 1", "Pump-1", "DefaultFont", &"A".repeat(33)] {
            assert!(add_text_resource(&mut c, 0, name, &[text("A")], None).is_err());
        }
        assert!(add_text_resource(&mut c, 0, "Test", &[], None).is_err());
        let good = add_text_resource(&mut c, 0, "Prueba1", &[text("first"), text("next")], None).unwrap();
        let color: ColorStateInput = serde_json::from_value(serde_json::json!({"foreground_color":0,"background_color":0})).unwrap();
        assert!(add_color_resource(&mut c, 0, "Prueba1", &[color]).is_err());
        let unchanged = |c: &mut Cfb| (load_lang_table(c, 0).unwrap().unwrap().1.b, load_resource_manager(c, 0).unwrap().unwrap().1);
        let original = unchanged(&mut c);
        assert!(add_text_resource(&mut c, 0, "Bad", &[text("First"), duplicate.clone()], None).is_err());
        for edit in [
            TextResourceEdit { new_name: Some("DefaultFont".into()), ..Default::default() },
            TextResourceEdit { state_ops: vec![TextResourceStateOp::Set { index: 1, state: duplicate }], ..Default::default() },
            TextResourceEdit {
                state_ops: vec![TextResourceStateOp::Remove { index: 1 }, TextResourceStateOp::Remove { index: 0 }],
                ..Default::default()
            },
            TextResourceEdit { state_ops: vec![TextResourceStateOp::SetDefault(text(&"X".repeat(256)))], ..Default::default() },
        ] {
            assert!(edit_text_resource(&mut c, 0, "Prueba1", &edit).is_err());
        }
        assert_eq!(unchanged(&mut c), original);
        let row =
            |id| crate::langdb::TranslationImportRow { string_id: id, texts: BTreeMap::from([("Language1".into(), "X".repeat(256))]) };
        let table = load_lang_table(&mut c, 0).unwrap().unwrap().1;
        assert!(check_resource_translations(&mut c, 0, &table, &[row(good.states[0].label_id.unwrap())]).is_err());
        assert!(check_resource_translations(&mut c, 0, &table, &[row(900000)]).is_ok());
    }

    #[test]
    fn resource_limits_also_apply_to_loaded_streams() {
        let mut rm = RawResourceManager::empty_default();
        let a = make_text_row(ROW_STATE, "DefaultFont", 1, Some("7"));
        let b = make_text_row(ROW_STATE, "DefaultFont", 2, Some("7"));
        rm.text_libraries.push(RawTextLibrary {
            version: 5,
            name: RawBstr::new("DefaultFont"),
            object_support: OBJECT_SUPPORT_LIST,
            dynamic_type: DYNAMIC_TYPE_INTEGER,
            rows: Vec::new(),
            states: vec![a, b],
            legacy_v4_blobs: Vec::new(),
        });
        rm.image_libraries.push(RawImageLibrary {
            version: 5,
            name: RawBstr::new("Bad_name"),
            object_support: OBJECT_SUPPORT_LIST,
            dynamic_type: DYNAMIC_TYPE_INTEGER,
            use_transparent: 0,
            transparent_color: 0,
            rows: Vec::new(),
            states: Vec::new(),
        });
        let mut codes = Vec::new();
        rm.check_editor(None, None, None, |code, _, _| codes.push(code));
        codes.sort();
        assert_eq!(codes, [99017, 99017, 99018, 99019]);
        assert!(check_label(&format!("{}\u{1f600}", "a".repeat(253)), None).is_ok());
        assert!(check_label(&format!("{}\u{1f600}", "a".repeat(254)), None).is_err());
    }
}
