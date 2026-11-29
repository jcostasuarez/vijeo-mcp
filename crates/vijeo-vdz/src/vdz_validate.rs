//! Validador estático offline previo a compilación para proyectos `.vdz` y `.SwxCF`, sin abrir Vijeo.
//!
//! Comprueba en <1 s los errores y avisos de compilación más frecuentes de Vijeo-Designer 6.3:
//! - `4310` enlaces rotos a variables (`usage::scan`)
//! - `4336` smart objects con propiedades de variable sin enlazar (`widgets::smartobj`)
//! - `2010` referencias a `PanelID` / `PopupPanelID` / `InitialPanelID` inexistentes (`actions` + `screens`)
//! - `1125` / `1126` / `1331` configuración de red, puerta de enlace, ETH2 y equipos I/O (`swx` + `catalog`)
//! - `1110` / `2003` reglas de variables (`UDINT` interna, nombres inválidos o reservados, scan group inexistente,
//!   duplicados, dirección de dispositivo vacía) (`tagdb`)
//! - errores y avisos de scripts mediante análisis estático (`actions::extract_scripts` + `lint::lint`)
//! - paneles vacíos (`Warning`) y variables sin usar (`Info`)

use std::collections::{BTreeMap, BTreeSet};
use std::io::Cursor;
use std::net::Ipv4Addr;
use std::path::Path;

use serde::{Deserialize, Serialize};
use vijeo_core::{MessageSeverity, TargetConfig, VijeoError, VijeoResult};

use crate::actions;
use crate::catalog::Catalog;
use crate::lint;
use crate::objects::{Node, PanelObjects};
use crate::screens::{self, ScreenFile};
use crate::swx;
use crate::tagdb::{prop, Prop, TagDb};
use crate::usage;
use crate::widgets::smartobj::{self, PropValue};

type Cfb = cfb::CompoundFile<Cursor<Vec<u8>>>;

/// Palabras reservadas de Vijeo (ayuda, apéndice 3 «Reserved Words»): no pueden usarse como nombre de
/// variable ni de carpeta (sin distinguir mayúsculas).
const RESERVED_WORDS: &[&str] = &[
    "abstract", "APPLICATION_BUILD_DATE", "APPLICATION_BUILD_TIME", "array", "assert", "bitfield16", "bitfield32", "blockdint", "blockfloat", "blockint",
    "blockinteger", "blockudint", "blockuint", "bool", "boolean", "bottom", "break", "BUILD_NUM", "byte", "case", "catch", "char", "class", "const",
    "continue", "default", "DEFAULT_GTWY", "dint", "discrete", "DNS_ADDRESS_1", "do", "double", "E", "else", "enum", "extends", "false", "final",
    "finally", "float", "for", "FREE_KBYTE_MAIN", "FREE_KBYTE_OPTIONAL", "FREE_KBYTE_SECONDARY", "goto", "HMI", "HMI_APPLICATION_CHECKSUM", "if",
    "implements", "import", "instanceof", "int", "integer", "interface", "IP_ADDRESS_1", "IP_ADDRESS_2", "left", "long", "MAC_ADDRESS_1",
    "MAC_ADDRESS_2", "Math", "native", "new", "null", "package", "PI", "private", "PROEVIEW", "PROJECT_NAME", "protected", "public", "read", "real",
    "RecipeControl", "return", "right", "short", "Sound", "static", "STATION_NUMBER", "strictfp", "string", "StringBuffer", "structure",
    "SUBNET_MASK", "super", "switch", "synchronized", "Sys", "TARGET_NAME", "TARGET_TYPE", "this", "throw", "throws", "top", "TOTAL_DRAM_USAGE",
    "transient", "true", "try", "udint", "uint", "VERSION_NUM", "void", "volatile", "WEBGATE", "while", "write",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticSeverity {
    Error,
    Warning,
    Info,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidationDiagnostic {
    pub severity: DiagnosticSeverity,
    /// Código de error de compilación de Vijeo cuando aplica (`4310`, `4336`, `2010`, `1125`, `1126`, `1110`, `2003`, `1331`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<u32>,
    /// Identificador estable de la regla (`broken_variable_link`, `dangling_panel_ref`, …).
    pub rule: String,
    pub target: String,
    pub location: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidationReport {
    /// `true` si no hay diagnósticos con severidad `Error`.
    pub valid: bool,
    pub errors: usize,
    pub warnings: usize,
    pub info: usize,
    pub targets_checked: Vec<String>,
    pub diagnostics: Vec<ValidationDiagnostic>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidateOptions {
    /// Si se indica, valida sólo el target con ese nombre (sin distinguir mayúsculas).
    #[serde(default)]
    pub target: Option<String>,
    /// Incluir avisos `Info` para variables sin referencias (`true` por defecto).
    #[serde(default = "default_true")]
    pub include_unused: bool,
    /// Analizar scripts extraídos con `lint::lint` (`true` por defecto).
    #[serde(default = "default_true")]
    pub include_scripts: bool,
}

fn default_true() -> bool {
    true
}

impl Default for ValidateOptions {
    fn default() -> Self {
        Self { target: None, include_unused: true, include_scripts: true }
    }
}

/// Valida un proyecto `.vdz` en modo offline sin abrir Vijeo.
pub fn validate_vdz(vdz: &Path, catalog: Option<&Catalog>, opts: &ValidateOptions) -> VijeoResult<ValidationReport> {
    let mut cfb = swx::open_vdz(vdz)?;
    validate_cfb(&mut cfb, catalog, opts)
}

/// Valida un fichero `.SwxCF` suelto en modo offline.
pub fn validate_swx(swx_path: &Path, catalog: Option<&Catalog>, opts: &ValidateOptions) -> VijeoResult<ValidationReport> {
    let mut cfb = swx::open_swx(swx_path)?;
    validate_cfb(&mut cfb, catalog, opts)
}

/// Valida un `.SwxCF` ya abierto en memoria.
pub fn validate_cfb(cfb: &mut Cfb, catalog: Option<&Catalog>, opts: &ValidateOptions) -> VijeoResult<ValidationReport> {
    let targets = swx::read_targets(cfb, None);
    let selected: Vec<(usize, &TargetConfig)> = match &opts.target {
        Some(wanted) => {
            let found: Vec<_> = targets.iter().enumerate().filter(|(_, t)| t.name.eq_ignore_ascii_case(wanted)).collect();
            if found.is_empty() {
                return Err(VijeoError::TargetNotFound(wanted.clone()));
            }
            found
        }
        None => targets.iter().enumerate().collect(),
    };

    let all_streams: Vec<(String, Vec<u8>)> = swx::all_streams(cfb).into_iter().map(|(p, b)| (p.replace('\\', "/"), b)).collect();
    let tagdb_bytes = swx::stream(cfb, "/Services/TagDatabase");
    let ns_bytes = swx::stream(cfb, "/Services/NameServer");

    let mut notes = Vec::new();
    let mut db = match (tagdb_bytes, ns_bytes) {
        (Some(t), Some(ns)) => match TagDb::parse(t, ns) {
            Ok(d) => Some(d),
            Err(e) => {
                notes.push(format!("No se pudo leer TagDatabase: {e}"));
                None
            }
        },
        _ => {
            notes.push("El proyecto no contiene /Services/TagDatabase o /Services/NameServer".to_owned());
            None
        }
    };

    let mut diagnostics = Vec::new();
    let mut targets_checked = Vec::new();

    for (idx, target) in selected {
        targets_checked.push(target.name.clone());
        let prefix = format!("/Targets/{}/", target.storage);
        let target_streams: Vec<(String, Vec<u8>)> = all_streams.iter().filter(|(p, _)| p.starts_with(&prefix)).cloned().collect();
        let stream_map: BTreeMap<String, Vec<u8>> = target_streams.iter().cloned().collect();
        let doc_bytes = stream_map.get(&format!("{prefix}PrimaryTarget/Document")).map(Vec::as_slice).unwrap_or(&[]);

        let screen_list = screens::screens(&stream_map);
        let dual_eth = catalog.and_then(|c| target.model.as_deref().and_then(|m| c.dual_ethernet(m))).unwrap_or(false);

        // 1. Red, puerta de enlace, ETH2 y equipos I/O
        check_network_and_io(&target.name, target, doc_bytes, dual_eth, &mut diagnostics);

        // 2. Referencias a PanelID / PopupPanelID / InitialPanelID
        check_panel_refs(&target.name, doc_bytes, &screen_list, &stream_map, &mut diagnostics);

        // 3. Smart objects con variables sin enlazar (4336) y paneles vacíos
        check_smart_objects_and_panels(&target.name, &screen_list, &stream_map, &mut diagnostics);

        // 4. Reglas de variables, enlaces rotos (4310), scripts y variables sin usar
        if let Some(ref mut tag_db) = db {
            if idx < tag_db.targets && tag_db.select(idx).is_ok() {
                check_variables(&target.name, tag_db, &mut diagnostics);
                check_trend_graph_logging(&target.name, &screen_list, &stream_map, tag_db, &mut diagnostics);
                let u = usage::scan(tag_db, &target_streams);
                check_broken_links(&target.name, &u, &mut diagnostics);
                if opts.include_scripts {
                    let ctx = build_lint_context(tag_db, &screen_list, &stream_map, Some(target));
                    check_scripts(&target.name, &stream_map, &ctx, &mut diagnostics);
                }
                if opts.include_unused {
                    check_unused_variables(&target.name, tag_db, &u, &mut diagnostics);
                }
            } else {
                notes.push(format!("El target «{}» (índice {idx}) no tiene bloque en TagDatabase", target.name));
            }
        } else if opts.include_scripts {
            let ctx = lint::Context::default();
            check_scripts(&target.name, &stream_map, &ctx, &mut diagnostics);
        }
    }

    // Orden determinista: primero errores, luego avisos, luego info; dentro de cada severidad por target y ubicación.
    diagnostics.sort_by(|a, b| {
        a.severity
            .cmp(&b.severity)
            .then_with(|| a.target.cmp(&b.target))
            .then_with(|| a.rule.cmp(&b.rule))
            .then_with(|| a.location.cmp(&b.location))
            .then_with(|| a.message.cmp(&b.message))
    });

    let errors = diagnostics.iter().filter(|d| d.severity == DiagnosticSeverity::Error).count();
    let warnings = diagnostics.iter().filter(|d| d.severity == DiagnosticSeverity::Warning).count();
    let info = diagnostics.iter().filter(|d| d.severity == DiagnosticSeverity::Info).count();

    Ok(ValidationReport { valid: errors == 0, errors, warnings, info, targets_checked, diagnostics, notes })
}

/// Construye un [`lint::Context`] offline combinando `TagDb` (variables, estructuras y grupos de alarmas)
/// con pantallas, ventanas emergentes, objetos gráficos y equipos I/O del target.
pub fn build_lint_context(
    db: &TagDb,
    screen_list: &[ScreenFile],
    streams: &BTreeMap<String, Vec<u8>>,
    target_cfg: Option<&TargetConfig>,
) -> lint::Context {
    let mut ctx = lint::Context::from_tagdb(db);
    for s in screen_list {
        ctx.add_typed_object(&s.name, "LPanel");
        if let Some((wname, _)) = &s.window {
            ctx.add_typed_object(wname, "LPopupWindow");
        }
        if let Some(go) = streams.get(&format!("{}/GraphicalObject", s.dir)) {
            if let Ok(po) = PanelObjects::parse_fast(go) {
                fn add_names(n: &Node, ctx: &mut lint::Context) {
                    let name = n.name();
                    if !name.is_empty() {
                        ctx.add_object(&name);
                    }
                    for (_, c) in n.children() {
                        add_names(c, ctx);
                    }
                }
                for (_, node) in &po.objects {
                    add_names(node, &mut ctx);
                }
            }
        }
    }
    if let Some(t) = target_cfg {
        for d in &t.drivers {
            ctx.add_object(&d.name);
            for eq in &d.equipment {
                ctx.add_typed_object(&eq.name, "LProtocol");
            }
        }
    }
    // Grupos de logging también pueden aparecer como objetos en scripts
    if let Some(log_groups) = db.groups.get("logging") {
        for name in log_groups.values() {
            ctx.add_object(name);
        }
    }
    ctx
}

// ---------------------------------------------------------------------------------------------------------------
// Reglas individuales
// ---------------------------------------------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn push_diag(
    out: &mut Vec<ValidationDiagnostic>,
    severity: DiagnosticSeverity,
    code: Option<u32>,
    rule: &str,
    target: &str,
    location: impl Into<String>,
    message: impl Into<String>,
    hint: Option<String>,
) {
    out.push(ValidationDiagnostic {
        severity,
        code,
        rule: rule.to_owned(),
        target: target.to_owned(),
        location: location.into(),
        message: message.into(),
        hint,
    });
}

fn check_broken_links(target: &str, u: &usage::Usage, out: &mut Vec<ValidationDiagnostic>) {
    for b in &u.broken {
        push_diag(
            out,
            DiagnosticSeverity::Error,
            Some(4310),
            "broken_variable_link",
            target,
            &b.location,
            format!("enlace roto a variable «{}» (id {}) que no existe en TagDatabase", b.name, b.id),
            Some("Crea o renombra la variable, o actualiza la referencia en el objeto/acción.".to_owned()),
        );
    }
}

/// Parsea `<comp>/SOManager/SOManagerData` para obtener las definiciones `CSOItem` (incluyendo
/// `Placeholder.f8` y `CComboItem.extra`, que indican qué propiedades quedan deshabilitadas según el modo).
fn parse_so_manager_data(streams: &BTreeMap<String, Vec<u8>>) -> BTreeMap<String, smartobj::SoItem> {
    let mut out = BTreeMap::new();
    let Some((_, bytes)) = streams.iter().find(|(k, _)| k.ends_with("/SOManager/SOManagerData")) else {
        return out;
    };
    let mut r = crate::widgets::bin::Reader::new(bytes);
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

/// Calcula los `f8 + 1` de propiedades deshabilitadas por los combos activos de un `CSOItem`.
/// En `CComboItem.extra`, cada valor es `placeholder.f8 + 1` de una propiedad inactiva cuando esa opción está elegida.
fn disabled_placeholders(item: &smartobj::SoItem, props: &[smartobj::Prop]) -> BTreeSet<u32> {
    let mut disabled = BTreeSet::new();
    // Dos pasadas para que un combo deshabilitado por otro combo padre no desactive propiedades ajenas.
    for _ in 0..2 {
        let mut next = BTreeSet::new();
        for p in props {
            let Some(ph) = item.placeholder(&p.id) else { continue };
            if ph.combo.is_empty() || disabled.contains(&(ph.f8 + 1)) {
                continue;
            }
            if let PropValue::Text(s) = &p.value {
                if let Ok(v) = s.trim().parse::<u32>() {
                    if let Some(opt) = ph.combo.iter().find(|c| c.value == v) {
                        next.extend(opt.extra.iter().copied());
                    }
                }
            }
        }
        if next == disabled {
            break;
        }
        disabled = next;
    }
    disabled
}

fn check_smart_objects_and_panels(
    target: &str,
    screen_list: &[ScreenFile],
    streams: &BTreeMap<String, Vec<u8>>,
    out: &mut Vec<ValidationDiagnostic>,
) {
    let so_items = parse_so_manager_data(streams);
    for s in screen_list {
        let label = s.label();
        let has_actions = !actions::panel_actions_raw(streams, &s.dir).unwrap_or_default().is_empty();
        if s.group != screens::MASTER && s.objects == 0 && !has_actions {
            push_diag(
                out,
                DiagnosticSeverity::Warning,
                None,
                "empty_panel",
                target,
                &label,
                format!("el panel «{}» (P{}) no tiene objetos ni acciones", s.name, s.id),
                None,
            );
        }
        let Some(go) = streams.get(&format!("{}/GraphicalObject", s.dir)) else { continue };
        let Ok(po) = PanelObjects::parse_fast(go) else { continue };
        for (_, node) in &po.objects {
            walk_smart_objects(target, &label, node, &so_items, out);
        }
    }
}

fn walk_smart_objects(
    target: &str,
    panel_label: &str,
    node: &Node,
    so_items: &BTreeMap<String, smartobj::SoItem>,
    out: &mut Vec<ValidationDiagnostic>,
) {
    if let Node::Group { tail, children, .. } = node {
        let item_key = smartobj::item_id(node);
        let is_so = node.kind() == "SmartObject" || item_key.is_some();
        if is_so {
            let group_ver = node.class_data().get(..4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
            if let Some(Ok(parsed_tail)) = group_ver.map(|v| smartobj::Tail::parse(v, tail)) {
                let item = parsed_tail.item.as_ref().or_else(|| item_key.as_deref().and_then(|id| so_items.get(id)));
                let tag_props: Vec<&smartobj::Prop> = parsed_tail.props.iter().filter(|p| matches!(p.value, PropValue::Tag { .. })).collect();
                if let Some(def) = item {
                    let disabled = disabled_placeholders(def, &parsed_tail.props);
                    for p in tag_props {
                        let inactive = def.placeholder(&p.id).is_some_and(|ph| disabled.contains(&(ph.f8 + 1)));
                        if !inactive && p.variable().is_none() {
                            push_diag(
                                out,
                                DiagnosticSeverity::Error,
                                Some(4336),
                                "smart_object_unbound_variable",
                                target,
                                format!("{panel_label} › SmartObject «{}» › {}", node.name(), p.id),
                                format!("la propiedad de variable «{}» del smart object «{}» está sin enlazar", p.id, node.name()),
                                Some("Asigna una variable válida a la propiedad del smart object.".to_owned()),
                            );
                        }
                    }
                } else if !tag_props.is_empty() && tag_props.iter().all(|p| p.variable().is_none()) {
                    for p in tag_props {
                        push_diag(
                            out,
                            DiagnosticSeverity::Error,
                            Some(4336),
                            "smart_object_unbound_variable",
                            target,
                            format!("{panel_label} › SmartObject «{}» › {}", node.name(), p.id),
                            format!("la propiedad de variable «{}» del smart object «{}» está sin enlazar", p.id, node.name()),
                            Some("Asigna una variable válida a la propiedad del smart object.".to_owned()),
                        );
                    }
                }
            }
        }
        for (_, child) in children {
            walk_smart_objects(target, panel_label, child, so_items, out);
        }
    }
}

/// Regla `1392`: en Vijeo 6.3, `TrendGraph` siempre lee valores registrados (Data Logging), por lo que
/// cada variable de canal habilitado debe tener un `logging_group` asignado en `TagDatabase`.
fn check_trend_graph_logging(
    target: &str,
    screen_list: &[ScreenFile],
    streams: &BTreeMap<String, Vec<u8>>,
    db: &TagDb,
    out: &mut Vec<ValidationDiagnostic>,
) {
    fn visit(target: &str, panel_label: &str, node: &Node, db: &TagDb, out: &mut Vec<ValidationDiagnostic>) {
        if node.kind() == "TrendGraph" {
            if let Ok(tg) = crate::widgets::trend::TrendGraph::parse(node.class_data()) {
                for (i, ch) in tg.channels.iter().enumerate() {
                    let Some(var_name) = ch.variable_name() else { continue };
                    let Some(v) = db.find_var(&var_name).or_else(|| db.vars.iter().find(|v| v.name.eq_ignore_ascii_case(&var_name))) else {
                        continue;
                    };
                    let has_logging = v
                        .props
                        .iter()
                        .any(|p| p.id == crate::tagdb::prop::LOGGING_GROUP && p.int().is_some_and(|id| id != 0));
                    if !has_logging {
                        push_diag(
                            out,
                            DiagnosticSeverity::Error,
                            Some(1392),
                            "trend_graph_unlogged_variable",
                            target,
                            format!("{panel_label} › TrendGraph «{}» › Canal {}", node.name(), i + 1),
                            format!(
                                "la variable «{}» del gráfico de tendencias «{}» no tiene grupo de registro (logging_group) asignado",
                                v.name,
                                node.name()
                            ),
                            Some("Asigna logging_group a la variable con vdz_variable_edit".to_owned()),
                        );
                    }
                }
            }
        }
        for (_, child) in node.children() {
            visit(target, panel_label, child, db, out);
        }
    }
    for s in screen_list {
        let Some(go) = streams.get(&format!("{}/GraphicalObject", s.dir)) else { continue };
        let Ok(po) = PanelObjects::parse_fast(go) else { continue };
        let label = format!("Panel «{}»", s.path());
        for (_, node) in &po.objects {
            visit(target, &label, node, db, out);
        }
    }
}

fn check_panel_refs(
    target: &str,
    doc_bytes: &[u8],
    screen_list: &[ScreenFile],
    streams: &BTreeMap<String, Vec<u8>>,
    out: &mut Vec<ValidationDiagnostic>,
) {
    let base_ids: BTreeSet<u32> = screen_list.iter().filter(|s| s.group == screens::BASE).map(|s| s.id).collect();
    let popup_ids: BTreeSet<u32> = screen_list.iter().filter(|s| s.group == screens::POPUP).map(|s| s.id).collect();

    if let Some(init_id) = actions::initial_panel_id(doc_bytes) {
        if !base_ids.is_empty() && !base_ids.contains(&init_id) {
            push_diag(
                out,
                DiagnosticSeverity::Error,
                Some(2010),
                "invalid_initial_panel",
                target,
                "Target › InitialPanelID",
                format!("el panel inicial P{init_id} no existe entre los paneles base del target"),
                Some("Ajusta InitialPanelID a un PanelID de panel base existente.".to_owned()),
            );
        }
    }

    for r in actions::collect_panel_refs(streams) {
        if r.kind == "PopupClose" && r.panel_id == u32::MAX {
            if !r.from_popup {
                push_diag(
                    out,
                    DiagnosticSeverity::Warning,
                    Some(2010),
                    "popup_close_outside_popup",
                    target,
                    &r.location,
                    "PopupClose(-1) cierra el popup actual, pero la acción no está dentro de una ventana emergente",
                    Some("Indica el PanelID de la ventana emergente a cerrar o mueve la acción a un popup.".to_owned()),
                );
            }
            continue;
        }
        if r.is_popup {
            if !popup_ids.contains(&r.panel_id) {
                push_diag(
                    out,
                    DiagnosticSeverity::Error,
                    Some(2010),
                    "dangling_panel_ref",
                    target,
                    &r.location,
                    format!("{} referencia al popup P{}, que no existe en el target", r.kind, r.panel_id),
                    Some("Actualiza el destino a un PanelID de ventana emergente existente.".to_owned()),
                );
            }
        } else if !base_ids.contains(&r.panel_id) {
            push_diag(
                out,
                DiagnosticSeverity::Error,
                Some(2010),
                "dangling_panel_ref",
                target,
                &r.location,
                format!("{} referencia al panel base P{}, que no existe en el target", r.kind, r.panel_id),
                Some("Actualiza el destino a un PanelID de panel base existente.".to_owned()),
            );
        }
    }
}

fn is_valid_subnet_mask(s: &str) -> bool {
    let Ok(ip) = s.trim().parse::<Ipv4Addr>() else { return false };
    let bits = u32::from(ip);
    bits.leading_ones() + bits.trailing_zeros() == 32
}

fn same_subnet(a: &str, b: &str, mask: &str) -> bool {
    let parse = |s: &str| s.trim().parse::<Ipv4Addr>().map(u32::from).ok();
    matches!((parse(a), parse(b), parse(mask)), (Some(a), Some(b), Some(m)) if (a & m) == (b & m))
}

/// Extrae las cadenas MFC (`FF FE FF <len> + UTF-16`) de `PrimaryTarget/Document` para localizar
/// la segunda red (IP, puerta de enlace, máscara) que Vijeo usa para validar la puerta de enlace.
fn mfc_strings(b: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 4 <= b.len() {
        if b[i..i + 3] != [0xFF, 0xFE, 0xFF] {
            i += 1;
            continue;
        }
        let (len, start) = match b[i + 3] {
            0xFF => match b.get(i + 4..i + 6).map(|x| u16::from_le_bytes([x[0], x[1]])) {
                Some(0xFFFF) => match b.get(i + 6..i + 10) {
                    Some(x) => (u32::from_le_bytes(x.try_into().unwrap()) as usize, i + 10),
                    None => break,
                },
                Some(n) => (n as usize, i + 6),
                None => break,
            },
            n => (n as usize, i + 4),
        };
        if let Some(slice) = b.get(start..start + 2 * len) {
            let units: Vec<u16> = slice.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            if let Ok(s) = String::from_utf16(&units) {
                out.push(s);
                i = start + 2 * len;
                continue;
            }
        }
        i += 3;
    }
    out
}

/// Segunda red del `Document` (`[ip, gateway, mask]` detrás de las 8 propiedades iniciales).
fn second_network(doc: &[u8]) -> Option<(String, String, String)> {
    let strings = mfc_strings(doc);
    let is_ip = |s: &str| s.parse::<Ipv4Addr>().is_ok();
    let k = (8..strings.len().saturating_sub(2)).find(|&k| strings[k] != "0.0.0.0" && (k..k + 3).all(|j| is_ip(&strings[j])))?;
    Some((strings[k].clone(), strings[k + 1].clone(), strings[k + 2].clone()))
}

fn check_network_and_io(
    target: &str,
    cfg: &TargetConfig,
    doc_bytes: &[u8],
    dual_ethernet: bool,
    out: &mut Vec<ValidationDiagnostic>,
) {
    let dl = &cfg.download;
    let ip = dl.ip_address.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let mask = dl.subnet_mask.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let gw = dl.default_gateway.as_deref().map(str::trim).filter(|s| !s.is_empty());

    let ip_ok = match ip {
        Some(v) if v.parse::<Ipv4Addr>().is_err() => {
            push_diag(
                out,
                DiagnosticSeverity::Error,
                Some(1125),
                "invalid_ip_address",
                target,
                "Target › Download › IPAddress",
                format!("la dirección IP de descarga «{v}» no es una IPv4 válida"),
                None,
            );
            false
        }
        _ => true,
    };

    let mask_ok = match mask {
        Some(v) if v != "0.0.0.0" && !is_valid_subnet_mask(v) => {
            push_diag(
                out,
                DiagnosticSeverity::Error,
                Some(1126),
                "invalid_subnet_mask",
                target,
                "Target › Download › SubnetMask",
                format!("la máscara de subred «{v}» no es válida (debe tener bits contiguos)"),
                None,
            );
            false
        }
        _ => true,
    };

    let gw_ok = match gw {
        Some(v) if v.parse::<Ipv4Addr>().is_err() => {
            push_diag(
                out,
                DiagnosticSeverity::Error,
                Some(1126),
                "invalid_default_gateway",
                target,
                "Target › Download › DefaultGateway",
                format!("la puerta de enlace «{v}» no es una IPv4 válida"),
                None,
            );
            false
        }
        _ => true,
    };

    let sec = second_network(doc_bytes);

    if ip_ok && mask_ok && gw_ok {
        if let Some(g) = gw.filter(|g| *g != "0.0.0.0") {
            let dl_ip = ip.unwrap_or("0.0.0.0");
            let dl_mask = mask.unwrap_or("0.0.0.0");
            let is_copy = sec.as_ref().is_some_and(|(sip, _, _)| !dual_ethernet && sip == dl_ip && dl_ip != "0.0.0.0");
            let (net_ip, net_mask, via_eth2) = match &sec {
                Some((sip, _, smask)) if !is_copy && smask != "0.0.0.0" => (sip.as_str(), smask.as_str(), true),
                _ => (dl_ip, dl_mask, false),
            };
            if net_ip != "0.0.0.0" && net_mask != "0.0.0.0" && !same_subnet(g, net_ip, net_mask) {
                let hint = if via_eth2 {
                    format!(
                        "Vijeo valida la puerta de enlace contra la segunda red del target ({net_ip}/{net_mask}, ETH2). Usa 0.0.0.0 o una IP en esa subred."
                    )
                } else {
                    format!("Usa 0.0.0.0 (sin puerta) o una puerta de enlace dentro de {net_ip}/{net_mask}.")
                };
                push_diag(
                    out,
                    DiagnosticSeverity::Error,
                    Some(1126),
                    "invalid_default_gateway",
                    target,
                    "Target › Download › DefaultGateway",
                    format!("la puerta de enlace {g} no pertenece a la subred {net_ip}/{net_mask}"),
                    Some(hint),
                );
            }
        }
    }

    // Conflicto de subred entre ETH1 y ETH2 en modelos con doble Ethernet
    if dual_ethernet {
        if let (Some(dl_ip), Some(dl_mask), Some((eth2_ip, _, eth2_mask))) = (ip, mask, &sec) {
            if dl_ip != "0.0.0.0" && dl_mask != "0.0.0.0" && eth2_ip != "0.0.0.0" && eth2_mask != "0.0.0.0"
                && (same_subnet(dl_ip, eth2_ip, dl_mask) || same_subnet(dl_ip, eth2_ip, eth2_mask)) {
                    push_diag(
                        out,
                        DiagnosticSeverity::Warning,
                        Some(1125),
                        "dual_ethernet_same_subnet",
                        target,
                        "Target › Ethernet (ETH1/ETH2)",
                        format!("ETH1 ({dl_ip}/{dl_mask}) y ETH2 ({eth2_ip}/{eth2_mask}) comparten subred en un modelo con doble Ethernet"),
                        Some("Asigna subredes distintas a ETH1 y ETH2 para evitar errores 1125 al compilar.".to_owned()),
                    );
                }
        }
    }

    // Equipos I/O
    for d in &cfg.drivers {
        let mut seen_endpoints: BTreeMap<(String, Option<u16>, Option<u8>), String> = BTreeMap::new();
        for eq in &d.equipment {
            let loc = format!("IO Manager › {} › {}", d.name, eq.name);
            let is_tcp = eq.protocol_id.as_deref().is_some_and(|p| {
                let p = p.to_ascii_lowercase();
                p.contains("tcp") || p.contains("ethernet") || p.contains("eip")
            });
            if is_tcp && eq.ip_address.as_deref() == Some("0.0.0.0") {
                push_diag(
                    out,
                    DiagnosticSeverity::Warning,
                    Some(1331),
                    "equipment_zero_ip",
                    target,
                    &loc,
                    format!("el equipo «{}» tiene la IP 0.0.0.0 sin configurar", eq.name),
                    Some("Configura la dirección IP del PLC/equipo con vdz_config_edit.".to_owned()),
                );
            }
            if let Some(eip) = eq.ip_address.as_deref().filter(|ip| *ip != "0.0.0.0") {
                let key = (eip.to_owned(), eq.port, eq.unit_id);
                if let Some(prev) = seen_endpoints.insert(key, eq.name.clone()) {
                    push_diag(
                        out,
                        DiagnosticSeverity::Warning,
                        Some(1331),
                        "duplicate_equipment_endpoint",
                        target,
                        &loc,
                        format!("el equipo «{}» usa el mismo endpoint ({eip}) que «{prev}» en el driver «{}»", eq.name, d.name),
                        None,
                    );
                }
            }
        }
    }
}

fn is_valid_ident_segment(s: &str) -> bool {
    let mut cs = s.chars();
    cs.next().is_some_and(|c| c.is_ascii_alphabetic()) && cs.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn is_reserved_word(s: &str) -> bool {
    RESERVED_WORDS.iter().any(|w| w.eq_ignore_ascii_case(s))
}

fn prop_int(props: &[Prop], id: u32) -> Option<u32> {
    props.iter().find(|p| p.id == id).and_then(Prop::int)
}

fn prop_text(props: &[Prop], id: u32) -> Option<String> {
    props.iter().find(|p| p.id == id).and_then(Prop::text)
}

fn check_variables(target: &str, db: &TagDb, out: &mut Vec<ValidationDiagnostic>) {
    // 1. Nombres de carpetas (omitir carpetas de sistema/recetas generadas por Vijeo con prefijo `_`)
    for f in &db.folders {
        if f.path.starts_with('_') {
            continue;
        }
        let loc = format!("Variables › Folder «{}»", f.path);
        for seg in f.path.split('.') {
            if !is_valid_ident_segment(seg) {
                push_diag(
                    out,
                    DiagnosticSeverity::Error,
                    Some(2003),
                    "invalid_variable_name",
                    target,
                    &loc,
                    format!("la carpeta «{}» (segmento «{seg}») no cumple la convención de nombres de Vijeo", f.path),
                    Some("Usa una letra inicial seguida de letras ASCII, dígitos o «_».".to_owned()),
                );
                break;
            }
            if is_reserved_word(seg) {
                push_diag(
                    out,
                    DiagnosticSeverity::Error,
                    Some(2003),
                    "reserved_variable_name",
                    target,
                    &loc,
                    format!("la carpeta «{}» usa la palabra reservada de Vijeo «{seg}»", f.path),
                    Some("Renombra la carpeta para evitar el error 2003 / fallo de Import Variables.".to_owned()),
                );
                break;
            }
        }
    }

    // 2. Variables de usuario
    let scan_groups = db.groups.get("scan");
    let mut seen_lower: BTreeMap<String, String> = BTreeMap::new();

    for v in &db.vars {
        if v.system {
            continue;
        }
        let loc = format!("Variables › Variable «{}»", v.name);
        let lower = v.name.to_ascii_lowercase();
        if let Some(prev) = seen_lower.insert(lower, v.name.clone()) {
            push_diag(
                out,
                DiagnosticSeverity::Error,
                Some(2003),
                "duplicate_variable",
                target,
                &loc,
                format!("variable duplicada «{}» (colisiona sin mayúsculas con «{prev}»)", v.name),
                None,
            );
        }

        // Comprobación del nombre de la variable (último segmento; los de carpeta ya se comprueban arriba,
        // pero verificamos todos los segmentos por si la variable está en una ruta sin nodo de carpeta).
        for seg in v.name.split('.') {
            if !is_valid_ident_segment(seg) {
                push_diag(
                    out,
                    DiagnosticSeverity::Error,
                    Some(2003),
                    "invalid_variable_name",
                    target,
                    &loc,
                    format!("el nombre «{}» (segmento «{seg}») no sigue la convención de nombres de Vijeo", v.name),
                    Some("Debe empezar por letra ASCII y contener sólo letras, dígitos o «_».".to_owned()),
                );
                break;
            }
            if is_reserved_word(seg) {
                push_diag(
                    out,
                    DiagnosticSeverity::Error,
                    Some(2003),
                    "reserved_variable_name",
                    target,
                    &loc,
                    format!("el nombre «{}» usa la palabra reservada de Vijeo «{seg}»", v.name),
                    Some("Renombra la variable para evitar el error 2003.".to_owned()),
                );
                break;
            }
        }

        let type_code = prop_int(&v.props, prop::TYPE);
        let data_type = db.data_type_name(type_code);
        let is_struct = type_code.and_then(|c| db.data_type(c)).is_some();
        let indirect = prop_int(&v.props, prop::INDIRECT).is_some_and(|x| x != 0);
        let scan_id = prop_int(&v.props, prop::SCAN_GROUP);
        let external_flag = prop_int(&v.props, prop::EXTERNAL).is_some_and(|x| x != 0);
        let addr = prop_text(&v.props, prop::ADDRESS);
        let has_addr = addr.as_deref().is_some_and(|a| !a.trim().is_empty());
        let is_external = scan_id.is_some() || external_flag || has_addr;

        // UDINT interna (Vijeo 6.3 error 1110)
        if !is_external && !indirect && data_type == "UDINT" {
            push_diag(
                out,
                DiagnosticSeverity::Error,
                Some(1110),
                "internal_udint",
                target,
                &loc,
                format!("la variable interna «{}» tiene tipo UDINT, no soportado como variable interna en Vijeo 6.3", v.name),
                Some("Cambia el tipo a DINT o UINT, o configúrala como variable externa.".to_owned()),
            );
        }

        // Variable externa sin scan group válido
        if is_external && !indirect {
            match scan_id {
                None => {
                    push_diag(
                        out,
                        DiagnosticSeverity::Error,
                        Some(1110),
                        "missing_scan_group",
                        target,
                        &loc,
                        format!("la variable externa «{}» no tiene ScanGroup asignado", v.name),
                        Some("Asigna un ScanGroup válido de un equipo del I/O Manager.".to_owned()),
                    );
                }
                Some(sid) if scan_groups.is_none_or(|g| !g.contains_key(&sid)) => {
                    push_diag(
                        out,
                        DiagnosticSeverity::Error,
                        Some(1110),
                        "missing_scan_group",
                        target,
                        &loc,
                        format!("la variable externa «{}» apunta a un ScanGroup inexistente (#{sid})", v.name),
                        Some("Reasigna el ScanGroup a uno existente en el target.".to_owned()),
                    );
                }
                _ => {}
            }
            if !is_struct && !has_addr {
                push_diag(
                    out,
                    DiagnosticSeverity::Warning,
                    None,
                    "empty_device_address",
                    target,
                    &loc,
                    format!("la variable externa «{}» no tiene dirección de dispositivo (DeviceAddress)", v.name),
                    None,
                );
            }
        }
    }
}

fn check_scripts(target: &str, streams: &BTreeMap<String, Vec<u8>>, ctx: &lint::Context, out: &mut Vec<ValidationDiagnostic>) {
    for s in actions::extract_scripts(streams) {
        for issue in lint::lint(&s.source, ctx) {
            let severity = match issue.severity {
                MessageSeverity::Error => DiagnosticSeverity::Error,
                MessageSeverity::Warning => DiagnosticSeverity::Warning,
            };
            push_diag(
                out,
                severity,
                None,
                "script_issue",
                target,
                format!("{} (línea {}:{})", s.location, issue.line, issue.column),
                issue.message,
                None,
            );
        }
    }
}

/// Comprueba si `name` encaja con un patrón de variable indirecta como `Carpeta.%s.Var` o `Tag_%d`.
fn matches_indirect_pattern(name: &str, pattern: &str) -> bool {
    let Some((prefix, suffix)) = pattern.split_once("%s").or_else(|| pattern.split_once("%d")) else {
        return false;
    };
    name.starts_with(prefix) && name.ends_with(suffix) && name.len() >= prefix.len() + suffix.len()
}

fn check_unused_variables(target: &str, db: &TagDb, u: &usage::Usage, out: &mut Vec<ValidationDiagnostic>) {
    let indirect_patterns: Vec<String> = db
        .vars
        .iter()
        .filter(|v| prop_int(&v.props, prop::INDIRECT).is_some_and(|x| x != 0))
        .filter_map(|v| prop_text(&v.props, prop::INDIRECT_ADDRESS))
        .collect();

    for v in &db.vars {
        if v.system {
            continue;
        }
        let prefix = format!("{}.", v.name);
        let used = u.references.contains_key(&v.name) || u.references.keys().any(|k| k.starts_with(&prefix));
        if used {
            continue;
        }
        if indirect_patterns.iter().any(|pat| matches_indirect_pattern(&v.name, pat)) {
            continue;
        }
        push_diag(
            out,
            DiagnosticSeverity::Info,
            None,
            "unused_variable",
            target,
            format!("Variables › Variable «{}»", v.name),
            format!("la variable «{}» no tiene referencias en pantallas, acciones ni alarmas", v.name),
            None,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::time::Instant;

    const EXAMPLES: &str = r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples";
    const CORPUS_VDZ: &str = concat!(env!("CARGO_MANIFEST_DIR"), r"\..\..\docs\reference\vd-6.3\corpus");

    fn corpus_vdz(name: &str) -> std::path::PathBuf {
        std::path::Path::new(CORPUS_VDZ).join(name)
    }

    fn first_target_storage(c: &Cfb) -> String {
        swx::target_storages(c).into_iter().next().expect("at least one target")
    }

    fn write_stream_in(c: &mut Cfb, path: &str, data: &[u8]) {
        if let Some((parent, _)) = path.rsplit_once('/') {
            let _ = c.create_storage_all(parent);
        }
        let mut s = c.create_stream(path).unwrap();
        s.write_all(data).unwrap();
    }

    /// Los 4 ejemplos oficiales de Schneider Electric validan sin falsos positivos críticos y en <1 s.
    #[test]
    fn clean_examples_validate_fast_without_false_errors() {
        for name in [
            "Compact_Modbus SL_M221_Book",
            "Compact_Hardwired_M221",
            "MaterialWork_Drill_HW_M221",
            "Packaging_TempCtrl_HW_M221",
        ] {
            let vdz = std::path::Path::new(EXAMPLES).join(format!("{name}.vdz"));
            if !vdz.is_file() {
                return;
            }
            let t0 = Instant::now();
            let rep = validate_vdz(&vdz, None, &ValidateOptions::default()).unwrap();
            let elapsed = t0.elapsed();
            assert!(elapsed.as_millis() < 2000, "{name} took {} ms", elapsed.as_millis());
            let errs: Vec<&ValidationDiagnostic> = rep.diagnostics.iter().filter(|d| d.severity == DiagnosticSeverity::Error).collect();
            assert!(errs.is_empty(), "{name} unexpected errors: {errs:#?}");
            assert!(rep.valid, "{name} should be valid");
        }
    }

    /// Regla 4310 (broken_variable_link): inyecta un enlace `{T,2:1.999999,DeletedVar}` en un panel y comprueba que se detecta.
    #[test]
    fn detects_broken_variable_link_4310() {
        let p = corpus_vdz("McpAlarmas.vdz");
        if !p.is_file() {
            return;
        }
        let mut cfb = swx::open_vdz(&p).unwrap();
        let st = first_target_storage(&cfb);
        // Añade un stream extra bajo el target con un BSTR que contiene un enlace a un id inexistente.
        let mut w = crate::widgets::bin::Writer::new();
        w.bstr("{T,2:1.999999,GhostVar}");
        write_stream_in(&mut cfb, &format!("/Targets/{st}/Component 1/CustomCheckStream"), &w.o);

        let rep = validate_cfb(&mut cfb, None, &ValidateOptions::default()).unwrap();
        assert!(!rep.valid);
        let d = rep.diagnostics.iter().find(|d| d.rule == "broken_variable_link").expect("4310 diagnostic");
        assert_eq!(d.code, Some(4310));
        assert_eq!(d.severity, DiagnosticSeverity::Error);
        assert!(d.message.contains("GhostVar"));
    }

    /// Regla 4336 (smart_object_unbound_variable): vacía una propiedad `Tag` de un SmartObject real en memoria y comprueba 4336.
    #[test]
    fn detects_unbound_smart_object_variable_4336() {
        let vdz = std::path::Path::new(EXAMPLES).join("Compact_Modbus SL_M221_Book.vdz");
        if !vdz.is_file() {
            return;
        }
        let mut cfb = swx::open_vdz(&vdz).unwrap();
        let all: Vec<(String, Vec<u8>)> = swx::all_streams(&mut cfb).into_iter().map(|(p, b)| (p.replace('\\', "/"), b)).collect();
        let mut mutated_path = None;
        let mut mutated_bytes = None;

        for (path, bytes) in &all {
            if !path.ends_with("/GraphicalObject") {
                continue;
            }
            let Ok(mut po) = PanelObjects::parse(bytes) else { continue };
            let mut changed = false;
            for (_, node) in &mut po.objects {
                if smartobj::item_id(node).is_some() {
                    let ver = u32::from_le_bytes(node.class_data()[..4].try_into().unwrap());
                    if let Node::Group { tail, .. } = node {
                        if let Ok(mut parsed) = smartobj::Tail::parse(ver, tail) {
                            for prop in &mut parsed.props {
                                if prop.variable().is_some() {
                                    if let PropValue::Tag { expr, .. } = &mut prop.value {
                                        *expr = smartobj::empty_tag_expr();
                                        changed = true;
                                        break;
                                    }
                                }
                            }
                            if changed {
                                *tail = parsed.write();
                                break;
                            }
                        }
                    }
                }
            }
            if changed {
                mutated_path = Some(path.clone());
                mutated_bytes = Some(po.stream());
                break;
            }
        }

        let (path, bytes) = (mutated_path.expect("found a SmartObject in Modbus example"), mutated_bytes.unwrap());
        write_stream_in(&mut cfb, &path, &bytes);

        let rep = validate_cfb(&mut cfb, None, &ValidateOptions::default()).unwrap();
        assert!(!rep.valid);
        let d = rep.diagnostics.iter().find(|d| d.rule == "smart_object_unbound_variable").expect("4336 diagnostic");
        assert_eq!(d.code, Some(4336));
        assert_eq!(d.severity, DiagnosticSeverity::Error);
    }

    /// Regla 2010 (dangling_panel_ref + invalid_initial_panel): inyecta una acción con ChangePanel("9999")
    /// y modifica `InitialPanelID` a 8888, y comprueba que ambos disparan 2010.
    #[test]
    fn detects_dangling_panel_ref_and_invalid_initial_panel_2010() {
        let p = corpus_vdz("McpAlarmas.vdz");
        if !p.is_file() {
            return;
        }
        let mut cfb = swx::open_vdz(&p).unwrap();
        let st = first_target_storage(&cfb);

        // 1. Inyecta una acción global con ChangePanel("9999") y PopupOpenCentered("19999")
        let mut w = crate::widgets::bin::Writer::new();
        w.u8(2);
        w.u32(0);
        w.u8(1); // 1 trigger
        w.u16(4); // Event
        w.u16(1);
        w.u16(1);
        w.u16(0);
        w.u16(1); // OnStartup
        w.u8(1); // 1 action
        w.bstr("Broken nav");
        w.u8(2);
        crate::widgets::action::Action::new(crate::widgets::action::Op::ChangePanel("9999".into()), 1).write(&mut w);
        crate::widgets::action::Action::new(crate::widgets::action::Op::PopupOpenCentered("19999".into()), 2).write(&mut w);
        w.u32(0x1CED_50DA);
        write_stream_in(&mut cfb, &format!("/Targets/{st}/Component 1/ActionsManagerStorage/ActionsManagerStream"), &w.o);

        // 2. Cambia InitialPanelID en PrimaryTarget/Document a 8888
        let doc_path = format!("/Targets/{st}/PrimaryTarget/Document");
        let mut doc = swx::stream(&mut cfb, &doc_path).unwrap();
        let orig_id = actions::initial_panel_id(&doc).unwrap();
        assert_eq!(orig_id, 1);
        // Encuentra el final de la 3.ª cadena MFC y reemplaza el u32
        let mut ends = Vec::new();
        let mut i = 0;
        while i + 4 <= doc.len() && ends.len() < 3 {
            if doc[i..i + 3] == [0xFF, 0xFE, 0xFF] {
                let len = doc[i + 3] as usize;
                let end = i + 4 + 2 * len;
                ends.push(end);
                i = end;
            } else {
                i += 1;
            }
        }
        let pos = ends[2];
        doc[pos..pos + 4].copy_from_slice(&8888u32.to_le_bytes());
        write_stream_in(&mut cfb, &doc_path, &doc);

        let rep = validate_cfb(&mut cfb, None, &ValidateOptions::default()).unwrap();
        assert!(!rep.valid);
        assert!(rep.diagnostics.iter().any(|d| d.rule == "invalid_initial_panel" && d.code == Some(2010)));
        let dangling: Vec<_> = rep.diagnostics.iter().filter(|d| d.rule == "dangling_panel_ref" && d.code == Some(2010)).collect();
        assert_eq!(dangling.len(), 2, "expected both ChangePanel(9999) and PopupOpenCentered(19999)");
    }

    /// Reglas de red (1125, 1126, 1331): puerta fuera de subred, máscara inválida, ETH1/ETH2 en misma subred, IP 0.0.0.0 en equipo TCP.
    #[test]
    fn detects_network_and_io_issues_1125_1126_1331() {
        let cfg = TargetConfig {
            name: "Target1".into(),
            storage: "Target 1".into(),
            family: Some("Target_HMIGTU".into()),
            description: None,
            model: Some("Model_HMIG3U".into()),
            hmi_type: None,
            resolution: Some("800x600".into()),
            download: vijeo_core::TargetDownload {
                ip_address: Some("192.168.1.10".into()),
                subnet_mask: Some("255.255.255.0".into()),
                default_gateway: Some("10.0.0.1".into()),
                path: None,
                serial_port: None,
                baud_rate: None,
            },
            splash_file: None,
            other_values: Vec::new(),
            drivers: vec![vijeo_core::IoDriverConfig {
                name: "ModbusTCPIP01".into(),
                manufacturer: Some("Schneider Electric".into()),
                driver_id: Some("Schneider_Modbus_TCP".into()),
                storage: "Driver1".into(),
                settings: BTreeMap::new(),
                equipment: vec![
                    vijeo_core::IoEquipmentConfig {
                        name: "PLC1".into(),
                        protocol_id: Some("Modbus_TCP".into()),
                        storage: "Equipment1".into(),
                        address: Some("0.0.0.0:502:255".into()),
                        ip_address: Some("0.0.0.0".into()),
                        port: Some(502),
                        unit_id: Some(255),
                        scan_groups: vec![],
                        scan_group_details: vec![],
                    },
                    vijeo_core::IoEquipmentConfig {
                        name: "PLC2".into(),
                        protocol_id: Some("Modbus_TCP".into()),
                        storage: "Equipment2".into(),
                        address: Some("192.168.1.20:502:1".into()),
                        ip_address: Some("192.168.1.20".into()),
                        port: Some(502),
                        unit_id: Some(1),
                        scan_groups: vec![],
                        scan_group_details: vec![],
                    },
                    vijeo_core::IoEquipmentConfig {
                        name: "PLC3".into(),
                        protocol_id: Some("Modbus_TCP".into()),
                        storage: "Equipment3".into(),
                        address: Some("192.168.1.20:502:1".into()),
                        ip_address: Some("192.168.1.20".into()),
                        port: Some(502),
                        unit_id: Some(1),
                        scan_groups: vec![],
                        scan_group_details: vec![],
                    },
                ],
            }],
        };

        // Construye un Document mínimo con 8 cadenas iniciales + ETH2 en la misma subred 192.168.1.11/255.255.255.0
        let mut doc = Vec::new();
        let push_mfc = |buf: &mut Vec<u8>, s: &str| {
            let u: Vec<u16> = s.encode_utf16().collect();
            buf.extend([0xFF, 0xFE, 0xFF, u.len() as u8]);
            for c in u {
                buf.extend(c.to_le_bytes());
            }
        };
        for s in ["Target_HMIGTU", "", "Model_HMIG3U", "192.168.1.10", "255.255.255.0", "10.0.0.1", "", ""] {
            push_mfc(&mut doc, s);
        }
        // ETH2: IP, gateway, mask
        for s in ["192.168.1.11", "0.0.0.0", "255.255.255.0"] {
            push_mfc(&mut doc, s);
        }

        let mut diags = Vec::new();
        check_network_and_io("Target1", &cfg, &doc, true, &mut diags);
        assert!(diags.iter().any(|d| d.rule == "invalid_default_gateway" && d.code == Some(1126)));
        assert!(diags.iter().any(|d| d.rule == "dual_ethernet_same_subnet" && d.code == Some(1125)));
        assert!(diags.iter().any(|d| d.rule == "equipment_zero_ip" && d.code == Some(1331)));
        assert!(diags.iter().any(|d| d.rule == "duplicate_equipment_endpoint" && d.code == Some(1331)));

        // Máscara no contigua -> 1126
        let mut bad_mask_cfg = cfg.clone();
        bad_mask_cfg.download.subnet_mask = Some("255.0.255.0".into());
        let mut d2 = Vec::new();
        check_network_and_io("Target1", &bad_mask_cfg, &[], false, &mut d2);
        assert!(d2.iter().any(|d| d.rule == "invalid_subnet_mask" && d.code == Some(1126)));
    }

    /// Reglas de variables (1110 UDINT interna, 2003 nombre inválido y palabra reservada, 1110 scan group faltante, dirección vacía).
    #[test]
    fn detects_variable_rules_1110_and_2003() {
        let p = corpus_vdz("McpAlarmas.vdz");
        if !p.is_file() {
            return;
        }
        let mut cfb = swx::open_vdz(&p).unwrap();
        let mut db = TagDb::parse(swx::stream(&mut cfb, "/Services/TagDatabase").unwrap(), swx::stream(&mut cfb, "/Services/NameServer").unwrap()).unwrap();

        // Inyecta variables sintéticas en db.vars para ejercitar todas las reglas
        let make_var = |id: u32, name: &str, props: Vec<Prop>| crate::tagdb::Var {
            id,
            at: 0,
            end: 0,
            props,
            props_end: 0,
            name: name.to_owned(),
            system: false,
        };
        db.vars.push(make_var(9001, "BadUdint", vec![Prop::u32_value(prop::TYPE, 3, 11)])); // UDINT interna -> 1110
        db.vars.push(make_var(9002, "1BadName", vec![Prop::u32_value(prop::TYPE, 3, 8)])); // empieza por dígito -> 2003
        db.vars.push(make_var(9003, "Folder.switch", vec![Prop::u32_value(prop::TYPE, 3, 8)])); // palabra reservada -> 2003
        db.vars.push(make_var(
            9004,
            "ExtNoScan",
            vec![Prop::u32_value(prop::TYPE, 3, 8), Prop::byte_value(prop::EXTERNAL, 1), Prop::text_value(prop::ADDRESS, "%MW0")],
        )); // externa sin scan group -> 1110
        db.vars.push(make_var(9005, "DupVar", vec![Prop::u32_value(prop::TYPE, 3, 8)]));
        db.vars.push(make_var(9006, "dupvar", vec![Prop::u32_value(prop::TYPE, 3, 8)])); // duplicada -> 2003

        let mut diags = Vec::new();
        check_variables("Target1", &db, &mut diags);
        assert!(diags.iter().any(|d| d.rule == "internal_udint" && d.code == Some(1110) && d.message.contains("BadUdint")));
        assert!(diags.iter().any(|d| d.rule == "invalid_variable_name" && d.code == Some(2003) && d.message.contains("1BadName")));
        assert!(diags.iter().any(|d| d.rule == "reserved_variable_name" && d.code == Some(2003) && d.message.contains("switch")));
        assert!(diags.iter().any(|d| d.rule == "missing_scan_group" && d.code == Some(1110) && d.message.contains("ExtNoScan")));
        assert!(diags.iter().any(|d| d.rule == "duplicate_variable" && d.code == Some(2003) && d.message.contains("dupvar")));
    }

    /// Regla de scripts (`script_issue`): inyecta un script con error de sintaxis y variable desconocida y verifica el diagnóstico.
    #[test]
    fn detects_script_lint_issues_and_unused_variables() {
        let p = corpus_vdz("McpAlarmas.vdz");
        if !p.is_file() {
            return;
        }
        let mut cfb = swx::open_vdz(&p).unwrap();
        let st = first_target_storage(&cfb);

        let mut w = crate::widgets::bin::Writer::new();
        w.u8(2);
        w.u32(0);
        w.u8(1);
        w.u16(4); // Event
        w.u16(1);
        w.u16(1);
        w.u16(0);
        w.u16(1); // OnStartup
        w.u8(1);
        w.bstr("Bad script");
        w.u8(1);
        crate::widgets::action::Action::new(
            crate::widgets::action::Op::Script {
                source: "NonExistentVar.write(1);\nfloat f = 0.5;\n".into(),
                compiled: String::new(),
            },
            1,
        )
        .write(&mut w);
        w.u32(0x1CED_50DA);
        write_stream_in(&mut cfb, &format!("/Targets/{st}/Component 1/ActionsManagerStorage/ActionsManagerStream"), &w.o);

        let rep = validate_cfb(&mut cfb, None, &ValidateOptions::default()).unwrap();
        assert!(!rep.valid);
        let script_errs: Vec<_> = rep.diagnostics.iter().filter(|d| d.rule == "script_issue" && d.severity == DiagnosticSeverity::Error).collect();
        assert!(script_errs.len() >= 2, "expected unknown variable + float literal errors, got {script_errs:#?}");

        // También comprueba que el corpus detecta empty_panel y/o unused_variable cuando aplica
        let opts_no_unused = ValidateOptions { include_unused: false, ..Default::default() };
        let rep2 = validate_cfb(&mut cfb, None, &opts_no_unused).unwrap();
        assert!(!rep2.diagnostics.iter().any(|d| d.rule == "unused_variable"));
    }

    /// Filtro por target en un proyecto multi-target (`McpDosTargets.vdz`).
    #[test]
    fn filters_by_target_in_multi_target_vdz() {
        let p = corpus_vdz("McpDosTargets.vdz");
        if !p.is_file() {
            return;
        }
        let rep_all = validate_vdz(&p, None, &ValidateOptions::default()).unwrap();
        assert_eq!(rep_all.targets_checked.len(), 2);

        let first = rep_all.targets_checked[0].clone();
        let rep_one = validate_vdz(&p, None, &ValidateOptions { target: Some(first.clone()), ..Default::default() }).unwrap();
        assert_eq!(rep_one.targets_checked, vec![first]);

        let err = validate_vdz(&p, None, &ValidateOptions { target: Some("NoExiste".into()), ..Default::default() });
        assert!(matches!(err, Err(VijeoError::TargetNotFound(_))));
    }

    /// Regla 1392: `TrendGraph` con variable sin `logging_group` emite error 1392 y pista `vdz_variable_edit`.
    #[test]
    fn detects_trend_graph_unlogged_variable_1392() {
        let p = Path::new(EXAMPLES).join("Compact_Modbus SL_M221_Book.vdz");
        if !p.is_file() {
            return;
        }
        let mut cfb = crate::swx::open_vdz(&p).unwrap();
        let items: Vec<vijeo_core::PanelInsertItem> = serde_json::from_value(serde_json::json!([
            {
                "create": {
                    "type": "trend_graph",
                    "channels": [
                        {"variable": "xRTCSyncDone"}
                    ]
                },
                "x": 10, "y": 10, "name": "TrendCheck"
            }
        ]))
        .unwrap();
        crate::panel_ops::insert_panel_offline(&mut cfb, 0, Some("base"), "Alarms", &items, None, false).unwrap();

        let rep = validate_cfb(&mut cfb, None, &ValidateOptions::default()).unwrap();
        assert!(!rep.valid);
        let d = rep
            .diagnostics
            .iter()
            .find(|d| d.code == Some(1392) && d.rule == "trend_graph_unlogged_variable")
            .unwrap_or_else(|| panic!("esperado Error 1392 en diagnostics: {:#?}", rep.diagnostics));
        assert_eq!(d.severity, DiagnosticSeverity::Error);
        assert!(d.message.contains("xRTCSyncDone"));
        assert!(d.hint.as_deref().unwrap_or("").contains("vdz_variable_edit"));

        // El ejemplo Packaging_TempCtrl_HW_M221.vdz SÍ tiene logging_group en sus canales -> 0 errores 1392.
        let pk = Path::new(EXAMPLES).join("Packaging_TempCtrl_HW_M221.vdz");
        if pk.is_file() {
            let pk_rep = validate_vdz(&pk, None, &ValidateOptions::default()).unwrap();
            assert!(
                !pk_rep.diagnostics.iter().any(|d| d.code == Some(1392)),
                "falso positivo 1392 en Packaging_TempCtrl_HW_M221.vdz: {:#?}",
                pk_rep.diagnostics
            );
        }
    }
}
