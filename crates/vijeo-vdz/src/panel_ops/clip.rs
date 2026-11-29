//! Operaciones online / portapapeles sobre [Clip] (panel_objects, panel_edit, panel_insert).

use std::collections::BTreeMap;

use vijeo_core::{AnimationSpec, NewObject, PanelEditOp, PanelInsertItem, PanelObject, SmartProperty, VijeoError, VijeoResult};

use crate::objects::{Clip, Node};
use crate::widgets::action::{Action, Op};
use crate::widgets::build::{self, PanelLookup};
use crate::widgets::smartobj::{self, PropInput};
use crate::widgets::switch::Switch;

/// Cola leída, entradas de `set_props` y variables que usan.
type PropertyInputs = (smartobj::Tail, Vec<(String, PropInput)>, Vec<String>);

/// Entradas de `set_props` para las propiedades pedidas, según el tipo de cada una en el smart object `n`, y
/// las variables que usan (para comprobar que existen).
fn property_inputs(n: &Node, props: &BTreeMap<String, String>) -> Result<PropertyInputs, String> {
    let t = match smartobj::read(n) {
        None => return Err(format!("«{}» no es un smart object: no tiene propiedades", n.name())),
        Some(r) => r.map_err(|e| format!("no se entendieron las propiedades de «{}»: {e}", n.name()))?,
    };
    let (mut inputs, mut vars) = (Vec::new(), Vec::new());
    for (name, value) in props {
        let ids: Vec<&str> = t.props.iter().map(|p| p.id.as_str()).collect();
        let p = t.props.iter().find(|p| p.id.eq_ignore_ascii_case(name)).ok_or_else(|| format!("«{}» no tiene la propiedad «{name}» (tiene: {})", n.name(), ids.join(", ")))?;
        let input = match &p.value {
            smartobj::PropValue::Tag { .. } => {
                let v = value.trim();
                if !v.is_empty() {
                    vars.push(v.to_owned());
                }
                PropInput::Variable(v.to_owned())
            }
            smartobj::PropValue::Color(_) => PropInput::Color(value.clone()),
            _ => PropInput::Combo(value.clone()),
        };
        inputs.push((p.id.clone(), input));
    }
    Ok((t, inputs, vars))
}

/// Cambia las propiedades `props` del smart object `n`. Devuelve una línea por cambio.
pub fn set_properties(n: &mut Node, props: &BTreeMap<String, String>) -> Result<Vec<String>, String> {
    if props.is_empty() {
        return Err("no hay ninguna propiedad".into());
    }
    let (mut t, inputs, _) = property_inputs(n, props)?;
    let done = smartobj::set_props(&mut t, &inputs)?;
    smartobj::write(n, &t)?;
    Ok(done)
}

/// El único smart object de nivel superior de una pieza (al que van las `properties` de panel_insert).
fn smart_target(nodes: &[Node]) -> Result<usize, String> {
    let idx: Vec<usize> = nodes.iter().enumerate().filter(|(_, n)| n.kind() == "SmartObject").map(|(i, _)| i).collect();
    match idx.len() {
        1 => Ok(idx[0]),
        0 => Err("la pieza no es un smart object: `properties` no vale".into()),
        n => Err(format!("la pieza tiene {n} smart objects: `properties` sólo vale con uno")),
    }
}

/// Variables de las `properties` de un elemento de panel_insert sobre los objetos de su pieza.
pub fn insert_property_variables(nodes: &[Node], props: &BTreeMap<String, String>) -> Result<Vec<String>, String> {
    if props.is_empty() {
        return Ok(Vec::new());
    }
    let i = smart_target(nodes)?;
    Ok(property_inputs(&nodes[i], props)?.2)
}

/// Variables de las operaciones `set_properties` de panel_edit, sobre el panel ya copiado.
pub fn edit_property_variables(clip: &Clip, ops: &[PanelEditOp]) -> VijeoResult<Vec<String>> {
    let mut v = Vec::new();
    for (i, op) in ops.iter().enumerate() {
        if let PanelEditOp::SetProperties { object, properties } = op {
            // Un objeto que aún no existe (lo crea o renombra una operación anterior) se comprueba en `apply`.
            let Ok(p) = clip.resolve(object) else { continue };
            v.extend(property_inputs(clip.node(&p), properties).map_err(|e| bad(&format!("operations[{i}]"), e))?.2);
        }
    }
    Ok(v)
}

/// ¿Alguna operación cambia propiedades de smart objects?
pub fn has_property_edits(ops: &[PanelEditOp]) -> bool {
    ops.iter().any(|op| matches!(op, PanelEditOp::SetProperties { .. }))
}

/// Máximo de textos por objeto en panel_objects (las imágenes y los smart objects tienen muchos).
const MAX_STRINGS: usize = 40;

/// Textos y variables de las cadenas de un objeto. Las referencias a variables vienen en varias formas
/// (`TagDB.X`, `X`, `${F,…}$.{T,…}`): de `TagDB.X` sale el nombre y las demás se omiten.
fn classify(strings: Vec<String>) -> (Vec<String>, Vec<String>) {
    let mut vars: Vec<String> = Vec::new();
    for s in &strings {
        if let Some(v) = s.strip_prefix("TagDB.") {
            if !vars.iter().any(|x| x == v) {
                vars.push(v.to_owned());
            }
        }
    }
    let mut texts: Vec<String> = Vec::new();
    for s in strings {
        let internal = s.starts_with("TagDB.") || s.contains("{T,") || s.contains("{F,") || vars.contains(&s);
        if !internal && !s.trim().is_empty() && !texts.contains(&s) {
            texts.push(s);
        }
    }
    texts.truncate(MAX_STRINGS);
    (texts, vars)
}

/// Propiedades de un smart object para panel_objects.
fn smart_properties(t: &smartobj::Tail) -> Vec<SmartProperty> {
    smartobj::describe(t)
        .into_iter()
        .map(|(name, kind, label, value, options)| SmartProperty { label: label.filter(|l| *l != name), name, kind, value, options })
        .collect()
}

fn to_object(n: &Node, prefix: &str) -> PanelObject {
    let path = if prefix.is_empty() { n.name() } else { format!("{prefix}/{}", n.name()) };
    let r = n.rect();
    // En los smart objects, las cadenas de la cola son el código Java de la pieza: se muestran sus propiedades.
    let (strings, variables, smart_object, properties) = match smartobj::read(n) {
        Some(Ok(t)) => {
            let vars = t.props.iter().filter_map(|p| p.variable()).collect();
            (Vec::new(), vars, smartobj::item_id(n), smart_properties(&t))
        }
        Some(Err(e)) => {
            tracing::warn!(object = %path, "propiedades del smart object no leídas: {e}");
            (Vec::new(), Vec::new(), smartobj::item_id(n), Vec::new())
        }
        None => {
            let (s, v) = classify(n.strings());
            (s, v, None, Vec::new())
        }
    };
    PanelObject {
        smart_object,
        properties,
        children: n.children().iter().map(|(_, c)| to_object(c, &path)).collect(),
        path,
        name: n.name(),
        kind: n.kind(),
        left: r[0],
        top: r[1],
        width: r[2] - r[0] + 1,
        height: r[3] - r[1] + 1,
        strings,
        variables,
    }
}

pub fn to_objects(clip: &Clip) -> Vec<PanelObject> {
    clip.objects.iter().map(|n| to_object(n, "")).collect()
}

pub fn count(objs: &[PanelObject]) -> usize {
    objs.iter().map(|o| 1 + count(&o.children)).sum()
}

fn bad(field: &str, reason: impl Into<String>) -> VijeoError {
    VijeoError::invalid(field, reason)
}

fn resolve(clip: &Clip, object: &str) -> VijeoResult<Vec<usize>> {
    clip.resolve(object).map_err(|e| bad("object", e))
}

/// Aplica `ops` en orden. Devuelve qué hizo cada una.
pub fn apply(clip: &mut Clip, ops: &[PanelEditOp], panels: PanelLookup) -> VijeoResult<Vec<String>> {
    let mut changes = Vec::new();
    for (i, op) in ops.iter().enumerate() {
        let field = format!("operations[{i}]");
        let err = |e: String| bad(&field, e);
        let done = match op {
            PanelEditOp::Rename { object, new_name } => {
                let p = resolve(clip, object)?;
                let new_name = new_name.trim();
                if clip.walk().iter().any(|(q, path)| *q != p && path.rsplit('/').next() == Some(new_name)) {
                    return Err(err(format!("ya hay otro objeto «{new_name}» en el panel")));
                }
                let old = clip.node(&p).name();
                clip.node_mut(&p).rename(new_name).map_err(err)?;
                format!("«{old}» → «{new_name}»")
            }
            PanelEditOp::Move { object, dx, dy } => {
                let p = resolve(clip, object)?;
                clip.node_mut(&p).shift(*dx, *dy).map_err(err)?;
                clip.refit_ancestors(&p).map_err(err)?;
                format!("«{object}» desplazado ({dx}, {dy})")
            }
            PanelEditOp::MoveTo { object, x, y } => {
                let p = resolve(clip, object)?;
                let r = clip.node(&p).rect();
                clip.node_mut(&p).shift(x - r[0], y - r[1]).map_err(err)?;
                clip.refit_ancestors(&p).map_err(err)?;
                format!("«{object}» llevado a ({x}, {y})")
            }
            PanelEditOp::Resize { object, width, height } => {
                let p = resolve(clip, object)?;
                if clip.node(&p).is_group() {
                    return Err(err(format!("«{object}» es un grupo: cambia el tamaño de sus objetos")));
                }
                if *width < 1 || *height < 1 {
                    return Err(err("el ancho y el alto tienen que ser al menos 1".into()));
                }
                let r = clip.node(&p).rect();
                clip.node_mut(&p).resize([r[0], r[1], r[0] + width - 1, r[1] + height - 1]).map_err(err)?;
                clip.refit_ancestors(&p).map_err(err)?;
                format!("«{object}» ahora mide {width} × {height}")
            }
            PanelEditOp::SetText { object, old, new } => {
                let p = resolve(clip, object)?;
                let n = clip.node_mut(&p).set_text(old, new).map_err(err)?;
                if n == 0 {
                    let (texts, _) = classify(clip.node(&p).strings());
                    return Err(err(format!("«{object}» no tiene el texto «{old}» (tiene: {texts:?})")));
                }
                format!("«{object}»: texto «{old}» → «{new}»")
            }
            PanelEditOp::Replace { object, old, new } => {
                let n = match object {
                    Some(o) => {
                        let p = resolve(clip, o)?;
                        clip.node_mut(&p).replace_all(old, new).map_err(err)?
                    }
                    None => {
                        let mut n = 0;
                        for o in &mut clip.objects {
                            n += o.replace_all(old, new).map_err(err)?;
                        }
                        n
                    }
                };
                if n == 0 {
                    return Err(err(format!("«{old}» no aparece en {}", object.as_deref().map(|o| format!("«{o}»")).unwrap_or("el panel".into()))));
                }
                format!("«{old}» → «{new}» en {n} cadena(s) de {}", object.as_deref().unwrap_or("el panel"))
            }
            PanelEditOp::Delete { object } => {
                let p = resolve(clip, object)?;
                clip.remove(&p).map_err(err)?;
                format!("«{object}» borrado")
            }
            PanelEditOp::Animate { object, animations } => {
                if animations.is_empty() {
                    return Err(err("no hay ninguna animación".into()));
                }
                let p = resolve(clip, object)?;
                let done = build::animate(clip.node_mut(&p), animations).map_err(err)?;
                format!("«{object}»: {}", done.join(", "))
            }
            PanelEditOp::RemoveAnimations { object, kinds } => {
                let p = resolve(clip, object)?;
                let n = build::remove_animations(clip.node_mut(&p), kinds).map_err(err)?;
                if n == 0 {
                    return Err(err(format!("«{object}» no tiene esas animaciones")));
                }
                format!("«{object}»: {n} animación(es) quitada(s)")
            }
            PanelEditOp::SetActions { object, on_touch, on_release, while_pressed } => {
                let p = resolve(clip, object)?;
                if on_touch.is_none() && on_release.is_none() && while_pressed.is_none() {
                    return Err(err("indica `on_touch`, `on_release` o `while_pressed`".into()));
                }
                build::set_actions(clip.node_mut(&p), on_touch.as_deref(), on_release.as_deref(), while_pressed.as_deref(), panels).map_err(err)?;
                format!("«{object}»: acciones cambiadas")
            }
            PanelEditOp::SetColors { object, fill, line, text, on, off } => {
                let p = resolve(clip, object)?;
                let c = build::ColorChange { fill: fill.as_deref(), line: line.as_deref(), text: text.as_deref(), on: on.as_deref(), off: off.as_deref() };
                build::set_colors(clip.node_mut(&p), &c).map_err(err)?;
                format!("«{object}»: colores cambiados")
            }
            PanelEditOp::SetProperties { object, properties } => {
                let p = resolve(clip, object)?;
                let done = set_properties(clip.node_mut(&p), properties).map_err(err)?;
                format!("«{object}»: {}", done.join(", "))
            }
            PanelEditOp::RemapPanelIds { mapping } => {
                if mapping.is_empty() {
                    return Err(err("mapping está vacío".into()));
                }
                let mut total_actions = 0;
                let mut total_switches = 0;
                for n in &mut clip.objects {
                    let (a, s) = remap_panel_ids_in_node(n, mapping).map_err(err)?;
                    total_actions += a;
                    total_switches += s;
                }
                format!("remap_panel_ids: {total_actions} acción(es) en {total_switches} botón(es)")
            }
            PanelEditOp::SetMasterPanel { .. } => {
                return Err(err("set_master_panel sólo está soportado en modo offline (.vdz)".into()));
            }
        };
        changes.push(done);
    }
    clip.reanchor();
    Ok(changes)
}

/// Prepara un objeto que se va a insertar: lo lleva a (`x`, `y`), le pone el nombre y aplica las
/// sustituciones y las animaciones. `nodes` son los objetos de nivel superior de la fuente.
pub fn prepare_insert(mut nodes: Vec<Node>, tags: Vec<u8>, item: &PanelInsertItem, field: &str) -> VijeoResult<Clip> {
    let err = |e: String| bad(field, e);
    if nodes.is_empty() {
        return Err(err("la fuente no tiene objetos".into()));
    }
    let left = nodes.iter().map(|n| n.rect()[0]).min().unwrap();
    let top = nodes.iter().map(|n| n.rect()[1]).min().unwrap();
    for n in &mut nodes {
        n.shift(item.x - left, item.y - top).map_err(err)?;
    }
    if let Some(name) = item.name.as_deref() {
        if nodes.len() != 1 {
            return Err(err(format!("la pieza tiene {} objetos: `name` sólo vale con uno", nodes.len())));
        }
        nodes[0].rename(name.trim()).map_err(err)?;
    }
    for r in &item.replace {
        let mut n = 0;
        for node in &mut nodes {
            n += node.replace_all(&r.old, &r.new).map_err(err)?;
        }
        if n == 0 {
            return Err(err(format!("«{}» no aparece en el objeto", r.old)));
        }
    }
    if !item.properties.is_empty() {
        let i = smart_target(&nodes).map_err(err)?;
        set_properties(&mut nodes[i], &item.properties).map_err(err)?;
    }
    animate_insert(&mut nodes, item, item.visibility.as_deref(), field)?;
    let mut clip = Clip { anchor: (item.x, item.y), objects: nodes, tags };
    clip.reanchor();
    Ok(clip)
}

/// Animaciones de un objeto insertado (`visibility` incluida, salvo en los botones nuevos, que la llevan dentro).
pub(super) fn animate_insert(nodes: &mut [Node], item: &PanelInsertItem, visibility: Option<&str>, field: &str) -> VijeoResult<()> {
    let mut specs = item.animations.clone();
    if let Some(v) = visibility {
        specs.insert(0, AnimationSpec::Visibility { variable: v.to_owned(), invert: false });
    }
    if specs.is_empty() {
        return Ok(());
    }
    if nodes.len() != 1 || nodes[0].is_group() {
        return Err(bad(field, "las animaciones (y `visibility`) sólo valen para un objeto suelto, no para grupos ni piezas de varios objetos"));
    }
    build::animate(&mut nodes[0], &specs).map_err(|e| bad(field, e))?;
    Ok(())
}

/// Nombre base de los objetos nuevos de cada tipo (Vijeo usa el tipo y un número: `Switch01`).
fn base_name(o: &NewObject) -> &'static str {
    match o {
        NewObject::Switch { .. } => "Switch",
        NewObject::Lamp { .. } => "Lamp",
        NewObject::NumericDisplay { .. } => "NumericDisplay",
        NewObject::StringDisplay { .. } => "StringDisplay",
        NewObject::Text { .. } => "Text",
        NewObject::Rectangle { .. } => "Rectangle",
        NewObject::Ellipse { .. } => "Ellipse",
        NewObject::Line { .. } => "Line",
        NewObject::BarGraph { .. } => "BarGraph",
        NewObject::Meter { .. } => "Meter",
        NewObject::Arc { .. } => "Arc",
        NewObject::Polyline { .. } => "Polyline",
        NewObject::Polygon { .. } => "Polygon",
        NewObject::TrendGraph { .. } => "TrendGraph",
        NewObject::AlarmSummary { .. } => "AlarmSummary",
    }
}

/// Primer `<base>NN` que no está en `taken` (y lo añade).
pub fn free_name(base: &str, taken: &mut Vec<String>) -> String {
    let name = (1..).map(|i| format!("{base}{i:02}")).find(|n| !taken.iter().any(|t| t.eq_ignore_ascii_case(n))).unwrap();
    taken.push(name.clone());
    name
}

/// Objeto nuevo de `item.create`. `taken`: nombres que ya hay en el panel (para elegir uno libre).
pub fn create_insert(item: &PanelInsertItem, field: &str, panels: PanelLookup, taken: &mut Vec<String>) -> VijeoResult<Clip> {
    let o = item.create.as_ref().ok_or_else(|| bad(field, "falta `create`"))?;
    if !item.replace.is_empty() {
        return Err(bad(field, "`replace` no vale con `create`: indica directamente los textos y variables"));
    }
    let name = match item.name.as_deref().map(str::trim) {
        Some(n) if !n.is_empty() => {
            taken.push(n.to_owned());
            n.to_owned()
        }
        _ => free_name(base_name(o), taken),
    };
    let is_switch = matches!(o, NewObject::Switch { .. });
    let in_class = if is_switch { item.visibility.as_deref() } else { None };
    let node = build::new_object(o, &name, item.x, item.y, item.width, item.height, in_class, panels).map_err(|e| bad(field, e))?;
    let mut nodes = vec![node];
    animate_insert(&mut nodes, item, if is_switch { None } else { item.visibility.as_deref() }, field)?;
    let mut clip = Clip { anchor: (item.x, item.y), objects: nodes, tags: crate::objects::EMPTY_TAGS.to_vec() };
    clip.reanchor();
    Ok(clip)
}

/// Variables que usa un elemento de panel_insert (para comprobar que existen).
pub fn insert_variables(item: &PanelInsertItem) -> Vec<String> {
    let mut v: Vec<String> = item.create.as_ref().map(build::object_variables).unwrap_or_default().into_iter().map(|s| s.trim().to_owned()).collect();
    v.extend(item.visibility.iter().map(|s| s.trim().to_owned()));
    v.extend(item.animations.iter().map(|a| build::animation_variables(a).trim().to_owned()));
    v
}

fn remap_panel_id_str(target: &mut String, mapping: &BTreeMap<u32, u32>) -> bool {
    let trimmed = target.trim();
    let (has_p, digits) = if let Some(rest) = trimmed.strip_prefix('P').or_else(|| trimmed.strip_prefix('p')) {
        (true, rest)
    } else {
        (false, trimmed)
    };
    let Ok(id) = digits.parse::<u32>() else { return false };
    let Some(&new_id) = mapping.get(&id) else { return false };
    if new_id == id {
        return false;
    }
    *target = if has_p { format!("P{new_id}") } else { new_id.to_string() };
    true
}

fn remap_actions_panel_ids(actions: &mut [Action], mapping: &BTreeMap<u32, u32>) -> usize {
    let mut count = 0;
    for a in actions {
        match &mut a.op {
            Op::ChangePanel(t) | Op::PopupOpen { target: t, .. } | Op::PopupOpenCentered(t) | Op::PopupClose(t) => {
                if remap_panel_id_str(t, mapping) {
                    count += 1;
                }
            }
            Op::Decision { if_true, if_false, .. } => {
                count += remap_actions_panel_ids(if_true, mapping);
                count += remap_actions_panel_ids(if_false, mapping);
            }
            _ => {}
        }
    }
    count
}

pub(super) fn remap_panel_ids_in_node(node: &mut Node, mapping: &BTreeMap<u32, u32>) -> Result<(usize, usize), String> {
    let mut actions_hit = 0;
    let mut switches_hit = 0;
    if node.kind() == "Switch" {
        if let Ok(mut sw) = Switch::parse(node.class_data()) {
            let mut n = 0;
            n += remap_actions_panel_ids(&mut sw.on_touch, mapping);
            n += remap_actions_panel_ids(&mut sw.on_release, mapping);
            n += remap_actions_panel_ids(&mut sw.while_pressed, mapping);
            if n > 0 {
                node.set_class_data(&sw.to_bytes())?;
                actions_hit += n;
                switches_hit += 1;
            }
        }
    }
    if let Node::Group { children, .. } = node {
        for (_, child) in children {
            let (a, s) = remap_panel_ids_in_node(child, mapping)?;
            actions_hit += a;
            switches_hit += s;
        }
    }
    Ok((actions_hit, switches_hit))
}

/// Variables que usan las operaciones de panel_edit.
pub fn edit_variables(ops: &[PanelEditOp]) -> Vec<String> {
    let mut v = Vec::new();
    for op in ops {
        match op {
            PanelEditOp::Animate { animations, .. } => v.extend(animations.iter().map(|a| build::animation_variables(a).trim().to_owned())),
            PanelEditOp::SetActions { on_touch, on_release, while_pressed, .. } => {
                for a in [on_touch, on_release, while_pressed].into_iter().flatten().flatten() {
                    v.extend(build::action_variables(a).into_iter().map(|s| s.trim().to_owned()));
                }
            }
            _ => {}
        }
    }
    v
}

/// (ruta, rectángulo) de todos los objetos, para comparar lo pegado con lo que se quería.
pub fn summary(nodes: &[Node]) -> Vec<(String, [i32; 4])> {
    fn go(n: &Node, prefix: &str, out: &mut Vec<(String, [i32; 4])>) {
        let path = if prefix.is_empty() { n.name() } else { format!("{prefix}/{}", n.name()) };
        out.push((path.clone(), n.rect()));
        for (_, c) in n.children() {
            go(c, &path, out);
        }
    }
    let mut out = Vec::new();
    for n in nodes {
        go(n, "", &mut out);
    }
    out
}

/// Copia de `clip` desplazada (`dx`, `dy`), con el ancla recalculada.
pub fn shifted(clip: &Clip, dx: i32, dy: i32) -> VijeoResult<Clip> {
    let mut c = clip.clone();
    for n in &mut c.objects {
        n.shift(dx, dy).map_err(VijeoError::Internal)?;
    }
    c.reanchor();
    Ok(c)
}

/// Devuelve a su sitio los objetos pegados (los `want.len()` siguientes a los `before` primeros) que Vijeo
/// dejó desplazados. `true` si movió alguno.
pub fn realign(clip: &mut Clip, before: usize, want: &[Node]) -> VijeoResult<bool> {
    if clip.objects.len() != before + want.len() {
        return Ok(false);
    }
    let mut moved = false;
    for (got, w) in clip.objects[before..].iter_mut().zip(want) {
        let (g, w) = (got.rect(), w.rect());
        if (g[0], g[1]) != (w[0], w[1]) {
            got.shift(w[0] - g[0], w[1] - g[1]).map_err(VijeoError::Internal)?;
            moved = true;
        }
    }
    clip.reanchor();
    Ok(moved)
}

/// Diferencias entre lo que se quería pegar y lo que quedó en el panel.
pub fn differences(want: &[Node], got: &[Node]) -> Vec<String> {
    let (w, g) = (summary(want), summary(got));
    if w == g {
        return Vec::new();
    }
    if w.len() != g.len() {
        return vec![format!("se pegaron {} objetos y en el panel hay {} donde se esperaban", w.len(), g.len())];
    }
    w.iter()
        .zip(&g)
        .filter(|(a, b)| a != b)
        .take(20)
        .map(|((pa, ra), (pb, rb))| {
            if pa != pb {
                format!("«{pa}» quedó como «{pb}» (Vijeo no admite nombres repetidos)")
            } else {
                format!("«{pa}» quedó en ({}, {}) en vez de ({}, {})", rb[0], rb[1], ra[0], ra[1])
            }
        })
        .collect()
}

