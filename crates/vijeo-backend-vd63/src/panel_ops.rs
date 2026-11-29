//! Operaciones de panel_objects, panel_edit y panel_insert sobre los objetos ya leídos ([`Clip`]),
//! sin Vijeo. El backend copia, corta y pega con la interfaz; aquí se decide qué pegar.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Cursor;
use std::path::Path;

use vijeo_core::{AnimationSpec, NewObject, PanelEditOp, PanelInsertItem, PanelObject, SmartProperty, VijeoError, VijeoResult};

use crate::langdb::LangTable;
use crate::objects::{strings_in, Clip, Node, ObjPath, PanelObjects};
use crate::screens::{self, ScreenFile};
use crate::tagdb::{prop, Prop, TagDb};
use crate::widgets::action::{Action, Op};
use crate::widgets::anim::{self, Animation};
use crate::widgets::bargraph::BarGraph;
use crate::widgets::build::{self, PanelLookup, RefKind};
use crate::widgets::display::{self, DataDisplay};
use crate::widgets::expr::Expr;
use crate::widgets::hmi::{ImageInfo, LabelStorage};
use crate::widgets::lamp::{self, Lamp, LampSource};
use crate::widgets::meter::Meter;
use crate::widgets::shapes;
use crate::widgets::smartobj::{self, PropInput, PropValue};
use crate::widgets::switch::{self, Switch};

type Cfb = cfb::CompoundFile<Cursor<Vec<u8>>>;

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
        let internal = s.starts_with("TagDB.") || s.contains("{T,") || s.contains("{F,") || vars.iter().any(|v| *v == s);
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
fn animate_insert(nodes: &mut [Node], item: &PanelInsertItem, visibility: Option<&str>, field: &str) -> VijeoResult<()> {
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

fn remap_panel_ids_in_node(node: &mut Node, mapping: &BTreeMap<u32, u32>) -> Result<(usize, usize), String> {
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

// ===============================================================================================================
// Edición e inserción offline sobre `.SwxCF` (`edit_panel_offline`, `insert_panel_offline`) sin Vijeo ni portapapeles
// ===============================================================================================================

/// Resultado de [`edit_panel_offline`] / [`edit_panel_offline_with_frame`].
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct OfflinePanelEditResult {
    pub screen: ScreenFile,
    /// `true` si se escribieron los cambios en el `.SwxCF` (`false` con `dry_run`).
    pub applied: bool,
    /// Descripción de cada operación aplicada, en orden.
    pub changes: Vec<String>,
    /// Objetos del panel tras los cambios (con `dry_run`, como quedarían).
    pub objects: Vec<PanelObject>,
    pub warnings: Vec<String>,
    pub notes: Vec<String>,
}

/// Resultado de [`insert_panel_offline`].
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct OfflinePanelInsertResult {
    pub screen: ScreenFile,
    /// `true` si se escribieron los cambios en el `.SwxCF` (`false` con `dry_run`).
    pub applied: bool,
    /// Descripción de cada inserción aplicada, en orden.
    pub changes: Vec<String>,
    /// Objetos del panel tras las inserciones (con `dry_run`, como quedarían).
    pub objects: Vec<PanelObject>,
    pub warnings: Vec<String>,
    pub notes: Vec<String>,
}

// ---------------------------------------------------------------------------------------------------------------
// StatusFlags: dependencias de variables `(1)<oid>` y recursos (`RL:…`, `LG:…`) del panel
// ---------------------------------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct StatusFlags {
    flags: u32,
    version: u16,
    deps: Vec<String>,
    tail: Vec<u8>,
}

impl StatusFlags {
    fn empty() -> Self {
        StatusFlags { flags: 0, version: 2, deps: Vec::new(), tail: vec![0, 0, 0, 0, 0] }
    }

    fn parse(b: &[u8]) -> Result<Self, String> {
        if b.len() < 8 {
            return Err("StatusFlags demasiado corto".into());
        }
        let flags = u32::from_le_bytes(b[0..4].try_into().unwrap());
        let version = u16::from_le_bytes(b[4..6].try_into().unwrap());
        let n = u16::from_le_bytes(b[6..8].try_into().unwrap()) as usize;
        let mut p = 8;
        let mut deps = Vec::with_capacity(n);
        for _ in 0..n {
            if p + 4 > b.len() {
                return Err("StatusFlags cortado leyendo dependencias".into());
            }
            let len = u32::from_le_bytes(b[p..p + 4].try_into().unwrap()) as usize;
            p += 4;
            if len < 2 || len % 2 != 0 || p + len > b.len() {
                return Err("StatusFlags: cadena de dependencia inválida".into());
            }
            let body = &b[p..p + len];
            if body[len - 2..] != [0, 0] {
                return Err("StatusFlags: dependencia sin terminador NUL".into());
            }
            let units: Vec<u16> = body[..len - 2].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            deps.push(String::from_utf16(&units).map_err(|_| "StatusFlags: UTF-16 inválido".to_owned())?);
            p += len;
        }
        Ok(StatusFlags { flags, version, deps, tail: b[p..].to_vec() })
    }

    fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(8 + self.deps.len() * 16 + self.tail.len());
        out.extend_from_slice(&self.flags.to_le_bytes());
        out.extend_from_slice(&self.version.to_le_bytes());
        out.extend_from_slice(&(self.deps.len() as u16).to_le_bytes());
        for s in &self.deps {
            let mut u: Vec<u8> = s.encode_utf16().flat_map(u16::to_le_bytes).collect();
            u.extend_from_slice(&[0, 0]);
            out.extend_from_slice(&(u.len() as u32).to_le_bytes());
            out.extend_from_slice(&u);
        }
        out.extend_from_slice(&self.tail);
        out
    }

    /// Reemplaza las entradas de variables `(1)<oid>` manteniendo el resto (`RL:…`, `LG:…`).
    fn update_var_deps(&mut self, var_ids: &[u32]) {
        let non_vars: Vec<String> = self.deps.iter().filter(|s| !s.starts_with("(1)")).cloned().collect();
        let mut next = Vec::with_capacity(var_ids.len() + non_vars.len());
        let mut seen = BTreeSet::new();
        for &id in var_ids {
            if seen.insert(id) {
                next.push(format!("(1){id}"));
            }
        }
        next.extend(non_vars);
        self.deps = next;
    }
}

/// Extrae todos los OIDs de variables (`{T,2:1.<id>,…}` y `{T,3:1.<id>.<m>,…}`) referenciados en el panel.
fn collect_panel_var_ids(panel: &PanelObjects) -> Vec<u32> {
    fn visit(n: &Node, out: &mut Vec<u32>, seen: &mut BTreeSet<u32>) {
        for s in strings_in(&n.own_bytes(), 0) {
            let mut rest = s.as_str();
            while let Some(i) = rest.find("{T,") {
                rest = &rest[i + 3..];
                let Some(end) = rest.find('}') else { break };
                let body = &rest[..end];
                rest = &rest[end..];
                if let Some((_, tail)) = body.split_once(":1.") {
                    if let Some((ids, _)) = tail.split_once(',') {
                        if let Some(id) = ids.split('.').next().and_then(|x| x.parse::<u32>().ok()) {
                            if id != 0 && seen.insert(id) {
                                out.push(id);
                            }
                        }
                    }
                }
            }
        }
        for (_, c) in n.children() {
            visit(c, out, seen);
        }
    }
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for (_, n) in &panel.objects {
        visit(n, &mut out, &mut seen);
    }
    out
}

// ---------------------------------------------------------------------------------------------------------------
// ObjectID y navegación sobre PanelObjects
// ---------------------------------------------------------------------------------------------------------------

fn node_object_id(n: &Node) -> u32 {
    let b = match n {
        Node::Leaf(v) => v,
        Node::Group { head, .. } => head,
    };
    b.get(17..21).map(|s| u32::from_le_bytes(s.try_into().unwrap())).unwrap_or(0)
}

fn set_node_object_id(n: &mut Node, id: u32) {
    let b = match n {
        Node::Leaf(v) => v,
        Node::Group { head, .. } => head,
    };
    if b.len() >= 21 {
        b[17..21].copy_from_slice(&id.to_le_bytes());
    }
}

fn max_object_id(panel: &PanelObjects) -> u32 {
    fn go(n: &Node, max_id: &mut u32) {
        *max_id = (*max_id).max(node_object_id(n));
        for (_, c) in n.children() {
            go(c, max_id);
        }
    }
    let mut max_id = 0;
    for (_, n) in &panel.objects {
        go(n, &mut max_id);
    }
    max_id
}

fn assign_object_ids(n: &mut Node, next_id: &mut u32) {
    set_node_object_id(n, *next_id);
    *next_id += 1;
    if let Node::Group { children, .. } = n {
        for (_, c) in children {
            assign_object_ids(c, next_id);
        }
    }
}

fn panel_walk(panel: &PanelObjects) -> Vec<(ObjPath, String)> {
    fn go(n: &Node, idx: ObjPath, prefix: &str, out: &mut Vec<(ObjPath, String)>) {
        let path = if prefix.is_empty() { n.name() } else { format!("{prefix}/{}", n.name()) };
        out.push((idx.clone(), path.clone()));
        for (i, (_, c)) in n.children().iter().enumerate() {
            let mut ci = idx.clone();
            ci.push(i);
            go(c, ci, &path, out);
        }
    }
    let mut out = Vec::new();
    for (i, (_, n)) in panel.objects.iter().enumerate() {
        go(n, vec![i], "", &mut out);
    }
    out
}

fn panel_resolve(panel: &PanelObjects, want: &str) -> Result<ObjPath, String> {
    let want = want.trim().trim_matches('/');
    let all = panel_walk(panel);
    let exact: Vec<&(ObjPath, String)> = all.iter().filter(|(_, p)| p == want).collect();
    if exact.len() == 1 {
        return Ok(exact[0].0.clone());
    }
    let by_name: Vec<&(ObjPath, String)> =
        if want.contains('/') { exact } else { all.iter().filter(|(_, p)| p.rsplit('/').next() == Some(want)).collect() };
    match by_name.len() {
        1 => Ok(by_name[0].0.clone()),
        0 => {
            let some: Vec<&str> = all.iter().take(40).map(|(_, p)| p.as_str()).collect();
            Err(format!("no hay ningún objeto «{want}» en el panel (hay: {})", some.join(", ")))
        }
        _ => {
            let paths: Vec<&str> = by_name.iter().map(|(_, p)| p.as_str()).collect();
            Err(format!("«{want}» se repite: indica la ruta ({})", paths.join(", ")))
        }
    }
}

fn panel_node<'a>(panel: &'a PanelObjects, path: &[usize]) -> &'a Node {
    let mut n = &panel.objects[path[0]].1;
    for &i in &path[1..] {
        n = &n.children()[i].1;
    }
    n
}

fn panel_node_mut<'a>(panel: &'a mut PanelObjects, path: &[usize]) -> &'a mut Node {
    let mut n = &mut panel.objects[path[0]].1;
    for &i in &path[1..] {
        n = match n {
            Node::Group { children, .. } => &mut children[i].1,
            Node::Leaf(_) => unreachable!("ruta a través de un objeto que no es un grupo"),
        };
    }
    n
}

fn panel_refit_ancestors(panel: &mut PanelObjects, path: &[usize]) -> Result<(), String> {
    for len in (1..path.len()).rev() {
        let n = panel_node_mut(panel, &path[..len]);
        if let Node::Group { children, .. } = n {
            let mut u = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
            for (_, c) in children.iter() {
                let r = c.rect();
                u = [u[0].min(r[0]), u[1].min(r[1]), u[2].max(r[2]), u[3].max(r[3])];
            }
            n.set_rect(u)?;
        }
    }
    Ok(())
}

fn panel_remove(panel: &mut PanelObjects, path: &[usize]) -> Result<Node, String> {
    if path.len() == 1 {
        return Ok(panel.objects.remove(path[0]).1);
    }
    let parent = panel_node_mut(panel, &path[..path.len() - 1]);
    let Node::Group { children, .. } = parent else { unreachable!() };
    if children.len() == 1 {
        return Err(format!("es el único objeto del grupo «{}»: borra el grupo", parent.name()));
    }
    let (_, n) = children.remove(*path.last().unwrap());
    let mut anc = path[..path.len() - 1].to_vec();
    anc.push(0);
    panel_refit_ancestors(panel, &anc)?;
    Ok(n)
}

// ---------------------------------------------------------------------------------------------------------------
// Resolución de OIDs en TagDb ({F,2:1.<fid>,…}.{T,2:1.<vid>,…} y {T,3:1.<vid>.<idx>,…})
// ---------------------------------------------------------------------------------------------------------------

/// Resuelve una variable de primer nivel, de sistema o miembro de estructura (`Inst.Miembro`) a
/// `(var_id, nombre_canónico, enlace_oid)`.
fn resolve_var_link(db: &TagDb, name: &str) -> Result<(u32, String, String), String> {
    let want = name.trim();
    if want.is_empty() {
        return Err("nombre de variable vacío".into());
    }
    let find_any = |q: &str| db.find_var(q).or_else(|| db.vars.iter().find(|v| v.name.eq_ignore_ascii_case(q)));
    if let Some(v) = find_any(want) {
        let parent = v.props.iter().find(|p| p.id == prop::PARENT).and_then(Prop::int).unwrap_or(0);
        let leaf = v.name.rsplit('.').next().unwrap_or(&v.name);
        let mut parts: Vec<String> = db.ancestors(parent).into_iter().map(|(fid, fnm)| format!("{{F,2:1.{fid},{fnm}}}")).collect();
        parts.push(format!("{{T,2:1.{},{leaf}}}", v.id));
        return Ok((v.id, v.name.clone(), parts.join(".")));
    }
    if let Some((inst, member)) = want.rsplit_once('.') {
        if let Some(v) = find_any(inst) {
            let code = v.props.iter().find(|p| p.id == prop::TYPE).and_then(Prop::int);
            if let Some(ty) = code.and_then(|c| db.data_type(c)) {
                if let Some((m_idx, m_name, _)) = ty.members.iter().find(|m| m.1.eq_ignore_ascii_case(member)) {
                    let parent = v.props.iter().find(|p| p.id == prop::PARENT).and_then(Prop::int).unwrap_or(0);
                    let leaf = v.name.rsplit('.').next().unwrap_or(&v.name);
                    let mut parts: Vec<String> = db.ancestors(parent).into_iter().map(|(fid, fnm)| format!("{{F,2:1.{fid},{fnm}}}")).collect();
                    parts.push(format!("{{T,2:1.{},{leaf}}}", v.id));
                    parts.push(format!("{{T,3:1.{}.{m_idx},{m_name}}}", v.id));
                    return Ok((v.id, format!("{}.{m_name}", v.name), parts.join(".")));
                }
            }
        }
    }
    Err(format!("la variable «{want}» no existe en TagDatabase del target"))
}

/// Reescribe cadenas `{F,2:2.0,…}.{T,2:2.0,…}` (o `{F/T,2:1.…}` tras un `replace`) en `raw` usando OIDs reales de `db`.
fn rewrite_raw_links(raw: &str, db: &TagDb) -> Result<String, String> {
    if raw.is_empty() || (!raw.contains("{F,") && !raw.contains("{T,")) {
        return Ok(raw.to_owned());
    }
    // Buscamos cada cadena consecutiva de tokens `{F|T,...}` separados por `.` y resolvemos su ruta de nombres contra TagDb.
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len() + 16);
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'{' && i + 5 < bytes.len() && (bytes[i + 1] == b'F' || bytes[i + 1] == b'T') && bytes[i + 2] == b',' {
            // Leer cadena completa de enlaces separados por `.` (sin cruzar placeholders `$`).
            let chain_start = i;
            let mut names = Vec::new();
            let mut has_placeholder_or_disk = false;
            let mut pos = i;
            let mut ok = true;
            loop {
                if pos >= bytes.len() || bytes[pos] != b'{' {
                    ok = false;
                    break;
                }
                let Some(rel_end) = raw[pos..].find('}') else {
                    ok = false;
                    break;
                };
                let token = &raw[pos + 1..pos + rel_end];
                if token.contains(":2.0,") || token.contains(":2.0.") || token.contains(":1.") {
                    has_placeholder_or_disk = true;
                }
                let Some((_, seg_name)) = token.rsplit_once(',') else {
                    ok = false;
                    break;
                };
                names.push(seg_name);
                pos += rel_end + 1;
                if pos < bytes.len() && bytes[pos] == b'.' && pos + 1 < bytes.len() && bytes[pos + 1] == b'{' {
                    pos += 1;
                } else {
                    break;
                }
            }
            if ok && has_placeholder_or_disk && !names.is_empty() {
                let full_path = names.join(".");
                let (_, _, resolved) = resolve_var_link(db, &full_path)?;
                out.push_str(&resolved);
                i = pos;
                continue;
            }
            // Si no es una cadena reconocible, copiar literal hasta el primer `}`.
            out.push('{');
            i = chain_start + 1;
            continue;
        }
        let ch = raw[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    Ok(out)
}

fn resolve_expr_oid(e: &mut Expr, db: &TagDb) -> Result<(), String> {
    if e.raw.is_empty() {
        return Ok(());
    }
    e.raw = rewrite_raw_links(&e.raw, db)?;
    Ok(())
}

fn resolve_anim_expr_oid(e: &mut anim::Expr, db: &TagDb) -> Result<(), String> {
    if e.raw.is_empty() {
        return Ok(());
    }
    e.raw = rewrite_raw_links(&e.raw, db)?;
    Ok(())
}

/// Reescribe identificadores de variables en el código fuente de un script (`Op::Script.source`) al formato
/// enlazado `{F,2:1.<fid>,…}.{T,2:1.<vid>,…}` que guarda Vijeo en disco.
fn resolve_script_source_oids(source: &str, db: &TagDb) -> String {
    let bytes = source.as_bytes();
    let mut out = String::with_capacity(source.len() + 32);
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        // Saltar literales de cadena `"..."` y `'...'`
        if b == b'"' || b == b'\'' {
            let q = b;
            let start = i;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                    continue;
                }
                if bytes[i] == q {
                    i += 1;
                    break;
                }
                i += 1;
            }
            out.push_str(&source[start..i]);
            continue;
        }
        // Saltar comentarios `//...` y `/*...*/`
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            let start = i;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            out.push_str(&source[start..i]);
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            let start = i;
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            if i + 1 < bytes.len() {
                i += 2;
            }
            out.push_str(&source[start..i]);
            continue;
        }
        // Si ya hay un enlace `{F,…}` / `{T,…}`, reescribirlo si fuera placeholder y avanzar.
        if b == b'{' && i + 5 < bytes.len() && (bytes[i + 1] == b'F' || bytes[i + 1] == b'T') && bytes[i + 2] == b',' {
            if let Some(end) = source[i..].find('}') {
                let mut j = i + end + 1;
                while j + 2 < bytes.len() && bytes[j] == b'.' && bytes[j + 1] == b'{' {
                    if let Some(e2) = source[j + 1..].find('}') {
                        j = j + 1 + e2 + 1;
                    } else {
                        break;
                    }
                }
                let chunk = &source[i..j];
                out.push_str(&rewrite_raw_links(chunk, db).unwrap_or_else(|_| chunk.to_owned()));
                i = j;
                continue;
            }
        }
        // Identificador con puntos (p. ej. `MyController.DateAndTime.iGetRTCSec.write`)
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'.') {
                i += 1;
            }
            let ident = &source[start..i];
            // Probar el prefijo más largo que exista en TagDb (p. ej. antes de `.write` / `.getIntValue`).
            let mut cut = ident.len();
            let mut replaced = false;
            loop {
                let cand = &ident[..cut];
                if let Ok((_, _, link)) = resolve_var_link(db, cand) {
                    out.push_str(&link);
                    out.push_str(&ident[cut..]);
                    replaced = true;
                    break;
                }
                match cand.rfind('.') {
                    Some(dot) => cut = dot,
                    None => break,
                }
            }
            if !replaced {
                out.push_str(ident);
            }
            continue;
        }
        let ch = source[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn resolve_actions_oids(list: &mut [Action], db: &TagDb) -> Result<(), String> {
    for a in list {
        match &mut a.op {
            Op::BitSet(e) | Op::BitReset(e) | Op::BitToggle(e) | Op::BitMomentaryOn(e) | Op::BitMomentaryOff(e) => resolve_expr_oid(e, db)?,
            Op::WordSet { dest, value } | Op::WordAdd { dest, value } | Op::WordSubtract { dest, value } => {
                resolve_expr_oid(dest, db)?;
                resolve_expr_oid(value, db)?;
            }
            Op::PopupOpen { x, y, .. } => {
                resolve_expr_oid(x, db)?;
                resolve_expr_oid(y, db)?;
            }
            Op::Script { source, .. } => {
                *source = resolve_script_source_oids(source, db);
            }
            Op::Decision { cond, if_true, if_false } => {
                resolve_expr_oid(cond, db)?;
                resolve_actions_oids(if_true, db)?;
                resolve_actions_oids(if_false, db)?;
            }
            Op::Other { exprs, .. } => {
                for e in exprs {
                    resolve_expr_oid(e, db)?;
                }
            }
            Op::ChangePanel(_) | Op::PreviousPanel | Op::PopupOpenCentered(_) | Op::PopupClose(_) => {}
        }
    }
    Ok(())
}

fn resolve_animation_oids(a: &mut Animation, db: &TagDb) -> Result<(), String> {
    match a {
        Animation::Visibility(v) => {
            resolve_anim_expr_oid(&mut v.blink_expr, db)?;
            resolve_anim_expr_oid(&mut v.visible_expr, db)?;
        }
        Animation::Color(c) => {
            for t in [&mut c.fore, &mut c.back, &mut c.line] {
                resolve_anim_expr_oid(&mut t.control, db)?;
                for r in &mut t.rows {
                    resolve_anim_expr_oid(&mut r.value, db)?;
                }
            }
            resolve_anim_expr_oid(&mut c.ctrl_tag, db)?;
        }
        Animation::Fill(f) => {
            for ax in [&mut f.vertical, &mut f.horizontal] {
                resolve_anim_expr_oid(&mut ax.control, db)?;
                resolve_anim_expr_oid(&mut ax.fill_min, db)?;
                resolve_anim_expr_oid(&mut ax.fill_max, db)?;
                resolve_anim_expr_oid(&mut ax.value_from, db)?;
                resolve_anim_expr_oid(&mut ax.value_to, db)?;
            }
        }
        Animation::Position(p) => {
            for ax in [&mut p.vertical, &mut p.horizontal] {
                resolve_anim_expr_oid(&mut ax.control, db)?;
                resolve_anim_expr_oid(&mut ax.value_from, db)?;
                resolve_anim_expr_oid(&mut ax.value_to, db)?;
                resolve_anim_expr_oid(&mut ax.pos_start, db)?;
                resolve_anim_expr_oid(&mut ax.pos_end, db)?;
            }
        }
        Animation::Size(s) => {
            for ax in [&mut s.vertical, &mut s.horizontal] {
                resolve_anim_expr_oid(&mut ax.control, db)?;
                resolve_anim_expr_oid(&mut ax.value_from, db)?;
                resolve_anim_expr_oid(&mut ax.value_to, db)?;
                resolve_anim_expr_oid(&mut ax.size_min, db)?;
                resolve_anim_expr_oid(&mut ax.size_max, db)?;
            }
        }
        Animation::Rotate(r) => {
            resolve_anim_expr_oid(&mut r.control, db)?;
            resolve_anim_expr_oid(&mut r.angle_start, db)?;
            resolve_anim_expr_oid(&mut r.angle_end, db)?;
            resolve_anim_expr_oid(&mut r.value_from, db)?;
            resolve_anim_expr_oid(&mut r.value_to, db)?;
        }
        Animation::Value(v) => {
            resolve_anim_expr_oid(&mut v.value_expr, db)?;
            resolve_anim_expr_oid(&mut v.input_status_tag, db)?;
            resolve_anim_expr_oid(&mut v.expr4, db)?;
            resolve_anim_expr_oid(&mut v.interlock_tag, db)?;
        }
        Animation::SmartObject(_) | Animation::Raw { .. } => {}
    }
    Ok(())
}

/// Resuelve todos los enlaces de variables de `node` (animaciones + datos de clase + hijos) contra `TagDb`.
fn resolve_node_links(node: &mut Node, db: &TagDb) -> Result<(), String> {
    if let Some(ext) = node.extension() {
        if let Ok(mut anims) = anim::parse_ext(ext) {
            let before = anims.clone();
            for a in &mut anims {
                resolve_animation_oids(a, db)?;
            }
            if anims != before {
                node.set_extension(&anim::write_ext(&anims)?)?;
            }
        }
    }
    match node.kind().as_str() {
        "Switch" => {
            if let Ok(mut sw) = Switch::parse(node.class_data()) {
                for e in [&mut sw.lamp, &mut sw.monitor, &mut sw.interlock, &mut sw.visibility].into_iter().flatten() {
                    resolve_expr_oid(e, db)?;
                }
                if let Some((e, _)) = &mut sw.blink {
                    resolve_expr_oid(e, db)?;
                }
                if let Some(r) = &mut sw.radio {
                    resolve_expr_oid(&mut r.tag, db)?;
                }
                resolve_actions_oids(&mut sw.on_touch, db)?;
                resolve_actions_oids(&mut sw.on_release, db)?;
                resolve_actions_oids(&mut sw.while_pressed, db)?;
                node.set_class_data(&sw.to_bytes())?;
            }
        }
        "Lamp" => {
            if let Ok(mut lm) = Lamp::parse(node.class_data()) {
                match &mut lm.source {
                    LampSource::Bits(v) => {
                        for e in v {
                            resolve_expr_oid(e, db)?;
                        }
                    }
                    LampSource::Word { expr, .. } => resolve_expr_oid(expr, db)?,
                }
                if let Some(e) = &mut lm.visibility {
                    resolve_expr_oid(e, db)?;
                }
                if let Some((e, _)) = &mut lm.blink {
                    resolve_expr_oid(e, db)?;
                }
                node.set_class_data(&lm.to_bytes())?;
            }
        }
        "DataDisplay" => {
            if let Ok(mut dd) = DataDisplay::parse(node.class_data()) {
                if let Some(e) = &mut dd.variable {
                    resolve_expr_oid(e, db)?;
                }
                if let Some(inp) = &mut dd.input {
                    if let Some((_, Some((max, min)))) = &mut inp.range {
                        resolve_expr_oid(max, db)?;
                        resolve_expr_oid(min, db)?;
                    }
                    if let Some(e) = &mut inp.barcode.expr {
                        resolve_expr_oid(e, db)?;
                    }
                    if let Some(e) = &mut inp.error_status.expr {
                        resolve_expr_oid(e, db)?;
                    }
                    if let Some(e) = &mut inp.trigger.expr {
                        resolve_expr_oid(e, db)?;
                    }
                    if let Some((e, _)) = &mut inp.status.expr {
                        resolve_expr_oid(e, db)?;
                    }
                }
                for opt in [&mut dd.hihi, &mut dd.hi, &mut dd.lo, &mut dd.lolo, &mut dd.visibility, &mut dd.interlock] {
                    if let Some(e) = &mut opt.expr {
                        resolve_expr_oid(e, db)?;
                    }
                }
                if let Some((e, _)) = &mut dd.blink.expr {
                    resolve_expr_oid(e, db)?;
                }
                node.set_class_data(&dd.to_bytes())?;
            }
        }
        "BarGraph" => {
            if let Ok(mut bg) = BarGraph::parse(node.class_data()) {
                resolve_expr_oid(&mut bg.variable, db)?;
                resolve_expr_oid(&mut bg.min_expr, db)?;
                resolve_expr_oid(&mut bg.max_expr, db)?;
                resolve_expr_oid(&mut bg.scale_expr, db)?;
                node.set_class_data(&bg.write())?;
            }
        }
        "Meter" => {
            if let Ok(mut m) = Meter::parse(node.class_data()) {
                resolve_expr_oid(&mut m.variable, db)?;
                resolve_expr_oid(&mut m.min_expr, db)?;
                resolve_expr_oid(&mut m.max_expr, db)?;
                resolve_expr_oid(&mut m.scale_expr, db)?;
                node.set_class_data(&m.write())?;
            }
        }
        _ => {}
    }
    let is_so = smartobj::item_id(node).is_some() || node.kind() == "SmartObject";
    let group_ver = node.class_data().get(..4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
    if let Node::Group { children, tail, .. } = node {
        if is_so {
            if let Some(v) = group_ver {
                if let Ok(mut t) = smartobj::Tail::parse(v, tail) {
                    let mut changed = false;
                    for p in &mut t.props {
                        if let PropValue::Tag { expr, .. } = &mut p.value {
                            let old_raw = expr.raw.clone();
                            resolve_expr_oid(expr, db)?;
                            if expr.raw != old_raw {
                                changed = true;
                            }
                        }
                    }
                    if changed {
                        *tail = t.write();
                    }
                }
            }
        }
        for (_, c) in children {
            resolve_node_links(c, db)?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------------
// Conversión de objetos nuevos (portapapeles save_flags=9) a formato en disco (.SwxCF save_flags=0)
// ---------------------------------------------------------------------------------------------------------------

fn convert_labels_to_disk(labels: &mut LabelStorage, lang: &mut LangTable) -> Result<(), String> {
    for l in &mut labels.labels {
        if let Some(list) = l.texts.take() {
            let item = list.items.first();
            let txt = item.map(|d| if d.text_null { "" } else { d.text.as_str() }).unwrap_or("");
            let font_bytes = item.and_then(|d| d.font.as_ref()).map(|f| {
                let mut w = crate::widgets::bin::Writer::new();
                f.write(&mut w);
                w.o
            });
            l.string_id = lang.add_with_font(txt, font_bytes.as_deref())?;
        }
    }
    if let Some(r) = &mut labels.numeric_font {
        r.copy = None;
    }
    if let Some(r) = &mut labels.text_library {
        r.copy = None;
    }
    if let Some(r) = &mut labels.font_library {
        r.copy = None;
    }
    Ok(())
}

fn empty_managed_image() -> ImageInfo {
    ImageInfo::Managed { tag: 1, id: String::new(), value: 0 }
}

fn convert_image_to_disk(img: &mut ImageInfo) -> Result<(), String> {
    match img {
        ImageInfo::Managed { .. } => Ok(()),
        ImageInfo::Embedded { name, data } if name.is_empty() && data.is_none() => {
            *img = empty_managed_image();
            Ok(())
        }
        ImageInfo::Embedded { name, .. } => {
            Err(format!("la imagen incrustada «{name}» requiere registro en BitmapManager (usa panel_insert en Vijeo)"))
        }
    }
}

/// Convierte un nodo creado por `build::new_object` (formato portapapeles `save_flags = 9`) al formato en disco
/// `.SwxCF` (`save_flags = 0`, textos en `LangTable`, `ImageInfo::Managed`, `Style::Name`, `Input.extra`, OIDs reales).
fn convert_new_node_to_disk(node: &mut Node, db: &TagDb, lang: &mut LangTable) -> Result<(), String> {
    match node.kind().as_str() {
        "Text" => {
            let mut t = shapes::Text::parse(node.class_data())?;
            let txt = t.text().unwrap_or("").to_owned();
            let font_bytes = t
                .languages
                .as_ref()
                .and_then(|l| l.entries.first())
                .map(|e| e.font.as_ref().unwrap_or(&e.language_font).to_bytes());
            t.string_id = lang.add_with_font(&txt, font_bytes.as_deref())?;
            t.save_flags = 0;
            t.languages = None;
            node.set_class_data(&t.write())?;
        }
        "Switch" => {
            let mut s = Switch::parse(node.class_data())?;
            convert_labels_to_disk(&mut s.labels, lang)?;
            for img in &mut s.images.images {
                convert_image_to_disk(img)?;
            }
            convert_image_to_disk(&mut s.overlay_on)?;
            convert_image_to_disk(&mut s.overlay_off)?;
            s.style = match s.style {
                switch::Style::Part(p) => switch::Style::Name(p.name),
                switch::Style::Name(n) => switch::Style::Name(n),
            };
            s.save_flags = 0;
            node.set_class_data(&s.to_bytes())?;
        }
        "Lamp" => {
            let mut l = Lamp::parse(node.class_data())?;
            convert_labels_to_disk(&mut l.labels, lang)?;
            for img in &mut l.images.images {
                convert_image_to_disk(img)?;
            }
            l.style = match l.style {
                lamp::Style::Native(p) => lamp::Style::Name(p.name),
                lamp::Style::Name(n) => lamp::Style::Name(n),
            };
            l.save_flags = 0;
            node.set_class_data(&l.to_bytes())?;
        }
        "DataDisplay" => {
            let mut d = DataDisplay::parse(node.class_data())?;
            convert_labels_to_disk(&mut d.labels, lang)?;
            if let Some(num) = &mut d.numeric {
                if let Some(ut) = num.unit_texts.take() {
                    let txt = ut.items.first().map(|x| if x.text_null { "" } else { x.text.as_str() }).unwrap_or("");
                    num.unit_id = lang.add(txt)?;
                }
            }
            if let Some(inp) = &mut d.input {
                if inp.extra.is_none() {
                    inp.extra = Some((0xFFFF, 0));
                }
            }
            d.style = match d.style {
                display::Style::Native(p) => display::Style::Name(p.name),
                display::Style::Name(n) => display::Style::Name(n),
            };
            d.save_flags = 0;
            node.set_class_data(&d.to_bytes())?;
        }
        "BarGraph" => {
            let mut bg = BarGraph::parse(node.class_data())?;
            convert_labels_to_disk(&mut bg.labels, lang)?;
            bg.save_flags = 0;
            node.set_class_data(&bg.write())?;
        }
        "Meter" => {
            let mut m = Meter::parse(node.class_data())?;
            convert_labels_to_disk(&mut m.labels, lang)?;
            m.save_flags = 0;
            node.set_class_data(&m.write())?;
        }
        "Rectangle" | "Circle" | "Line" | "Arc" | "Polyline" | "Polygon" => {}
        other => return Err(format!("creación offline no soportada para el tipo «{other}»")),
    }
    resolve_node_links(node, db)
}

/// Duplica los `string_id` de un nodo copiado desde otro panel del mismo target para que el objeto nuevo tenga
/// sus propias entradas en `LangTable` y no comparta IDs con el original.
fn clone_node_lang_strings(node: &mut Node, lang: &mut LangTable) -> Result<(), String> {
    let mut clone_id = |id: &mut u32| -> Result<(), String> {
        if *id != u32::MAX && lang.has(*id) {
            *id = lang.clone_entry(*id)?;
        }
        Ok(())
    };
    match node.kind().as_str() {
        "Text" => {
            if let Ok(mut t) = shapes::Text::parse(node.class_data()) {
                if t.languages.is_none() {
                    clone_id(&mut t.string_id)?;
                    node.set_class_data(&t.write())?;
                }
            }
        }
        "Switch" => {
            if let Ok(mut s) = Switch::parse(node.class_data()) {
                for l in &mut s.labels.labels {
                    if l.texts.is_none() {
                        clone_id(&mut l.string_id)?;
                    }
                }
                node.set_class_data(&s.to_bytes())?;
            }
        }
        "Lamp" => {
            if let Ok(mut l) = Lamp::parse(node.class_data()) {
                for lb in &mut l.labels.labels {
                    if lb.texts.is_none() {
                        clone_id(&mut lb.string_id)?;
                    }
                }
                node.set_class_data(&l.to_bytes())?;
            }
        }
        "DataDisplay" => {
            if let Ok(mut d) = DataDisplay::parse(node.class_data()) {
                if let Some(num) = &mut d.numeric {
                    if num.unit_texts.is_none() {
                        clone_id(&mut num.unit_id)?;
                    }
                }
                for lb in &mut d.labels.labels {
                    if lb.texts.is_none() {
                        clone_id(&mut lb.string_id)?;
                    }
                }
                node.set_class_data(&d.to_bytes())?;
            }
        }
        "BarGraph" => {
            if let Ok(mut bg) = BarGraph::parse(node.class_data()) {
                for lb in &mut bg.labels.labels {
                    if lb.texts.is_none() {
                        clone_id(&mut lb.string_id)?;
                    }
                }
                node.set_class_data(&bg.write())?;
            }
        }
        "Meter" => {
            if let Ok(mut m) = Meter::parse(node.class_data()) {
                for lb in &mut m.labels.labels {
                    if lb.texts.is_none() {
                        clone_id(&mut lb.string_id)?;
                    }
                }
                node.set_class_data(&m.write())?;
            }
        }
        _ => {}
    }
    let is_so = smartobj::item_id(node).is_some() || node.kind() == "SmartObject";
    let group_ver = node.class_data().get(..4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
    if let Node::Group { children, tail, .. } = node {
        if is_so {
            if let Some(v) = group_ver {
                if let Ok(mut t) = smartobj::Tail::parse(v, tail) {
                    let mut changed = false;
                    for p in &mut t.props {
                        if let PropValue::Texts { string_id, texts: None } = &mut p.value {
                            clone_id(string_id)?;
                            changed = true;
                        }
                    }
                    if changed {
                        *tail = t.write();
                    }
                }
            }
        }
        for (_, c) in children {
            clone_node_lang_strings(c, lang)?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------------
// Lectura/edición de textos de nodos en disco vía LangTable (`SetText` / `Replace`)
// ---------------------------------------------------------------------------------------------------------------

/// Recoge los `string_id` del propio nodo (sin entrar en hijos).
fn own_string_ids(n: &Node) -> Vec<u32> {
    let mut ids = Vec::new();
    let mut push = |id: u32| {
        if id != u32::MAX && !ids.contains(&id) {
            ids.push(id);
        }
    };
    let data = n.class_data();
    match n.kind().as_str() {
        "Text" => {
            if let Ok(t) = shapes::Text::parse(data) {
                if t.languages.is_none() {
                    push(t.string_id);
                }
            } else if data.len() >= 50 && data.get(..4) == Some(&10u32.to_le_bytes()[..]) {
                // Text v10 (proyectos 6.1/6.2): string_id está en el mismo offset 0x2E.
                let id = u32::from_le_bytes(data[46..50].try_into().unwrap());
                push(id);
            }
        }
        "Switch" => {
            if let Ok(s) = Switch::parse(data) {
                for l in &s.labels.labels {
                    if l.texts.is_none() {
                        push(l.string_id);
                    }
                }
            }
        }
        "Lamp" => {
            if let Ok(l) = Lamp::parse(data) {
                for lb in &l.labels.labels {
                    if lb.texts.is_none() {
                        push(lb.string_id);
                    }
                }
            }
        }
        "DataDisplay" => {
            if let Ok(d) = DataDisplay::parse(data) {
                if let Some(num) = &d.numeric {
                    if num.unit_texts.is_none() {
                        push(num.unit_id);
                    }
                }
                for lb in &d.labels.labels {
                    if lb.texts.is_none() {
                        push(lb.string_id);
                    }
                }
            }
        }
        "BarGraph" => {
            if let Ok(bg) = BarGraph::parse(data) {
                for lb in &bg.labels.labels {
                    if lb.texts.is_none() {
                        push(lb.string_id);
                    }
                }
            }
        }
        "Meter" => {
            if let Ok(m) = Meter::parse(data) {
                for lb in &m.labels.labels {
                    if lb.texts.is_none() {
                        push(lb.string_id);
                    }
                }
            }
        }
        _ => {}
    }
    if let Node::Group { tail, .. } = n {
        if smartobj::item_id(n).is_some() || n.kind() == "SmartObject" {
            if let Some(v) = n.class_data().get(..4).map(|b| u32::from_le_bytes(b.try_into().unwrap())) {
                if let Ok(t) = smartobj::Tail::parse(v, tail) {
                    for p in &t.props {
                        if let PropValue::Texts { string_id, texts: None } = &p.value {
                            push(*string_id);
                        }
                    }
                }
            }
        }
    }
    ids
}

fn collect_all_string_ids(n: &Node, out: &mut Vec<u32>) {
    for id in own_string_ids(n) {
        if !out.contains(&id) {
            out.push(id);
        }
    }
    for (_, c) in n.children() {
        collect_all_string_ids(c, out);
    }
}

fn set_text_offline(n: &mut Node, lang: &mut LangTable, old: &str, new: &str) -> Result<usize, String> {
    let mut hits = 0;
    for id in own_string_ids(n) {
        if lang.text(id) == Some(old) {
            lang.set(id, new)?;
            hits += 1;
        }
    }
    if hits == 0 {
        hits += n.set_text(old, new)?;
    }
    Ok(hits)
}

fn replace_offline(n: &mut Node, lang: &mut LangTable, db: &TagDb, old: &str, new: &str) -> Result<usize, String> {
    if old.is_empty() {
        return Err("el texto a sustituir está vacío".into());
    }
    let mut hits = 0;
    let mut ids = Vec::new();
    collect_all_string_ids(n, &mut ids);
    for id in ids {
        if let Some(cur) = lang.text(id).map(str::to_owned) {
            if cur.contains(old) {
                lang.set(id, &cur.replace(old, new))?;
                hits += 1;
            }
        }
    }
    let raw_hits = n.replace_all(old, new)?;
    if raw_hits > 0 {
        resolve_node_links(n, db)?;
        hits += raw_hits;
    }
    Ok(hits)
}

// ---------------------------------------------------------------------------------------------------------------
// SmartObject offline (so_flags = 0 en disco + definiciones en SOManagerData)
// ---------------------------------------------------------------------------------------------------------------

fn load_so_items(cfb: &mut Cfb, comp_dir: &str) -> BTreeMap<String, smartobj::SoItem> {
    let mut out = BTreeMap::new();
    let Some(bytes) = crate::swx::stream(cfb, &format!("{comp_dir}/SOManager/SOManagerData")) else {
        return out;
    };
    let mut r = crate::widgets::bin::Reader::new(&bytes);
    let Ok(version) = r.u32() else { return out };
    if version < 6 {
        return out;
    }
    let Ok(_flag) = r.u8() else { return out };
    let Ok(count) = r.u32() else { return out };
    if count > 4096 {
        return out;
    }
    for _ in 0..count {
        let Ok(id) = r.bstr() else { break };
        let Ok(item) = smartobj::SoItem::parse(&mut r) else { break };
        out.insert(id, item);
    }
    out
}

fn set_properties_offline(
    n: &mut Node,
    props: &BTreeMap<String, String>,
    db: &TagDb,
    so_items: &BTreeMap<String, smartobj::SoItem>,
) -> Result<Vec<String>, String> {
    if props.is_empty() {
        return Err("no hay ninguna propiedad".into());
    }
    let item_key = smartobj::item_id(n);
    let kind = n.kind();
    let group_ver = n.class_data().get(..4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
    let name_owned = n.name();
    let Node::Group { tail, .. } = n else {
        return Err(format!("«{name_owned}» no es un smart object: no tiene propiedades"));
    };
    if kind != "SmartObject" && item_key.is_none() {
        return Err(format!("«{name_owned}» no es un smart object: no tiene propiedades"));
    }
    let v = group_ver.ok_or("grupo sin versión")?;
    let mut t = smartobj::Tail::parse(v, tail)?;
    let had_embedded_item = t.item.is_some();
    if !had_embedded_item {
        if let Some(def) = item_key.as_deref().and_then(|k| so_items.get(k)) {
            t.item = Some(def.clone());
        }
    }
    let mut inputs = Vec::new();
    for (name, value) in props {
        let ids: Vec<&str> = t.props.iter().map(|p| p.id.as_str()).collect();
        let p = t
            .props
            .iter()
            .find(|p| p.id.eq_ignore_ascii_case(name))
            .ok_or_else(|| format!("«{}» no tiene la propiedad «{name}» (tiene: {})", n.name(), ids.join(", ")))?;
        let input = match &p.value {
            PropValue::Tag { .. } => {
                let v = value.trim();
                if !v.is_empty() {
                    resolve_var_link(db, v)?;
                }
                PropInput::Variable(v.to_owned())
            }
            PropValue::Color(_) => PropInput::Color(value.clone()),
            _ => PropInput::Combo(value.clone()),
        };
        inputs.push((p.id.clone(), input));
    }
    let done = smartobj::set_props(&mut t, &inputs)?;
    for p in &mut t.props {
        if let PropValue::Tag { expr, .. } = &mut p.value {
            resolve_expr_oid(expr, db)?;
        }
    }
    if !had_embedded_item {
        t.item = None;
    }
    smartobj::write(n, &t)?;
    Ok(done)
}

// ---------------------------------------------------------------------------------------------------------------
// Contexto offline para paneles y compilación de scripts
// ---------------------------------------------------------------------------------------------------------------

fn load_tagdb(cfb: &mut Cfb, target_index: usize) -> Result<TagDb, String> {
    let t = crate::swx::stream(cfb, "/Services/TagDatabase").ok_or("el .SwxCF no tiene /Services/TagDatabase")?;
    let ns = crate::swx::stream(cfb, "/Services/NameServer").ok_or("el .SwxCF no tiene /Services/NameServer")?;
    let mut db = TagDb::parse(t, ns).map_err(|e| e.to_string())?;
    db.select(target_index).map_err(|e| e.to_string())?;
    Ok(db)
}

fn compile_offline_scripts(
    db: &TagDb,
    all_screens: &[ScreenFile],
    sources: &[String],
    frame_dir: Option<&Path>,
) -> Result<BTreeMap<String, String>, String> {
    let mut unique = Vec::new();
    for s in sources {
        if !unique.contains(s) {
            unique.push(s.clone());
        }
    }
    if unique.is_empty() {
        return Ok(BTreeMap::new());
    }
    let dir = frame_dir.ok_or("los scripts de acción requieren `frame_dir` con ScriptEngine.dll para compilarse offline")?;
    if !crate::script::is_available(dir) {
        return Err(format!("ScriptEngine.dll no está en {}", dir.display()));
    }
    let symbols = crate::script::symbols_from_tagdb(db);
    let mut objects = Vec::new();
    for s in all_screens {
        objects.push((s.name.clone(), "LPanel".to_owned()));
        if let Some((wname, _)) = &s.window {
            objects.push((wname.clone(), "LPopupWindow".to_owned()));
        }
    }
    let compiled = crate::script::compile_with_objects(dir, &symbols, &objects, &unique).map_err(|e| e.to_string())?;
    let mut out = BTreeMap::new();
    for (src, res) in unique.into_iter().zip(compiled) {
        if let Some(java) = res.compiled {
            out.insert(src, java);
        } else {
            let msgs: Vec<String> = res.errors.iter().map(|m| format!("L{}:{}: {}", m.line, m.column, m.message)).collect();
            return Err(format!("el script no compila: {}", msgs.join("; ")));
        }
    }
    Ok(out)
}

fn resolve_offline_ref(
    all_screens: &[ScreenFile],
    compiled: &BTreeMap<String, String>,
    kind: RefKind,
    query: &str,
) -> Result<String, String> {
    match kind {
        RefKind::Base => {
            let s = screens::find_screen(all_screens, Some(screens::BASE), query)?;
            Ok(s.id.to_string())
        }
        RefKind::Popup => {
            let s = screens::find_screen(all_screens, Some(screens::POPUP), query)?;
            Ok(s.id.to_string())
        }
        RefKind::Script => compiled
            .get(query)
            .cloned()
            .ok_or_else(|| "el script no se pudo compilar offline".into()),
    }
}

fn comp_dir_of(panel_dir: &str) -> String {
    if let Some((c, _)) = panel_dir.split_once("/WindowList/") {
        return c.to_owned();
    }
    if let Some((c, _)) = panel_dir.split_once("/PopupWindowList/") {
        return c.to_owned();
    }
    panel_dir.to_owned()
}

// ---------------------------------------------------------------------------------------------------------------
// Entradas públicas: `edit_panel_offline`, `edit_panel_offline_with_frame`, `insert_panel_offline`
// ---------------------------------------------------------------------------------------------------------------

/// Edita objetos de cualquier panel (base, ventana emergente o panel maestro) directamente en el `.SwxCF`,
/// sin abrir Vijeo ni usar el portapapeles.
///
/// Actualiza `GraphicalObject`, `LangManagerData` y `StatusFlags`, manteniendo los `ObjectID` originales y
/// verificando la ida y vuelta exacta de `PanelObjects::parse` antes de escribir.
#[allow(dead_code)]
pub fn edit_panel_offline(
    cfb: &mut Cfb,
    target_index: usize,
    group: Option<&str>,
    panel: &str,
    ops: &[PanelEditOp],
    dry_run: bool,
) -> Result<OfflinePanelEditResult, String> {
    edit_panel_offline_with_frame(cfb, target_index, group, panel, ops, None, dry_run)
}

/// Igual que [`edit_panel_offline`], aceptando `frame_dir` opcional para compilar acciones `Script` con
/// `ScriptEngine.dll` en `SetActions`.
#[allow(dead_code)]
pub fn edit_panel_offline_with_frame(
    cfb: &mut Cfb,
    target_index: usize,
    group: Option<&str>,
    panel: &str,
    ops: &[PanelEditOp],
    frame_dir: Option<&Path>,
    dry_run: bool,
) -> Result<OfflinePanelEditResult, String> {
    if ops.is_empty() {
        return Err("no hay ninguna operación".into());
    }
    let all_screens = screens::list_screens(cfb, target_index, false);
    let mut screen = screens::find_screen(&all_screens, group, panel)?.clone();
    let comp_dir = comp_dir_of(&screen.dir);
    let go_path = format!("{}/GraphicalObject", screen.dir);
    let sf_path = format!("{}/StatusFlags", screen.dir);

    let go_bytes = crate::swx::stream(cfb, &go_path).ok_or_else(|| format!("el panel «{}» no tiene objetos (falta GraphicalObject)", screen.path()))?;
    let mut po = PanelObjects::parse(&go_bytes)?;
    let (lang_path, lang_res) = crate::langdb::load(cfb, target_index).ok_or("el target no tiene LangManager/LangManagerData")?;
    let mut lang = lang_res?;
    let db = load_tagdb(cfb, target_index)?;
    let so_items = if has_property_edits(ops) { load_so_items(cfb, &comp_dir) } else { BTreeMap::new() };

    // Validar variables declaradas en Animate / SetActions y compilar scripts antes de mutar.
    for v in edit_variables(ops) {
        resolve_var_link(&db, &v)?;
    }
    let script_sources: Vec<String> = ops
        .iter()
        .flat_map(|op| match op {
            PanelEditOp::SetActions { on_touch, on_release, while_pressed, .. } => {
                [on_touch, on_release, while_pressed].into_iter().flatten().flat_map(|l| build::scripts(l)).collect()
            }
            _ => Vec::new(),
        })
        .collect();
    let compiled = compile_offline_scripts(&db, &all_screens, &script_sources, frame_dir)?;
    let lookup = |k: RefKind, q: &str| resolve_offline_ref(&all_screens, &compiled, k, q);

    let mut sf = match crate::swx::stream(cfb, &sf_path) {
        Some(raw) => StatusFlags::parse(&raw)?,
        None => StatusFlags::empty(),
    };

    let mut changes = Vec::new();
    let mut lang_dirty = false;
    lang.begin_batch()?;
    let apply_res: Result<(), String> = (|| {
        for (i, op) in ops.iter().enumerate() {
            let prefix = format!("operations[{i}]");
            let done = match op {
                PanelEditOp::Rename { object, new_name } => {
                    let p = panel_resolve(&po, object).map_err(|e| format!("{prefix}: {e}"))?;
                    let new_name = new_name.trim();
                    if panel_walk(&po).iter().any(|(q, path)| *q != p && path.rsplit('/').next() == Some(new_name)) {
                        return Err(format!("{prefix}: ya hay otro objeto «{new_name}» en el panel"));
                    }
                    let old = panel_node(&po, &p).name();
                    panel_node_mut(&mut po, &p).rename(new_name).map_err(|e| format!("{prefix}: {e}"))?;
                    format!("«{old}» → «{new_name}»")
                }
                PanelEditOp::Move { object, dx, dy } => {
                    let p = panel_resolve(&po, object).map_err(|e| format!("{prefix}: {e}"))?;
                    panel_node_mut(&mut po, &p).shift(*dx, *dy).map_err(|e| format!("{prefix}: {e}"))?;
                    panel_refit_ancestors(&mut po, &p).map_err(|e| format!("{prefix}: {e}"))?;
                    format!("«{object}» desplazado ({dx}, {dy})")
                }
                PanelEditOp::MoveTo { object, x, y } => {
                    let p = panel_resolve(&po, object).map_err(|e| format!("{prefix}: {e}"))?;
                    let r = panel_node(&po, &p).rect();
                    panel_node_mut(&mut po, &p).shift(x - r[0], y - r[1]).map_err(|e| format!("{prefix}: {e}"))?;
                    panel_refit_ancestors(&mut po, &p).map_err(|e| format!("{prefix}: {e}"))?;
                    format!("«{object}» llevado a ({x}, {y})")
                }
                PanelEditOp::Resize { object, width, height } => {
                    let p = panel_resolve(&po, object).map_err(|e| format!("{prefix}: {e}"))?;
                    if panel_node(&po, &p).is_group() {
                        return Err(format!("{prefix}: «{object}» es un grupo: cambia el tamaño de sus objetos"));
                    }
                    if *width < 1 || *height < 1 {
                        return Err(format!("{prefix}: el ancho y el alto tienen que ser al menos 1"));
                    }
                    let r = panel_node(&po, &p).rect();
                    panel_node_mut(&mut po, &p)
                        .resize([r[0], r[1], r[0] + width - 1, r[1] + height - 1])
                        .map_err(|e| format!("{prefix}: {e}"))?;
                    panel_refit_ancestors(&mut po, &p).map_err(|e| format!("{prefix}: {e}"))?;
                    format!("«{object}» ahora mide {width} × {height}")
                }
                PanelEditOp::SetText { object, old, new } => {
                    let p = panel_resolve(&po, object).map_err(|e| format!("{prefix}: {e}"))?;
                    let n = set_text_offline(panel_node_mut(&mut po, &p), &mut lang, old, new).map_err(|e| format!("{prefix}: {e}"))?;
                    if n == 0 {
                        let resolved: Vec<String> = own_string_ids(panel_node(&po, &p))
                            .into_iter()
                            .filter_map(|id| lang.text(id).map(str::to_owned))
                            .collect();
                        return Err(format!("{prefix}: «{object}» no tiene el texto «{old}» (tiene: {resolved:?})"));
                    }
                    lang_dirty = true;
                    format!("«{object}»: texto «{old}» → «{new}»")
                }
                PanelEditOp::Replace { object, old, new } => {
                    let n = match object {
                        Some(o) => {
                            let p = panel_resolve(&po, o).map_err(|e| format!("{prefix}: {e}"))?;
                            replace_offline(panel_node_mut(&mut po, &p), &mut lang, &db, old, new).map_err(|e| format!("{prefix}: {e}"))?
                        }
                        None => {
                            let mut total = 0;
                            for (_, node) in &mut po.objects {
                                total += replace_offline(node, &mut lang, &db, old, new).map_err(|e| format!("{prefix}: {e}"))?;
                            }
                            total
                        }
                    };
                    if n == 0 {
                        return Err(format!(
                            "{prefix}: «{old}» no aparece en {}",
                            object.as_deref().map(|o| format!("«{o}»")).unwrap_or_else(|| "el panel".into())
                        ));
                    }
                    lang_dirty = true;
                    format!("«{old}» → «{new}» en {n} cadena(s) de {}", object.as_deref().unwrap_or("el panel"))
                }
                PanelEditOp::Delete { object } => {
                    let p = panel_resolve(&po, object).map_err(|e| format!("{prefix}: {e}"))?;
                    panel_remove(&mut po, &p).map_err(|e| format!("{prefix}: {e}"))?;
                    format!("«{object}» borrado")
                }
                PanelEditOp::Animate { object, animations } => {
                    if animations.is_empty() {
                        return Err(format!("{prefix}: no hay ninguna animación"));
                    }
                    let p = panel_resolve(&po, object).map_err(|e| format!("{prefix}: {e}"))?;
                    let node = panel_node_mut(&mut po, &p);
                    let done = build::animate(node, animations).map_err(|e| format!("{prefix}: {e}"))?;
                    resolve_node_links(node, &db).map_err(|e| format!("{prefix}: {e}"))?;
                    format!("«{object}»: {}", done.join(", "))
                }
                PanelEditOp::RemoveAnimations { object, kinds } => {
                    let p = panel_resolve(&po, object).map_err(|e| format!("{prefix}: {e}"))?;
                    let n = build::remove_animations(panel_node_mut(&mut po, &p), kinds).map_err(|e| format!("{prefix}: {e}"))?;
                    if n == 0 {
                        return Err(format!("{prefix}: «{object}» no tiene esas animaciones"));
                    }
                    format!("«{object}»: {n} animación(es) quitada(s)")
                }
                PanelEditOp::SetActions { object, on_touch, on_release, while_pressed } => {
                    let p = panel_resolve(&po, object).map_err(|e| format!("{prefix}: {e}"))?;
                    if on_touch.is_none() && on_release.is_none() && while_pressed.is_none() {
                        return Err(format!("{prefix}: indica `on_touch`, `on_release` o `while_pressed`"));
                    }
                    let node = panel_node_mut(&mut po, &p);
                    build::set_actions(node, on_touch.as_deref(), on_release.as_deref(), while_pressed.as_deref(), &lookup)
                        .map_err(|e| format!("{prefix}: {e}"))?;
                    resolve_node_links(node, &db).map_err(|e| format!("{prefix}: {e}"))?;
                    format!("«{object}»: acciones cambiadas")
                }
                PanelEditOp::SetColors { object, fill, line, text, on, off } => {
                    let p = panel_resolve(&po, object).map_err(|e| format!("{prefix}: {e}"))?;
                    let c = build::ColorChange { fill: fill.as_deref(), line: line.as_deref(), text: text.as_deref(), on: on.as_deref(), off: off.as_deref() };
                    build::set_colors(panel_node_mut(&mut po, &p), &c).map_err(|e| format!("{prefix}: {e}"))?;
                    format!("«{object}»: colores cambiados")
                }
                PanelEditOp::SetProperties { object, properties } => {
                    let p = panel_resolve(&po, object).map_err(|e| format!("{prefix}: {e}"))?;
                    let done = set_properties_offline(panel_node_mut(&mut po, &p), properties, &db, &so_items)
                        .map_err(|e| format!("{prefix}: {e}"))?;
                    format!("«{object}»: {}", done.join(", "))
                }
                PanelEditOp::RemapPanelIds { mapping } => {
                    if mapping.is_empty() {
                        return Err(format!("{prefix}: mapping está vacío"));
                    }
                    let mut total_actions = 0;
                    let mut total_switches = 0;
                    for (_, node) in &mut po.objects {
                        let (a, s) = remap_panel_ids_in_node(node, mapping).map_err(|e| format!("{prefix}: {e}"))?;
                        total_actions += a;
                        total_switches += s;
                    }
                    format!("remap_panel_ids: {total_actions} acción(es) en {total_switches} botón(es)")
                }
            };
            changes.push(done);
        }
        Ok(())
    })();

    if let Err(e) = apply_res {
        lang.abort_batch();
        return Err(e);
    }
    lang.commit_batch()?;

    // Verificación estricta de roundtrip binario antes de tocar el CFB.
    let new_go = po.stream();
    PanelObjects::parse(&new_go).map_err(|e| format!("verificación interna fallida tras editar GraphicalObject: {e}"))?;
    let var_ids = collect_panel_var_ids(&po);
    sf.update_var_deps(&var_ids);
    let new_sf = sf.encode();
    StatusFlags::parse(&new_sf).map_err(|e| format!("verificación interna fallida tras editar StatusFlags: {e}"))?;

    let objects = screens::parse_panel_objects(&new_go, Some(&lang))?;
    screen.objects = objects.len();

    if !dry_run {
        crate::swx::write_stream(cfb, &go_path, &new_go).map_err(|e| e.to_string())?;
        crate::swx::write_stream(cfb, &sf_path, &new_sf).map_err(|e| e.to_string())?;
        if lang_dirty {
            crate::swx::write_stream(cfb, &lang_path, &lang.b).map_err(|e| e.to_string())?;
        }
    }

    Ok(OfflinePanelEditResult {
        screen,
        applied: !dry_run,
        changes,
        objects,
        warnings: Vec::new(),
        notes: Vec::new(),
    })
}

/// Inserta objetos nuevos (`create`) o copiados de otro panel del mismo target (`from_panel` + `object`)
/// directamente en el `.SwxCF` (paneles base, popups o maestros), sin abrir Vijeo ni usar el portapapeles.
///
/// Resuelve OIDs reales desde `TagDb`, asigna `string_id` en `LangTable`, asigna `ObjectID` únicos por panel,
/// actualiza `StatusFlags` y verifica la ida y vuelta exacta de `PanelObjects::parse` antes de escribir.
///
/// Límite documentado: las piezas de `toolchest` (SmartObjects que requieren registro en `SOManagerData`,
/// imágenes en `BitmapManager` o clases sin serializador en disco verificado) se rechazan con un mensaje claro
/// indicando usar `panel_insert` online.
#[allow(dead_code)]
pub fn insert_panel_offline(
    cfb: &mut Cfb,
    target_index: usize,
    group: Option<&str>,
    panel: &str,
    items: &[PanelInsertItem],
    frame_dir: Option<&Path>,
    dry_run: bool,
) -> Result<OfflinePanelInsertResult, String> {
    if items.is_empty() {
        return Err("no hay nada que insertar".into());
    }
    let all_screens = screens::list_screens(cfb, target_index, false);
    let mut screen = screens::find_screen(&all_screens, group, panel)?.clone();
    let go_path = format!("{}/GraphicalObject", screen.dir);
    let sf_path = format!("{}/StatusFlags", screen.dir);

    let mut po = match crate::swx::stream(cfb, &go_path) {
        Some(raw) if !raw.is_empty() => PanelObjects::parse(&raw)?,
        _ => PanelObjects { version: 2, objects: Vec::new(), footer: vec![0, 0, 0, 0, 0] },
    };
    let (lang_path, lang_res) = crate::langdb::load(cfb, target_index).ok_or("el target no tiene LangManager/LangManagerData")?;
    let mut lang = lang_res?;
    let db = load_tagdb(cfb, target_index)?;

    // Validar fuentes, variables y compilar scripts antes de mutar.
    let mut script_sources = Vec::new();
    for (i, item) in items.iter().enumerate() {
        let field = format!("items[{i}]");
        if item.toolchest.is_some() {
            return Err(format!(
                "{field}: insertar piezas de la Toolchest en modo offline aún no está soportado (requiere registrar SOManagerData/BitmapManager); usa `panel_insert` online"
            ));
        }
        match (&item.create, &item.from_panel, &item.object) {
            (Some(o), None, None) => {
                if !item.properties.is_empty() {
                    return Err(format!("{field}: `properties` sólo vale para smart objects"));
                }
                if let NewObject::Switch { on_touch, on_release, while_pressed, .. } = o {
                    for l in [on_touch, on_release, while_pressed] {
                        script_sources.extend(build::scripts(l));
                    }
                }
            }
            (None, Some(_), Some(_)) => {
                if item.width.is_some() || item.height.is_some() {
                    return Err(format!("{field}: `width` y `height` sólo valen con `create`"));
                }
                if !item.properties.is_empty() {
                    return Err(format!("{field}: `properties` no vale con `from_panel` (usa `edit` con `set_properties`)"));
                }
            }
            _ => return Err(format!("{field}: indica `create`, o `from_panel` y `object`")),
        }
        for v in insert_variables(item) {
            resolve_var_link(&db, &v)?;
        }
    }

    let compiled = compile_offline_scripts(&db, &all_screens, &script_sources, frame_dir)?;
    let lookup = |k: RefKind, q: &str| resolve_offline_ref(&all_screens, &compiled, k, q);

    // Cachear paneles fuente para `from_panel`.
    let mut src_panels: BTreeMap<String, PanelObjects> = BTreeMap::new();
    for (i, item) in items.iter().enumerate() {
        if let Some(src_q) = item.from_panel.as_deref() {
            let src_scr = screens::find_screen(&all_screens, None, src_q).map_err(|e| format!("items[{i}].from_panel: {e}"))?;
            if !src_panels.contains_key(&src_scr.dir) {
                let raw = crate::swx::stream(cfb, &format!("{}/GraphicalObject", src_scr.dir))
                    .ok_or_else(|| format!("items[{i}].from_panel: el panel «{}» no tiene objetos", src_scr.path()))?;
                src_panels.insert(src_scr.dir.clone(), PanelObjects::parse(&raw)?);
            }
        }
    }

    let mut sf = match crate::swx::stream(cfb, &sf_path) {
        Some(raw) => StatusFlags::parse(&raw)?,
        None => StatusFlags::empty(),
    };

    let mut taken: Vec<String> = panel_walk(&po)
        .into_iter()
        .map(|(_, p)| p.rsplit('/').next().unwrap_or(&p).to_owned())
        .collect();
    let mut next_oid = max_object_id(&po) + 1;
    let mut changes = Vec::new();
    let mut notes = Vec::new();
    let mut used_lang = false;

    lang.begin_batch()?;
    let insert_res: Result<(), String> = (|| {
        for (i, item) in items.iter().enumerate() {
            let field = format!("items[{i}]");
            if item.create.is_some() {
                let mut clip = create_insert(item, &field, &lookup, &mut taken).map_err(|e| e.to_string())?;
                let mut node = clip.objects.remove(0);
                if matches!(node.kind().as_str(), "Text" | "Switch" | "Lamp" | "DataDisplay" | "BarGraph" | "Meter") {
                    used_lang = true;
                }
                convert_new_node_to_disk(&mut node, &db, &mut lang).map_err(|e| format!("{field}: {e}"))?;
                assign_object_ids(&mut node, &mut next_oid);
                changes.push(format!("{} nuevo «{}» en ({}, {})", node.kind(), node.name(), item.x, item.y));
                po.objects.push(([0u8; 16], node));
            } else if let (Some(src_q), Some(obj_q)) = (item.from_panel.as_deref(), item.object.as_deref()) {
                let src_scr = screens::find_screen(&all_screens, None, src_q).map_err(|e| format!("{field}.from_panel: {e}"))?;
                let src_po = &src_panels[&src_scr.dir];
                let at = panel_resolve(src_po, obj_q).map_err(|e| format!("{field}.object: {e}"))?;
                let mut node = panel_node(src_po, &at).clone();
                let r = node.rect();
                node.shift(item.x - r[0], item.y - r[1]).map_err(|e| format!("{field}: {e}"))?;
                let name = match item.name.as_deref().map(str::trim) {
                    Some(n) if !n.is_empty() => {
                        if taken.iter().any(|t| t.eq_ignore_ascii_case(n)) {
                            return Err(format!("{field}: ya hay un objeto «{n}» en el panel"));
                        }
                        taken.push(n.to_owned());
                        n.to_owned()
                    }
                    _ => {
                        let cur = node.name();
                        if taken.iter().any(|t| t.eq_ignore_ascii_case(&cur)) {
                            free_name(&cur, &mut taken)
                        } else {
                            taken.push(cur.clone());
                            cur
                        }
                    }
                };
                node.rename(&name).map_err(|e| format!("{field}: {e}"))?;
                clone_node_lang_strings(&mut node, &mut lang).map_err(|e| format!("{field}: {e}"))?;
                used_lang = true;
                for rep in &item.replace {
                    let hits = replace_offline(&mut node, &mut lang, &db, &rep.old, &rep.new).map_err(|e| format!("{field}: {e}"))?;
                    if hits == 0 {
                        return Err(format!("{field}: «{}» no aparece en el objeto", rep.old));
                    }
                }
                let mut nodes = vec![node];
                animate_insert(&mut nodes, item, item.visibility.as_deref(), &field).map_err(|e| e.to_string())?;
                let mut node = nodes.remove(0);
                resolve_node_links(&mut node, &db).map_err(|e| format!("{field}: {e}"))?;
                assign_object_ids(&mut node, &mut next_oid);
                changes.push(format!("«{obj_q}» de {} insertado como «{}» en ({}, {})", src_scr.path(), node.name(), item.x, item.y));
                po.objects.push(([0u8; 16], node));
            }
        }
        Ok(())
    })();

    if let Err(e) = insert_res {
        lang.abort_batch();
        return Err(e);
    }
    lang.commit_batch()?;

    if used_lang && items.iter().any(|i| i.create.is_some()) {
        notes.push("los textos de objetos creados offline usan la fuente por defecto del idioma en LangManagerData".into());
    }

    // Verificación estricta de roundtrip binario antes de escribir.
    let new_go = po.stream();
    PanelObjects::parse(&new_go).map_err(|e| format!("verificación interna fallida tras insertar en GraphicalObject: {e}"))?;
    let var_ids = collect_panel_var_ids(&po);
    sf.update_var_deps(&var_ids);
    let new_sf = sf.encode();
    StatusFlags::parse(&new_sf).map_err(|e| format!("verificación interna fallida tras actualizar StatusFlags: {e}"))?;

    let objects = screens::parse_panel_objects(&new_go, Some(&lang))?;
    screen.objects = objects.len();

    if !dry_run {
        crate::swx::write_stream(cfb, &go_path, &new_go).map_err(|e| e.to_string())?;
        crate::swx::write_stream(cfb, &sf_path, &new_sf).map_err(|e| e.to_string())?;
        if used_lang {
            crate::swx::write_stream(cfb, &lang_path, &lang.b).map_err(|e| e.to_string())?;
        }
    }

    Ok(OfflinePanelInsertResult {
        screen,
        applied: !dry_run,
        changes,
        objects,
        warnings: Vec::new(),
        notes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn no_panels(_: crate::widgets::build::RefKind, p: &str) -> Result<String, String> {
        Err(format!("no hay panel {p}"))
    }

    fn clip() -> Clip {
        // Un Text suelto y un grupo con un Rectangle y un Text, como en objects::tests.
        let od = crate::objects::tests_support::sample();
        Clip::parse(&od, Vec::new()).unwrap()
    }

    /// El grupo del ejemplo convertido en smart object (cola y animación sintéticas).
    fn smart_clip() -> Clip {
        use crate::widgets::anim::{self, Animation, Extent, SmartObjectAnim};
        let mut c = clip();
        let g = &mut c.objects[0];
        smartobj::write(g, &smartobj::tests::sample(9)).unwrap();
        let a = Animation::SmartObject(SmartObjectAnim { extent: Extent::DEFAULT, enabled: true, item_id: "PRUEBA01".into() });
        g.set_extension(&anim::write_ext(&[a]).unwrap()).unwrap();
        Clip::parse(&c.stream(), Vec::new()).unwrap()
    }

    #[test]
    fn smart_object_properties() {
        let mut c = smart_clip();
        let objs = to_objects(&c);
        let g = &objs[0];
        assert_eq!((g.kind.as_str(), g.smart_object.as_deref()), ("SmartObject", Some("PRUEBA01")));
        assert!(g.strings.is_empty(), "sin el código Java: {:?}", g.strings);
        let names: Vec<(&str, &str)> = g.properties.iter().map(|p| (p.name.as_str(), p.kind.as_str())).collect();
        assert_eq!(names, [("DayVariable", "variable"), ("Format", "combo"), ("Color", "color"), ("Parent", "parent")]);
        let props: BTreeMap<String, String> = [("DayVariable", "Carpeta.iDia"), ("Format", "yy/mm/dd"), ("Color", "00FF00")].into_iter().map(|(k, v)| (k.into(), v.into())).collect();
        let ops = vec![PanelEditOp::SetProperties { object: "Grupo01".into(), properties: props.clone() }];
        assert_eq!(edit_property_variables(&c, &ops).unwrap(), ["Carpeta.iDia"]);
        let ch = apply(&mut c, &ops, &no_panels).unwrap();
        assert_eq!(ch, ["«Grupo01»: Color = 00FF00, DayVariable = Carpeta.iDia, Format = 4"]);
        let g = &to_objects(&Clip::parse(&c.stream(), Vec::new()).unwrap())[0];
        assert_eq!(g.variables, ["Carpeta.iDia"]);
        assert_eq!(g.properties[1].value, "4");
        // Errores: no es un smart object, propiedad que no existe, tipo equivocado.
        let bad_ops = |o: &str, k: &str, v: &str| vec![PanelEditOp::SetProperties { object: o.into(), properties: [(k.to_string(), v.to_string())].into() }];
        assert!(apply(&mut c, &bad_ops("Suelto", "X", "1"), &no_panels).unwrap_err().to_string().contains("no es un smart object"));
        assert!(apply(&mut c, &bad_ops("Grupo01", "Nada", "1"), &no_panels).unwrap_err().to_string().contains("no tiene la propiedad"));
        assert!(apply(&mut c, &bad_ops("Grupo01", "Color", "rojo"), &no_panels).is_err());
        // panel_insert: `properties` van al smart object de la pieza; las variables se sacan antes de pegar.
        let nodes = smart_clip().objects;
        assert_eq!(insert_property_variables(&nodes[..1], &props).unwrap(), ["Carpeta.iDia"]);
        assert!(insert_property_variables(&nodes[1..], &props).unwrap_err().contains("no es un smart object"));
        let item: PanelInsertItem = serde_json::from_value(serde_json::json!({"toolchest": "X\\Y", "x": 50, "y": 60, "properties": {"DayVariable": "Carpeta.iMes"}})).unwrap();
        let ins = prepare_insert(nodes[..1].to_vec(), Vec::new(), &item, "items[0]").unwrap();
        assert_eq!(to_objects(&ins)[0].variables, ["Carpeta.iMes"]);
        assert_eq!(ins.objects[0].rect()[..2], [50, 60]);
    }

    #[test]
    fn lists_objects_with_texts_and_variables() {
        let objs = to_objects(&clip());
        assert_eq!(count(&objs), 4);
        let g = &objs[0];
        assert_eq!((g.kind.as_str(), g.left, g.top, g.width, g.height), ("Group", 5, 35, 310, 147));
        let t = &g.children[1];
        assert_eq!(t.path, "Grupo01/Text07");
        assert_eq!(t.strings, ["Language1", "Date and Time", "abc"]);
        assert_eq!(t.variables, ["Carpeta.xVar"]);
    }

    #[test]
    fn applies_operations_in_order() {
        let mut c = clip();
        let ops: Vec<PanelEditOp> = serde_json::from_value(serde_json::json!([
            {"op": "rename", "object": "Text07", "new_name": "Titulo"},
            {"op": "set_text", "object": "Titulo", "old": "Date and Time", "new": "Fecha"},
            {"op": "replace", "object": "Grupo01", "old": "xVar", "new": "xOtra"},
            {"op": "move_to", "object": "Suelto", "x": 10, "y": 220},
            {"op": "resize", "object": "Suelto", "width": 50, "height": 10},
            {"op": "delete", "object": "Grupo01/Rect03"}
        ]))
        .unwrap();
        let changes = apply(&mut c, &ops, &no_panels).unwrap();
        assert_eq!(changes.len(), 6);
        let objs = to_objects(&c);
        assert_eq!(objs[0].children.len(), 1);
        assert_eq!(objs[0].children[0].strings[1], "Fecha");
        assert_eq!(objs[0].children[0].variables, ["Carpeta.xOtra"]);
        assert_eq!((objs[1].left, objs[1].top, objs[1].width, objs[1].height), (10, 220, 50, 10));
        // El grupo se ajusta a lo que le queda y el ancla a la esquina de todo.
        assert_eq!((objs[0].left, objs[0].top), (12, 35));
        assert_eq!(c.anchor, (10, 35));
        assert!(Clip::parse(&c.stream(), Vec::new()).is_ok());
    }

    #[test]
    fn rejects_bad_operations() {
        let mut c = clip();
        let one = |v: serde_json::Value| -> Vec<PanelEditOp> { serde_json::from_value(serde_json::json!([v])).unwrap() };
        assert!(apply(&mut c, &one(serde_json::json!({"op": "rename", "object": "Text07", "new_name": "Suelto"})), &no_panels).is_err());
        assert!(apply(&mut c, &one(serde_json::json!({"op": "resize", "object": "Grupo01", "width": 5, "height": 5})), &no_panels).is_err());
        assert!(apply(&mut c, &one(serde_json::json!({"op": "set_text", "object": "Text07", "old": "nada", "new": "x"})), &no_panels).is_err());
        assert!(apply(&mut c, &one(serde_json::json!({"op": "replace", "old": "zzz", "new": "x"})), &no_panels).is_err());
        assert!(apply(&mut c, &one(serde_json::json!({"op": "move", "object": "NoExiste", "dx": 1, "dy": 1})), &no_panels).is_err());
    }

    #[test]
    fn prepares_inserts_and_compares() {
        let c = clip();
        let item: PanelInsertItem = serde_json::from_value(serde_json::json!({"x": 100, "y": 50, "name": "Nuevo", "replace": [{"old": "Hola", "new": "Adiós"}]})).unwrap();
        let ins = prepare_insert(vec![c.objects[1].clone()], Vec::new(), &item, "items[0]").unwrap();
        assert_eq!(ins.anchor, (100, 50));
        let o = &to_objects(&ins)[0];
        assert_eq!((o.name.as_str(), o.left, o.top), ("Nuevo", 100, 50));
        assert_eq!(o.strings[1], "Adiós\nmundo");
        assert!(differences(&ins.objects, &ins.objects).is_empty());
        let mut moved = ins.objects.clone();
        moved[0].shift(5, 5).unwrap();
        assert_eq!(differences(&ins.objects, &moved), ["«Nuevo» quedó en (105, 55) en vez de (100, 50)"]);
        let two: PanelInsertItem = serde_json::from_value(serde_json::json!({"x": 0, "y": 0, "name": "X"})).unwrap();
        assert!(prepare_insert(c.objects.clone(), Vec::new(), &two, "items[0]").is_err());
    }

    #[test]
    fn realigns_offset_pastes() {
        // Lo que Vijeo deja tras pegar con su desplazamiento: el grupo original y el Text 10 px más allá.
        let c = clip();
        let want = vec![c.objects[1].clone()];
        let mut got = shifted(&c, 0, 0).unwrap();
        got.objects[1].shift(10, 10).unwrap();
        assert_eq!(differences(&want, &got.objects[1..]).len(), 1);
        assert!(realign(&mut got, 1, &want).unwrap());
        assert!(differences(&want, &got.objects[1..]).is_empty());
        assert_eq!(got.objects[0].rect(), c.objects[0].rect(), "lo que ya había no se toca");
        assert!(!realign(&mut got, 1, &want).unwrap());
        assert_eq!(shifted(&c, -5, -5).unwrap().anchor, (0, 30));
    }

    const MODBUS_VDZ: &str = r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Compact_Modbus SL_M221_Book.vdz";
    const ALARMAS_VDZ: &str = concat!(env!("CARGO_MANIFEST_DIR"), r"\..\..\docs\reference\vd-6.3\corpus\McpAlarmas.vdz");

    #[test]
    fn offline_edit_base_popup_and_master_panels() {
        let p = std::path::Path::new(MODBUS_VDZ);
        if !p.is_file() {
            return;
        }
        let mut cfb = crate::swx::open_vdz(p).unwrap();
        let before_val = crate::vdz_validate::validate_cfb(&mut cfb, None, &crate::vdz_validate::ValidateOptions::default()).unwrap();

        // 1. Dry-run sobre panel base `Energy`: no toca el CFB.
        let before_go = crate::swx::stream(&mut cfb, "/Targets/Target 1/Component 1/WindowList/BasePanelsList/Panel1/GraphicalObject").unwrap();
        let ops: Vec<PanelEditOp> = serde_json::from_value(serde_json::json!([
            {"op": "rename", "object": "Text02", "new_name": "TituloEnergia"},
            {"op": "move", "object": "TituloEnergia", "dx": 5, "dy": 3},
            {"op": "resize", "object": "Rectangle01", "width": 120, "height": 40},
            {"op": "set_colors", "object": "Rectangle01", "fill": "112233", "line": "445566"},
            {"op": "animate", "object": "Rectangle01", "animations": [
                {"type": "visibility", "variable": "xRTCSyncDone"},
                {"type": "color", "variable": "xRTCSyncDone", "on_color": "00FF00", "off_color": "FF0000"}
            ]},
            {"op": "set_actions", "object": "Navi_Energy", "on_touch": [
                {"op": "set", "variable": "xRTCSyncDone"},
                {"op": "change_panel", "panel": "Start"}
            ]}
        ]))
        .unwrap();
        let dry = edit_panel_offline(&mut cfb, 0, Some("base"), "Energy", &ops, true).unwrap();
        assert!(!dry.applied);
        assert_eq!(dry.changes.len(), 6);
        assert_eq!(crate::swx::stream(&mut cfb, "/Targets/Target 1/Component 1/WindowList/BasePanelsList/Panel1/GraphicalObject").unwrap(), before_go);

        // 2. Aplicar realmente + editar texto en LangTable y borrar un objeto.
        let read_before = crate::screens::read_panel_objects(&mut cfb, 0, Some("base"), "Energy").unwrap();
        let text02_str = read_before.objects.iter().find(|o| o.name == "Text02").unwrap().strings[0].clone();
        let mut ops2 = ops;
        ops2.push(serde_json::from_value(serde_json::json!({"op": "set_text", "object": "TituloEnergia", "old": text02_str, "new": "Energia Offline"})).unwrap());
        ops2.push(serde_json::from_value(serde_json::json!({"op": "remove_animations", "object": "Rectangle01", "kinds": ["color"]})).unwrap());
        ops2.push(serde_json::from_value(serde_json::json!({"op": "delete", "object": "Text03"})).unwrap());

        let res = edit_panel_offline(&mut cfb, 0, Some("base"), "Energy", &ops2, false).unwrap();
        assert!(res.applied);
        assert_eq!(res.changes.len(), 9);

        // Verificar lectura offline + roundtrip estricto + StatusFlags.
        let read_after = crate::screens::read_panel_objects(&mut cfb, 0, Some("base"), "Energy").unwrap();
        let renamed = read_after.objects.iter().find(|o| o.name == "TituloEnergia").unwrap();
        assert_eq!(renamed.strings[0], "Energia Offline");
        assert!(read_after.objects.iter().all(|o| o.name != "Text03"));

        let after_go = crate::swx::stream(&mut cfb, &format!("{}/GraphicalObject", res.screen.dir)).unwrap();
        PanelObjects::parse(&after_go).unwrap();

        // StatusFlags debe incluir la variable `xRTCSyncDone` recién enlazada.
        let db = load_tagdb(&mut cfb, 0).unwrap();
        let rtc_id = db.find_var("xRTCSyncDone").unwrap().id;
        let sf_raw = crate::swx::stream(&mut cfb, &format!("{}/StatusFlags", res.screen.dir)).unwrap();
        let sf = StatusFlags::parse(&sf_raw).unwrap();
        assert!(sf.deps.contains(&format!("(1){rtc_id}")), "StatusFlags sin (1){rtc_id}: {:?}", sf.deps);
        assert!(strings_in(&sf.tail, 0).iter().any(|d| d.starts_with("RL:")), "se conservaron las dependencias RL en tail: {:?}", strings_in(&sf.tail, 0));
        assert!(res.warnings.is_empty());

        // 3. Editar un popup del mismo proyecto.
        let all = crate::screens::list_screens(&mut cfb, 0, false);
        if let Some(pop) = all.iter().find(|s| s.group == crate::screens::POPUP) {
            let pop_objs = crate::screens::read_panel_objects(&mut cfb, 0, Some("popup"), &pop.path()).unwrap();
            if let Some(first) = pop_objs.objects.first() {
                let pop_ops: Vec<PanelEditOp> = serde_json::from_value(serde_json::json!([
                    {"op": "move", "object": first.name, "dx": 2, "dy": 2}
                ]))
                .unwrap();
                let pop_res = edit_panel_offline(&mut cfb, 0, Some("popup"), &pop.path(), &pop_ops, false).unwrap();
                assert!(pop_res.applied);
                assert_eq!(pop_res.objects[0].left, first.left + 2);
            }
        }

        // 4. Editar un panel maestro si existe.
        if let Some(mst) = all.iter().find(|s| s.group == crate::screens::MASTER) {
            let mst_objs = crate::screens::read_panel_objects(&mut cfb, 0, Some("master"), &mst.path()).unwrap();
            if let Some(first) = mst_objs.objects.first() {
                let mst_ops: Vec<PanelEditOp> = serde_json::from_value(serde_json::json!([
                    {"op": "move", "object": first.name, "dx": 1, "dy": 1}
                ]))
                .unwrap();
                let mst_res = edit_panel_offline(&mut cfb, 0, Some("master"), &mst.path(), &mst_ops, false).unwrap();
                assert!(mst_res.applied);
            }
        }

        // 5. Validación global: 0 enlaces rotos y ningún error nuevo en vdz_validate.
        let streams = crate::swx::all_streams(&mut cfb);
        let target_streams: Vec<_> = streams.into_iter().filter(|(k, _)| k.replace('\\', "/").starts_with("/Targets/Target 1/")).collect();
        let u = crate::usage::scan(&db, &target_streams);
        assert!(u.broken.is_empty(), "enlaces rotos tras edición offline: {:?}", u.broken);
        assert!(u.references["xRTCSyncDone"].iter().any(|loc| loc.contains("Panel «Energy»")), "xRTCSyncDone en Energy: {:?}", u.references.get("xRTCSyncDone"));

        let after_val = crate::vdz_validate::validate_cfb(&mut cfb, None, &crate::vdz_validate::ValidateOptions::default()).unwrap();
        assert_eq!(after_val.errors, before_val.errors, "errores nuevos en validate_cfb: {:?}", after_val.diagnostics);
    }

    #[test]
    fn offline_edit_smart_object_properties() {
        let p = std::path::Path::new(MODBUS_VDZ);
        if !p.is_file() {
            return;
        }
        let mut cfb = crate::swx::open_vdz(p).unwrap();
        let ops: Vec<PanelEditOp> = serde_json::from_value(serde_json::json!([
            {"op": "set_properties", "object": "Date_Display_3D_01", "properties": {
                "DayVariable": "MyController.DateAndTime.iGetRTCSec"
            }}
        ]))
        .unwrap();
        let res = edit_panel_offline(&mut cfb, 0, Some("base"), "DateAndTime", &ops, false).unwrap();
        assert!(res.applied);
        let so = res.objects.iter().find(|o| o.name == "Date_Display_3D_01").unwrap();
        assert!(so.variables.iter().any(|v| v == "MyController.DateAndTime.iGetRTCSec"), "{:?}", so.variables);

        let db = load_tagdb(&mut cfb, 0).unwrap();
        let streams = crate::swx::all_streams(&mut cfb);
        let target_streams: Vec<_> = streams.into_iter().filter(|(k, _)| k.replace('\\', "/").starts_with("/Targets/Target 1/")).collect();
        let u = crate::usage::scan(&db, &target_streams);
        assert!(u.broken.is_empty(), "enlaces rotos tras set_properties offline: {:?}", u.broken);
    }

    #[test]
    fn offline_insert_all_widgets_and_from_panel() {
        let p = std::path::Path::new(MODBUS_VDZ);
        if !p.is_file() {
            return;
        }
        let mut cfb = crate::swx::open_vdz(p).unwrap();
        let before_val = crate::vdz_validate::validate_cfb(&mut cfb, None, &crate::vdz_validate::ValidateOptions::default()).unwrap();

        let items: Vec<PanelInsertItem> = serde_json::from_value(serde_json::json!([
            {
                "create": {
                    "type": "switch",
                    "label": "Arranque",
                    "on_touch": [
                        {"op": "set", "variable": "xRTCSyncDone"},
                        {"op": "word_set", "variable": "MyController.DateAndTime.iGetRTCSec", "value": "5"}
                    ],
                    "on_release": [{"op": "change_panel", "panel": "Start"}],
                    "lamp": "xRTCSyncDone",
                    "on_color": "00FF00",
                    "off_color": "808080"
                },
                "visibility": "xRTCSyncDone",
                "x": 20, "y": 20, "name": "BtnOffline"
            },
            {
                "create": {
                    "type": "lamp",
                    "variable": "xRTCSyncDone",
                    "on_label": "ON",
                    "off_label": "OFF"
                },
                "x": 100, "y": 20, "name": "LampOffline"
            },
            {
                "create": {
                    "type": "numeric_display",
                    "variable": "MyController.DateAndTime.iGetRTCSec",
                    "input": true, "min": "0", "max": "59"
                },
                "x": 160, "y": 20, "name": "NumOffline"
            },
            {
                "create": {
                    "type": "string_display",
                    "variable": "sRefStringForComErrCodes",
                    "length": 16
                },
                "x": 240, "y": 20, "name": "StrOffline"
            },
            {
                "create": {"type": "text", "text": "Linea 1\nLinea 2", "color": "FFFFFF", "background": "000000"},
                "x": 20, "y": 60, "name": "TxtOffline"
            },
            {
                "create": {"type": "rectangle", "fill": "336699", "line": "FFFFFF", "corner": 4},
                "x": 20, "y": 100, "width": 80, "height": 30, "name": "RectOffline",
                "animations": [
                    {"type": "visibility", "variable": "xRTCSyncDone"},
                    {"type": "fill", "variable": "MyController.DateAndTime.iGetRTCSec", "min": 0.0, "max": 59.0}
                ]
            },
            {
                "create": {"type": "ellipse", "fill": "FF8000"},
                "x": 120, "y": 100, "name": "EllOffline"
            },
            {
                "create": {"type": "line", "end_x": 220, "end_y": 130, "arrows": "end"},
                "x": 170, "y": 100, "name": "LineOffline"
            },
            {
                "from_panel": "Energy",
                "object": "Text02",
                "x": 20, "y": 160,
                "name": "CopiaEnergy"
            }
        ]))
        .unwrap();

        // Dry run primero.
        let dry = insert_panel_offline(&mut cfb, 0, Some("base"), "Alarms", &items, None, true).unwrap();
        assert!(!dry.applied);
        assert_eq!(dry.changes.len(), 9);

        // Inserción real.
        let res = insert_panel_offline(&mut cfb, 0, Some("base"), "Alarms", &items, None, false).unwrap();
        assert!(res.applied);
        assert_eq!(res.changes.len(), 9);

        // Verificar roundtrip estricto y ObjectIDs únicos no nulos.
        let go = crate::swx::stream(&mut cfb, &format!("{}/GraphicalObject", res.screen.dir)).unwrap();
        let po = PanelObjects::parse(&go).unwrap();
        let mut oids = BTreeSet::new();
        for (_, n) in &po.objects {
            let oid = node_object_id(n);
            assert!(oid > 0, "ObjectID nulo en {}", n.name());
            assert!(oids.insert(oid), "ObjectID repetido {oid}");
        }

        // Verificar lectura offline con textos resueltos en LangTable.
        let read = crate::screens::read_panel_objects(&mut cfb, 0, Some("base"), "Alarms").unwrap();
        assert_eq!(read.objects.iter().find(|o| o.name == "BtnOffline").unwrap().strings.first().map(String::as_str), Some("Arranque"));
        let lamp_strs = &read.objects.iter().find(|o| o.name == "LampOffline").unwrap().strings;
        assert!(lamp_strs.iter().any(|s| s == "OFF") && lamp_strs.iter().any(|s| s == "ON"), "{lamp_strs:?}");
        assert_eq!(read.objects.iter().find(|o| o.name == "TxtOffline").unwrap().strings.first().map(String::as_str), Some("Linea 1\nLinea 2"));
        assert!(read.objects.iter().any(|o| o.name == "CopiaEnergy"));
        assert!(res.warnings.is_empty());
        assert!(!res.notes.is_empty());

        // Verificar usage::scan (0 enlaces rotos) y vdz_validate (0 errores nuevos).
        let db = load_tagdb(&mut cfb, 0).unwrap();
        let streams = crate::swx::all_streams(&mut cfb);
        let target_streams: Vec<_> = streams.into_iter().filter(|(k, _)| k.replace('\\', "/").starts_with("/Targets/Target 1/")).collect();
        let u = crate::usage::scan(&db, &target_streams);
        assert!(u.broken.is_empty(), "enlaces rotos tras inserción offline: {:?}", u.broken);
        assert!(u.references["xRTCSyncDone"].iter().any(|l| l.contains("Panel «Alarms» › Switch «BtnOffline»")));
        assert!(u.references["xRTCSyncDone"].iter().any(|l| l.contains("Panel «Alarms» › Lamp «LampOffline»")));
        assert!(u.references["MyController.DateAndTime.iGetRTCSec"].iter().any(|l| l.contains("Panel «Alarms» › DataDisplay «NumOffline»")));
        assert!(u.references["MyController.DateAndTime.iGetRTCSec"].iter().any(|l| l.contains("Panel «Alarms» › Rectangle «RectOffline»")));

        let after_val = crate::vdz_validate::validate_cfb(&mut cfb, None, &crate::vdz_validate::ValidateOptions::default()).unwrap();
        assert_eq!(after_val.errors, before_val.errors, "errores nuevos en validate_cfb: {:?}", after_val.diagnostics);

        // Toolchest se rechaza explícitamente en modo offline.
        let tc_item: Vec<PanelInsertItem> = serde_json::from_value(serde_json::json!([
            {"toolchest": "Demo\\Part001", "x": 10, "y": 10}
        ]))
        .unwrap();
        assert!(insert_panel_offline(&mut cfb, 0, Some("base"), "Alarms", &tc_item, None, false).unwrap_err().contains("Toolchest"));

        // Probar inserción sobre panel inicialmente vacío en `McpAlarmas.vdz`.
        let ap = std::path::Path::new(ALARMAS_VDZ);
        if ap.is_file() {
            let mut acfb = crate::swx::open_vdz(ap).unwrap();
            let simple: Vec<PanelInsertItem> = serde_json::from_value(serde_json::json!([
                {"create": {"type": "text", "text": "Hola McpAlarmas"}, "x": 10, "y": 10, "name": "Titulo1"},
                {"create": {"type": "rectangle", "fill": "00FF00"}, "x": 10, "y": 40, "name": "Caja1"}
            ]))
            .unwrap();
            let ares = insert_panel_offline(&mut acfb, 0, Some("base"), "Panel1", &simple, None, false).unwrap();
            assert!(ares.applied);
            assert_eq!(ares.objects.len(), 2);
            let aread = crate::screens::read_panel_objects(&mut acfb, 0, Some("base"), "Panel1").unwrap();
            assert_eq!(aread.objects[0].strings, ["Hola McpAlarmas"]);
        }
    }

    #[test]
    fn offline_insert_bargraph_meter_arc_polyline_polygon() {
        let p = std::path::Path::new(MODBUS_VDZ);
        if !p.is_file() {
            return;
        }
        let mut cfb = crate::swx::open_vdz(p).unwrap();
        let before_val = crate::vdz_validate::validate_cfb(&mut cfb, None, &crate::vdz_validate::ValidateOptions::default()).unwrap();

        let items: Vec<PanelInsertItem> = serde_json::from_value(serde_json::json!([
            {
                "create": {
                    "type": "bar_graph",
                    "variable": "MyController.DateAndTime.iGetRTCSec",
                    "min": "0",
                    "max": "59",
                    "direction": "right",
                    "fill_color": "00CC00",
                    "back_color": "202020",
                    "line_color": "FFFFFF",
                    "alarm_low": 10,
                    "alarm_high": 90
                },
                "x": 20, "y": 20, "width": 180, "height": 50,
                "name": "BarSec",
                "visibility": "xRTCSyncDone"
            },
            {
                "create": {
                    "type": "meter",
                    "variable": "MyController.DateAndTime.iGetRTCSec",
                    "min": "0",
                    "max": "59",
                    "start_angle": 210,
                    "end_angle": 330,
                    "needle_color": "FF0000",
                    "scale_color": "222222",
                    "back_color": "F0F0F0"
                },
                "x": 220, "y": 20, "width": 140, "height": 140,
                "name": "MeterSec"
            },
            {
                "create": {
                    "type": "arc",
                    "start_angle": 45.0,
                    "end_angle": 270.0,
                    "line_color": "00FFFF",
                    "back_color": "000000",
                    "line_width": 3.0
                },
                "x": 380, "y": 20, "width": 90, "height": 90,
                "name": "Arc01"
            },
            {
                "create": {
                    "type": "polyline",
                    "points": [[20.0, 120.0], [80.0, 160.0], [140.0, 120.0]],
                    "line_color": "FFAA00",
                    "line_width": 2.0,
                    "arrows": "end"
                },
                "x": 20, "y": 120,
                "name": "PolyLine01"
            },
            {
                "create": {
                    "type": "polygon",
                    "points": [[160.0, 120.0], [210.0, 120.0], [185.0, 170.0], [160.0, 120.0]],
                    "fill_color": "3366CC",
                    "line_color": "FFFFFF",
                    "line_width": 2.0
                },
                "x": 160, "y": 120,
                "name": "Polygon01"
            }
        ]))
        .unwrap();

        let res = insert_panel_offline(&mut cfb, 0, Some("base"), "Alarms", &items, None, false).unwrap();
        assert!(res.applied);
        assert_eq!(res.changes.len(), 5);

        // Strict PanelObjects::parse roundtrip + unique ObjectIDs + disk save_flags = 0.
        let go = crate::swx::stream(&mut cfb, &format!("{}/GraphicalObject", res.screen.dir)).unwrap();
        let po = PanelObjects::parse(&go).unwrap();
        let mut oids = BTreeSet::new();
        for (_, n) in &po.objects {
            let oid = node_object_id(n);
            assert!(oid > 0, "ObjectID nulo en {}", n.name());
            assert!(oids.insert(oid), "ObjectID repetido {oid}");
        }
        let bg_node = po.objects.iter().find(|(_, n)| n.name() == "BarSec").unwrap().1.clone();
        let bg = BarGraph::parse(bg_node.class_data()).unwrap();
        assert_eq!(bg.save_flags, 0);
        assert_eq!(bg.write(), bg_node.class_data());
        assert_eq!(bg.variable_name().as_deref(), Some("MyController.DateAndTime.iGetRTCSec"));
        assert!(bg.variable.raw.contains(":1."), "BarGraph OID resuelto: {}", bg.variable.raw);

        let m_node = po.objects.iter().find(|(_, n)| n.name() == "MeterSec").unwrap().1.clone();
        let m = Meter::parse(m_node.class_data()).unwrap();
        assert_eq!(m.save_flags, 0);
        assert_eq!(m.write(), m_node.class_data());
        assert_eq!(m.variable_name().as_deref(), Some("MyController.DateAndTime.iGetRTCSec"));
        assert!(m.variable.raw.contains(":1."), "Meter OID resuelto: {}", m.variable.raw);

        // screens::read_panel_objects sees all 5 new widgets cleanly.
        let read = crate::screens::read_panel_objects(&mut cfb, 0, Some("base"), "Alarms").unwrap();
        for (name, kind) in [
            ("BarSec", "BarGraph"),
            ("MeterSec", "Meter"),
            ("Arc01", "Arc"),
            ("PolyLine01", "Polyline"),
            ("Polygon01", "Polygon"),
        ] {
            let obj = read.objects.iter().find(|o| o.name == name).unwrap_or_else(|| panic!("falta {name}"));
            assert_eq!(obj.kind, kind, "{name}");
        }

        // StatusFlags includes the bound variable OIDs.
        let db = load_tagdb(&mut cfb, 0).unwrap();
        let sec_id = db.find_var("MyController.DateAndTime.iGetRTCSec").unwrap().id;
        let rtc_id = db.find_var("xRTCSyncDone").unwrap().id;
        let sf_raw = crate::swx::stream(&mut cfb, &format!("{}/StatusFlags", res.screen.dir)).unwrap();
        let sf = StatusFlags::parse(&sf_raw).unwrap();
        assert!(sf.deps.contains(&format!("(1){sec_id}")), "StatusFlags sin (1){sec_id}: {:?}", sf.deps);
        assert!(sf.deps.contains(&format!("(1){rtc_id}")), "StatusFlags sin (1){rtc_id}: {:?}", sf.deps);

        // usage::scan: 0 broken links and both BarGraph & Meter variable references found.
        let streams = crate::swx::all_streams(&mut cfb);
        let target_streams: Vec<_> = streams.into_iter().filter(|(k, _)| k.replace('\\', "/").starts_with("/Targets/Target 1/")).collect();
        let u = crate::usage::scan(&db, &target_streams);
        assert!(u.broken.is_empty(), "enlaces rotos tras inserción offline: {:?}", u.broken);
        assert!(
            u.references["MyController.DateAndTime.iGetRTCSec"]
                .iter()
                .any(|l| l.contains("Panel «Alarms» › BarGraph «BarSec»")),
            "{:?}",
            u.references.get("MyController.DateAndTime.iGetRTCSec")
        );
        assert!(
            u.references["MyController.DateAndTime.iGetRTCSec"]
                .iter()
                .any(|l| l.contains("Panel «Alarms» › Meter «MeterSec»")),
            "{:?}",
            u.references.get("MyController.DateAndTime.iGetRTCSec")
        );

        // vdz_validate::validate_cfb: 0 new errors.
        let after_val = crate::vdz_validate::validate_cfb(&mut cfb, None, &crate::vdz_validate::ValidateOptions::default()).unwrap();
        assert_eq!(after_val.errors, before_val.errors, "errores nuevos en validate_cfb: {:?}", after_val.diagnostics);
    }
}
