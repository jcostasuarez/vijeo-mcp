//! Operaciones de ciclo de vida de proyectos, targets, compilación y catálogo en `Vd63Backend`.

use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Instant;

use vijeo_core::*;

use crate::ui_project::{self, NewEquipment, UiProject};
use crate::{drivers, probe, screens, swx, validate, vxml};

use super::panel_ui::panel_path;
use super::{build_result, check_vdz_input, select_target, temp_dir, Instance, Vd63Backend};

impl Vd63Backend {
    /// Prueba un modelo: crea un proyecto con él si no hay ninguno (`project`), o le añade un target y lo
    /// borra. Tras un error que no sea del modelo, el proyecto se descarta: puede haber quedado a medias.
    fn probe_one(&self, project: &mut Option<Arc<Instance>>, m: &ModelInfo) -> ModelProbe {
        const PROJECT: &str = "MCP_PROBE";
        const BASE: &str = "Base";
        const TRIAL: &str = "Prueba";
        let resolved = ResolvedModel { model: m.clone(), hmi_type: m.hmi_type.clone() };
        let t0 = Instant::now();
        let r = match project.clone() {
            None => self.launch_new(PROJECT, BASE, &resolved).map(|inst| *project = Some(inst)),
            Some(inst) => self.add_resolved(&inst, TRIAL, &resolved).and_then(|_| {
                // Si no se puede borrar, el modelo sí se creó: sólo se descarta el proyecto.
                if let Err(e) = inst.with_ui("borrar el target de prueba", |u| u.delete_target(TRIAL)) {
                    tracing::warn!(model = %m.internal_name, "no se pudo borrar el target de prueba: {e}");
                    self.discard(&inst);
                    *project = None;
                }
                Ok(())
            }),
        };
        let (outcome, detail) = match r {
            Ok(()) => (ProbeOutcome::Created, None),
            // Vijeo no ofrece el modelo, crea otro o lo rechaza con un aviso.
            Err(e @ (VijeoError::InvalidArgument { .. } | VijeoError::ModalDialog { .. })) => {
                if matches!(e, VijeoError::ModalDialog { .. }) {
                    self.drop_probe_project(project);
                }
                (ProbeOutcome::Rejected, Some(e.to_string()))
            }
            Err(e) => {
                self.drop_probe_project(project);
                (ProbeOutcome::Failed, Some(e.to_string()))
            }
        };
        ModelProbe { internal_name: m.internal_name.clone(), hmi_type: m.hmi_type.clone(), outcome, detail, duration_ms: t0.elapsed().as_millis() as u64 }
    }

    fn drop_probe_project(&self, project: &mut Option<Arc<Instance>>) {
        if let Some(inst) = project.take() {
            self.discard(&inst);
        }
    }

    fn build_open(&self, p: ProjectId, target: Option<&str>) -> VijeoResult<BuildResult> {
        self.require(Capability::Build)?;
        let inst = self.get(p)?;
        if let Some(t) = target {
            select_target(self.targets_of(&inst)?, Some(t))?;
        }
        let t0 = Instant::now();
        report_progress(1, 2, "Compilando en Vijeo-Designer...");
        // Build All: los mensajes de un target se separan por su sección en la salida.
        let lines = inst.with_ui("Build All", |u| u.build())?;
        report_progress(2, 2, "Compilación terminada");
        Ok(build_result(&lines, target, t0.elapsed().as_millis() as u64, Vec::new()))
    }
}

impl ProjectOps for Vd63Backend {
    fn new_project(&self, name: &str, save_as: &Path, overwrite: bool, target: &str, model: &ModelSelector) -> VijeoResult<ProjectInfo> {
        self.require(Capability::ProjectLifecycle)?;
        self.require(Capability::TargetManage)?;
        validate::name("name", name)?;
        validate::name("target.name", target)?;
        let dest = validate::vdz_path("save_as", save_as, &self.protected)?;
        if dest.exists() && !overwrite {
            return Err(VijeoError::invalid("save_as", format!("{} ya existe (usa overwrite=true para reemplazarlo)", dest.display())));
        }
        if !dest.parent().is_some_and(Path::is_dir) {
            return Err(VijeoError::invalid("save_as", "la carpeta de destino no existe"));
        }
        let resolved = self.catalog_ref()?.resolve(model)?;
        report_progress(1, 3, "Creando proyecto en Vijeo-Designer...");
        let inst = self.launch_new(name, target, &resolved)?;
        report_progress(2, 3, "Empaquetando .vdz...");
        let finish = (|| {
            inst.with_ui("project_save", |u| u.package(&dest, name))?;
            self.swx_cache.invalidate(&dest);
            *inst.path.lock().unwrap_or_else(|e| e.into_inner()) = Some(dest.clone());
            Ok(())
        })();
        if let Err(e) = finish {
            self.discard(&inst);
            return Err(e);
        }
        report_progress(3, 3, "Proyecto creado");
        let mut info = self.info_of(&inst)?;
        info.notes = saved_notes(&dest, name);
        info.notes.push(
            "queda abierto en el MCP (copia de trabajo temporal Vijeo-Manager\\MCP_TMP_*, que en la lista de Vijeo sale con ese nombre y se borra con project_close)".into(),
        );
        Ok(info)
    }

    fn open(&self, vdz: &Path) -> VijeoResult<ProjectInfo> {
        self.require(Capability::ProjectLifecycle)?;
        let path = validate::vdz_path("path", vdz, &self.protected)?;
        if !path.is_file() {
            return Err(VijeoError::invalid("path", format!("{} no existe", path.display())));
        }
        let name = swx::project_name(&path)?;
        report_progress(1, 3, "Abriendo proyecto en Vijeo-Designer...");
        let (frame, ws, src) = (self.inst.frame_dir.clone(), self.workspace.clone(), path.clone());
        let inst = self.launch(Some(path), name, |work, temp, t| UiProject::open(&frame, &ws, &src, work, temp, t))?;
        report_progress(2, 3, "Leyendo targets del proyecto...");
        let mut info = self.info_of(&inst)?;
        info.notes = inst.with_ui("project_open", |u| Ok(u.notes().to_vec()))?;
        report_progress(3, 3, "Proyecto abierto");
        Ok(info)
    }

    fn save(&self, p: ProjectId, to: Option<&Path>, overwrite: bool) -> VijeoResult<ProjectInfo> {
        self.require(Capability::ProjectLifecycle)?;
        let inst = self.get(p)?;
        let current = inst.path();
        let dest = match to {
            Some(t) => {
                let d = validate::vdz_path("save_as", t, &self.protected)?;
                let same = current.as_deref().is_some_and(|c| c.to_string_lossy().eq_ignore_ascii_case(&d.to_string_lossy()));
                if d.exists() && !same && !overwrite {
                    return Err(VijeoError::invalid("save_as", format!("{} ya existe (usa overwrite=true para reemplazarlo)", d.display())));
                }
                d
            }
            None => current.ok_or_else(|| VijeoError::invalid("save_as", "el proyecto no tiene ruta todavía: indica save_as"))?,
        };
        // Revalida por si la ruta actual vino de otra configuración.
        validate::vdz_path("save_as", &dest, &self.protected)?;
        if !dest.parent().is_some_and(Path::is_dir) {
            return Err(VijeoError::invalid("save_as", format!("la carpeta de {} no existe", dest.display())));
        }
        let name = inst.name();
        report_progress(1, 2, "Guardando y empaquetando .vdz...");
        inst.with_ui("project_save", |u| {
            // Lo que el usuario haya cambiado a mano en la ventana de Vijeo también se guarda.
            u.save()?;
            u.package(&dest, &name)
        })?;
        inst.clear_needs_ui_sync();
        self.swx_cache.invalidate(&inst.swx_path);
        self.swx_cache.invalidate(&dest);
        let notes = saved_notes(&dest, &name);
        *inst.path.lock().unwrap_or_else(|e| e.into_inner()) = Some(dest);
        inst.unsaved.store(false, Ordering::SeqCst);
        let mut info = self.info_of(&inst)?;
        info.notes = notes;
        report_progress(2, 2, "Proyecto guardado");
        Ok(info)
    }

    fn close(&self, p: ProjectId, discard: bool) -> VijeoResult<()> {
        let inst = self.get(p)?;
        // Sólo cuenta lo que cambió el MCP: lo editado a mano en la ventana de Vijeo no se detecta.
        if !discard && inst.unsaved.load(Ordering::SeqCst) {
            return Err(VijeoError::Refused("el proyecto tiene cambios sin guardar: guárdalo con project_save o ciérralo con discard=true".into()));
        }
        self.discard(&inst);
        Ok(())
    }

    fn info(&self, p: ProjectId) -> VijeoResult<ProjectInfo> {
        let inst = self.get(p)?;
        self.info_of(&inst)
    }

    fn list(&self) -> Vec<ProjectSummary> {
        self.pool
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .map
            .values()
            .map(|i| ProjectSummary { id: i.id, name: i.name(), path: i.path(), pid: Some(i.pid) })
            .collect()
    }

    fn rename(&self, p: ProjectId, name: &str) -> VijeoResult<ProjectInfo> {
        self.require(Capability::ProjectLifecycle)?;
        validate::name("name", name)?;
        let inst = self.get(p)?;
        // El nombre sólo existe en el .vdz (la entrada .SwxCF): se aplica al guardar.
        if inst.name() != name {
            *inst.name.lock().unwrap_or_else(|e| e.into_inner()) = name.to_owned();
            inst.mark_unsaved();
        }
        self.info_of(&inst)
    }

    fn show_in_vijeo(&self, path: Option<&Path>, project: Option<ProjectId>) -> VijeoResult<ShownProject> {
        self.require(Capability::ProjectLifecycle)?;
        let mut notes = Vec::new();
        let (field, vdz) = match (path, project) {
            (Some(p), None) => ("path", p.to_path_buf()),
            (None, Some(id)) => {
                let inst = self.get(id)?;
                let p = inst.path().ok_or_else(|| VijeoError::invalid("project", "el proyecto no tiene .vdz todavía: guárdalo con project_save"))?;
                if inst.unsaved.load(Ordering::SeqCst) {
                    notes.push("el proyecto tiene cambios del MCP sin guardar, que no están en el .vdz (project_save antes para verlos)".to_owned());
                }
                ("project", p)
            }
            _ => return Err(VijeoError::invalid("path", "indica path (un .vdz) o project (un proyecto abierto), uno de los dos")),
        };
        let vdz = validate::vdz_path(field, &vdz, &self.protected)?;
        if !vdz.is_file() {
            return Err(VijeoError::invalid(field, format!("{} no existe", vdz.display())));
        }
        let name = swx::project_name(&vdz)?;
        if self.workspace.join(&name).exists() {
            return Err(VijeoError::Refused(format!(
                "Vijeo ya tiene un proyecto «{name}» en su lista (Vijeo-Manager): al importar éste preguntaría si reemplazarlo. \
                 Ábrelo desde Vijeo si es el mismo, o cambia el nombre (project_open + project_rename + project_save) y vuelve a intentarlo"
            )));
        }
        let exe = self.inst.frame_dir.join("Vijeo-Frame.exe");
        let pid = vijeo_ui::process::launch_detached(&exe, &[std::ffi::OsStr::new("/Import"), vdz.as_os_str()])?;
        notes.insert(0, format!("Vijeo importa el proyecto a su lista de proyectos como «{name}» y lo abre en una ventana nueva, que es del usuario: el MCP no la controla ni la cierra"));
        notes.push("lo que se cambie y guarde en esa ventana queda en la lista de Vijeo (Vijeo-Manager), no en el .vdz".to_owned());
        Ok(ShownProject { path: vdz, name, pid, notes })
    }
}

/// Notas de un proyecto recién guardado en un `.vdz`: dónde está y que Vijeo no lo lista hasta abrirlo.
fn saved_notes(dest: &Path, name: &str) -> Vec<String> {
    vec![format!(
        "el proyecto «{name}» está en {}: Vijeo no lo muestra en su lista de proyectos (Vijeo-Manager) hasta abrir ese .vdz; \
         project_show_in_vijeo lo abre en Vijeo para el usuario",
        dest.display()
    )]
}

impl TargetOps for Vd63Backend {
    fn list(&self, p: ProjectId) -> VijeoResult<Vec<TargetInfo>> {
        self.require(Capability::TargetManage)?;
        let inst = self.get(p)?;
        Ok(self.targets_of(&inst)?.iter().map(|t| self.target_info(t)).collect())
    }

    fn add(&self, p: ProjectId, name: &str, model: &ModelSelector) -> VijeoResult<TargetInfo> {
        self.require(Capability::TargetManage)?;
        validate::name("name", name)?;
        let resolved = self.catalog_ref()?.resolve(model)?;
        let inst = self.get(p)?;
        self.add_resolved(&inst, name, &resolved)
    }

    fn delete(&self, p: ProjectId, target: &str) -> VijeoResult<()> {
        self.require(Capability::TargetManage)?;
        let inst = self.get(p)?;
        let t = select_target(self.targets_of(&inst)?, Some(target))?.remove(0);
        inst.with_ui("Delete Target", |u| u.delete_target(&t.name))?;
        self.swx_cache.invalidate(&inst.swx_path);
        inst.mark_unsaved();
        Ok(())
    }

    fn rename(&self, p: ProjectId, target: &str, new_name: &str) -> VijeoResult<TargetInfo> {
        self.require(Capability::TargetManage)?;
        validate::name("new_name", new_name)?;
        let inst = self.get(p)?;
        let targets = self.targets_of(&inst)?;
        let old = select_target(targets.clone(), Some(target))?.remove(0);
        if old.name == new_name {
            return Ok(self.target_info(&old));
        }
        if targets.iter().any(|x| x.name != old.name && x.name.eq_ignore_ascii_case(new_name)) {
            return Err(VijeoError::invalid("new_name", format!("ya existe un target «{new_name}»")));
        }
        let got = inst.with_ui("Rename Target", |u| u.rename_target(&old.name, new_name))?;
        self.swx_cache.invalidate(&inst.swx_path);
        if got != new_name {
            return Err(VijeoError::invalid("new_name", format!("Vijeo dejó el nombre «{got}» en vez de «{new_name}»")));
        }
        inst.mark_unsaved();
        let t = select_target(self.targets_of(&inst)?, Some(new_name))?.remove(0);
        Ok(self.target_info(&t))
    }

    fn open_panel(&self, p: ProjectId, target: &str, panel: &str) -> VijeoResult<PanelRef> {
        self.require(Capability::PanelOpen)?;
        let (inst, t, found) = self.resolve_panel(p, target, panel, "panel")?;
        let path = panel_path(&found);
        inst.with_ui("abrir el panel", |u| u.open_panel(&t, &path))?;
        Ok(found)
    }

    fn create_panel(&self, p: ProjectId, target: &str, kind: PanelKind, name: Option<&str>) -> VijeoResult<CreatedPanel> {
        self.require(Capability::PanelCreate)?;
        let name = name.map(str::trim).filter(|n| !n.is_empty());
        if let Some(n) = name {
            validate::identifier("name", n)?;
        }
        let inst = self.get(p)?;
        let t = select_target(self.targets_of(&inst)?, Some(target))?.remove(0).name;
        let popup = kind == PanelKind::Popup;
        if let Some(n) = name {
            let (_, existing) = self.swx_screens_of_target(&inst, &t)?;
            if let Some(s) = existing.iter().find(|s| s.popup == popup && s.name.eq_ignore_ascii_case(n)) {
                return Err(VijeoError::invalid("name", format!("ya hay {} con ese nombre: {}", kind_label(kind), screen_path(kind, &s.path))));
            }
        }
        let (panel_id, got) = inst.with_ui("crear el panel", |u| u.new_panel(&t, name, popup))?;
        self.swx_cache.invalidate(&inst.swx_path);
        inst.mark_unsaved();
        Ok(CreatedPanel { path: screen_path(kind, &got), name: got, panel_id })
    }

    fn add_equipment(&self, req: &EquipmentAddRequest) -> VijeoResult<EquipmentAddResult> {
        self.require(Capability::EquipmentAdd)?;
        let opt = |s: &Option<String>| s.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        let (name, driver_name) = (opt(&req.name), opt(&req.driver_name));
        for (field, v) in [("name", &name), ("driver_name", &driver_name)] {
            if let Some(v) = v {
                validate::identifier(field, v)?;
            }
        }
        let driver = req.driver.trim();
        if driver.is_empty() {
            return Err(VijeoError::invalid("driver", "no puede estar vacío"));
        }
        let ip = match opt(&req.ip_address) {
            Some(s) => Some(s.parse::<std::net::Ipv4Addr>().map_err(|_| VijeoError::invalid("ip_address", format!("«{s}» no es una IPv4")))?.octets()),
            None => None,
        };
        let inst = self.get(req.project)?;
        let t = select_target(self.targets_of(&inst)?, Some(&req.target))?.remove(0);
        if let Some(n) = &name {
            if let Some(d) = t.drivers.iter().find(|d| d.equipment.iter().any(|e| e.name.eq_ignore_ascii_case(n))) {
                return Err(VijeoError::invalid("name", format!("ya hay un equipo «{n}» (driver «{}»)", d.name)));
            }
        }
        let existing = t.drivers.iter().find(|d| d.name.eq_ignore_ascii_case(driver)).map(|d| d.name.clone());
        if let (Some(e), Some(_)) = (&existing, &driver_name) {
            return Err(VijeoError::invalid("driver_name", format!("«{e}» ya existe: driver_name sólo sirve al crear un driver")));
        }
        if let Some(n) = &driver_name {
            if t.drivers.iter().any(|d| d.name.eq_ignore_ascii_case(n)) {
                return Err(VijeoError::invalid("driver_name", format!("ya hay un driver «{n}»")));
            }
        }
        let spec = NewEquipment {
            existing_driver: existing.clone(),
            manufacturer: opt(&req.manufacturer).unwrap_or_else(|| "Schneider Electric Industries SAS".into()),
            driver: driver.to_owned(),
            equipment_type: opt(&req.equipment_type),
            driver_name,
            name,
            ip,
            unit_id: req.unit_id,
        };
        let (drv, eq) = inst.with_ui("añadir el equipo", |u| u.add_equipment(&t.name, &spec))?;
        self.swx_cache.invalidate(&inst.swx_path);
        inst.mark_unsaved();
        let after = select_target(self.targets_of(&inst)?, Some(&t.name))?.remove(0);
        let config = after.drivers.into_iter().find(|d| d.name.eq_ignore_ascii_case(&drv)).ok_or_else(|| VijeoError::Internal(format!("el driver «{drv}» no aparece en la configuración del proyecto")))?;
        let mut notes = Vec::new();
        if existing.is_none() {
            notes.push("el driver nuevo quedó con su configuración por defecto (puerto serie, velocidad…): cámbiala en Vijeo si hace falta".into());
        }
        notes.push("el proyecto queda con cambios sin guardar en el .vdz: project_save para conservarlos".into());
        Ok(EquipmentAddResult { target: t.name, created_driver: existing.is_none(), equipment: eq, driver: config, notes })
    }

    fn rename_panel(&self, p: ProjectId, target: &str, kind: PanelKind, panel: &str, new_name: &str) -> VijeoResult<RenamedPanel> {
        self.require(Capability::PanelManage)?;
        let new = new_name.trim();
        validate::identifier("new_name", new)?;
        let inst = self.get(p)?;
        let t = select_target(self.targets_of(&inst)?, Some(target))?.remove(0).name;
        let (_, screens) = self.swx_screens_of_target(&inst, &t)?;
        let s = find_screen(&screens, kind, panel)?;
        if s.name == new {
            return Err(VijeoError::invalid("new_name", format!("«{}» ya se llama así", screen_path(kind, &s.path))));
        }
        if let Some(o) = screens.iter().find(|o| o.popup == s.popup && o.path != s.path && o.name.eq_ignore_ascii_case(new)) {
            return Err(VijeoError::invalid("new_name", format!("ya hay {} con ese nombre: {}", kind_label(kind), screen_path(kind, &o.path))));
        }
        let got = inst.with_ui("renombrar la pantalla", |u| u.rename_screen(&t, s.popup, &s.path, new))?;
        self.swx_cache.invalidate(&inst.swx_path);
        inst.mark_unsaved();
        let path = match s.path.rsplit_once('\\') {
            Some((folder, _)) => format!("{folder}\\{got}"),
            None => got.clone(),
        };
        let notes = vec![
            "las acciones que abren la pantalla (cambiar de panel, abrir/cerrar el popup, panel inicial) guardan su id, que no cambia: siguen valiendo".into(),
            "el proyecto queda con cambios sin guardar en el .vdz: project_save para conservarlos".into(),
        ];
        Ok(RenamedPanel { target: t, kind, old_path: screen_path(kind, &s.path), path: screen_path(kind, &path), name: got, id: s.number, notes })
    }

    fn delete_panel(&self, p: ProjectId, target: &str, kind: PanelKind, panel: &str, force: bool) -> VijeoResult<DeletedPanel> {
        self.require(Capability::PanelManage)?;
        let inst = self.get(p)?;
        let t = select_target(self.targets_of(&inst)?, Some(target))?.remove(0).name;
        let (target_idx, screens) = self.swx_screens_of_target(&inst, &t)?;
        let s = find_screen(&screens, kind, panel)?;
        let path = screen_path(kind, &s.path);
        if !s.popup && screens.iter().filter(|o| !o.popup).count() == 1 {
            return Err(VijeoError::invalid("panel", format!("«{path}» es el único panel base del target")));
        }
        let ids: Vec<u32> = s.panel_ids.iter().filter_map(|id| id.strip_prefix('P').and_then(|n| n.parse::<u32>().ok())).collect();
        let refs = {
            let mut cfb = self.swx_cache.open_swx(&inst.swx_path)?;
            screens::panel_id_references(&mut cfb, target_idx, &ids)
        };
        if !refs.is_empty() && !force {
            return Err(VijeoError::invalid(
                "panel",
                format!(
                    "«{path}» se usa en {} sitio(s): {}. Cambia esas referencias antes, o borra con force: true y quedarán sin destino (project_build da el error 2010 «invalid selection» en cada una)",
                    refs.len(),
                    refs.join("; ")
                ),
            ));
        }
        inst.with_ui("borrar la pantalla", |u| u.delete_screen(&t, s.popup, &s.path))?;
        self.swx_cache.invalidate(&inst.swx_path);
        inst.mark_unsaved();
        let mut notes = Vec::new();
        if !refs.is_empty() {
            notes.push("quedaron referencias sin destino (dangling_references): cámbialas con panel_edit; project_build da el error 2010 «invalid selection» en cada una".into());
        }
        notes.push("los scripts que cambian de pantalla escribiendo un número (_CurPanelID…) no se comprueban".into());
        notes.push("el proyecto queda con cambios sin guardar en el .vdz: project_save para conservarlos".into());
        Ok(DeletedPanel { target: t, kind, path, dangling_references: refs, notes })
    }
}

/// Ruta de una pantalla como la muestran las herramientas: `BP:\Carpeta\Panel` o, en los popups, `Carpeta\Ventana`.
pub(super) fn screen_path(kind: PanelKind, path: &str) -> String {
    match kind {
        PanelKind::Base => format!("BP:\\{path}"),
        PanelKind::Popup => path.to_owned(),
    }
}

fn kind_label(kind: PanelKind) -> &'static str {
    match kind {
        PanelKind::Base => "un panel base",
        PanelKind::Popup => "una ventana emergente",
    }
}

/// Pantalla del tipo `kind` por su ruta (`BP:\Carpeta\Panel`, `Carpeta\Panel`; en los popups, `Carpeta\Ventana`)
/// o por su nombre si no hay otra igual.
pub(super) fn find_screen(screens: &[vxml::Screen], kind: PanelKind, want: &str) -> VijeoResult<vxml::Screen> {
    let popup = kind == PanelKind::Popup;
    let mut w = want.trim();
    if !popup && w.len() >= 3 && w[..3].eq_ignore_ascii_case("BP:") {
        w = &w[3..];
    }
    let w = w.trim_matches('\\');
    let all: Vec<&vxml::Screen> = screens.iter().filter(|s| s.popup == popup).collect();
    if let Some(s) = all.iter().find(|s| s.path.eq_ignore_ascii_case(w)) {
        return Ok((*s).clone());
    }
    let by_name: Vec<&&vxml::Screen> = all.iter().filter(|s| s.name.eq_ignore_ascii_case(w)).collect();
    match by_name.as_slice() {
        [s] => Ok((**s).clone()),
        [] if all.is_empty() => Err(VijeoError::invalid("panel", format!("«{want}» no es {}: el target no tiene ninguna", kind_label(kind)))),
        [] => Err(VijeoError::invalid(
            "panel",
            format!("«{want}» no es {} (hay: {})", kind_label(kind), all.iter().map(|s| screen_path(kind, &s.path)).collect::<Vec<_>>().join(", ")),
        )),
        many => Err(VijeoError::invalid("panel", format!("«{want}» es ambiguo, usa la ruta: {}", many.iter().map(|s| screen_path(kind, &s.path)).collect::<Vec<_>>().join(", ")))),
    }
}

impl BuildOps for Vd63Backend {
    fn build_project(&self, p: ProjectId) -> VijeoResult<BuildResult> {
        self.build_open(p, None)
    }

    fn build_target(&self, p: ProjectId, target: &str) -> VijeoResult<BuildResult> {
        self.build_open(p, Some(target))
    }

    fn build_file(&self, vdz: &Path, target: Option<&str>) -> VijeoResult<BuildResult> {
        self.require(Capability::Build)?;
        // Se compila una copia: el original sólo se lee y puede estar en cualquier carpeta.
        check_vdz_input("path", vdz)?;
        if let Some(t) = target {
            select_target(swx::read_targets(&mut self.swx_cache.open_vdz(vdz)?, None), Some(t))?;
        }
        let name = self.temp_name()?;
        let _slot = self.reserve("compilar un .vdz")?;
        let _one_at_a_time = self.launching.lock().unwrap_or_else(|e| e.into_inner());
        let t0 = Instant::now();
        report_progress(1, 2, "Abriendo copia y compilando en Vijeo-Designer...");
        let b = temp_dir("build").and_then(|work| {
            let r = ui_project::build_copy(&self.inst.frame_dir, &self.workspace, vdz, &work, &name, self.timeouts());
            let _ = std::fs::remove_dir_all(&work);
            r
        })?;
        report_progress(2, 2, "Compilación terminada");
        Ok(build_result(&b.lines, target, t0.elapsed().as_millis() as u64, b.notes))
    }

    fn feedback(&self, p: ProjectId) -> VijeoResult<FeedbackLog> {
        self.require(Capability::Build)?;
        self.get(p)?.with_ui("project_messages", |u| u.feedback())
    }
}

impl CatalogOps for Vd63Backend {
    fn families(&self) -> Vec<FamilyInfo> {
        self.catalog.get().ok().map(|c| c.families.clone()).unwrap_or_default()
    }

    fn models(&self, filter: &ModelFilter) -> Vec<ModelInfo> {
        self.catalog.get().ok().map(|c| c.filter(filter)).unwrap_or_default()
    }

    fn resolve(&self, selector: &ModelSelector) -> VijeoResult<ResolvedModel> {
        self.catalog_ref()?.resolve(selector)
    }

    fn identify(&self, hmi_type: &str) -> Option<ModelRef> {
        self.catalog.get().ok()?.identify(hmi_type)
    }

    fn drivers(&self, filter: &DriverFilter) -> Vec<DriverInfo> {
        drivers::filter(&self.drivers, filter)
    }

    fn probe_models(&self, filter: &ModelFilter, progress: &mut dyn FnMut(&ModelProbe)) -> VijeoResult<ModelProbeReport> {
        self.require(Capability::TargetManage)?;
        let cache = self.probe_cache.clone().ok_or_else(|| VijeoError::invalid("cache_dir", "no hay carpeta de caché (%LOCALAPPDATA% no está definida): usa --cache-dir"))?;
        let t0 = Instant::now();
        // `creatable` no cuenta: se prueban también los que la regla descarta por licencia.
        let models = self.catalog_ref()?.filter(&ModelFilter { creatable: None, ..filter.clone() });
        // El asistente sólo ofrece las familias activas en Targets.dat (las únicas con nombre de familia).
        let (todo, inactive): (Vec<ModelInfo>, Vec<ModelInfo>) = models.into_iter().partition(|m| m.family_name.is_some());
        let skipped = inactive.iter().map(|m| format!("{}: su familia está desactivada en Targets.dat", m.internal_name)).collect();
        let mut project = None;
        let mut probed = Vec::new();
        for m in &todo {
            let mut p = self.probe_one(&mut project, m);
            if p.outcome == ProbeOutcome::Failed {
                // Un fallo no dice nada del modelo: otra vez, ya con un proyecto nuevo.
                tracing::warn!(model = %m.internal_name, "la prueba falló ({}): se repite", p.detail.as_deref().unwrap_or(""));
                p = self.probe_one(&mut project, m);
            }
            progress(&p);
            probed.push(p);
            // Lo que va saliendo queda guardado aunque la prueba no termine.
            if let Err(e) = probe::store(&cache, &self.inst, &probed) {
                tracing::warn!("no se pudo guardar la caché de --probe-models: {e}");
            }
        }
        self.drop_probe_project(&mut project);
        probe::store(&cache, &self.inst, &probed)?;
        Ok(ModelProbeReport { cache, probed, skipped, duration_ms: t0.elapsed().as_millis() as u64 })
    }
}
