//! Alta y configuración de drivers y equipos en el IO Manager de Vijeo-Frame.

use std::time::{Duration, Instant};

use vijeo_core::{VijeoError, VijeoResult};
use vijeo_ui::tree::TreeItem;
use vijeo_ui::ui::UiDialog;

use super::dialogs::{classify, wait_items_update, Answer, Backoff};
use super::navigator::{node_name, pick};
use super::{
    UiProject, CMD_EQUIPMENT_CONFIG, CMD_INSERT, EQUIPMENT_LIST, EQUIP_IP, EQUIP_UNIT_ID,
    IDCANCEL, IDOK, IO_MANAGER_NODE, NEW_DRIVER_LIST, NEW_DRIVER_MANUFACTURER,
};

/// Equipo que se añade con [`UiProject::add_equipment`].
#[derive(Debug, Clone, Default)]
pub struct NewEquipment {
    /// Driver del target al que se añade (nombre en el Navigator); `None`: se crea uno con New Driver.
    pub existing_driver: Option<String>,
    /// Fabricante y driver como los muestra New Driver (o una parte única del texto).
    pub manufacturer: String,
    pub driver: String,
    /// Tipo de equipo de la lista (`Modbus Equipment`); por defecto, el primero.
    pub equipment_type: Option<String>,
    pub driver_name: Option<String>,
    pub name: Option<String>,
    pub ip: Option<[u8; 4]>,
    pub unit_id: Option<u8>,
}

impl UiProject {
    /// Añade un equipo al target (verificado en vivo, ejemplo Modbus):
    /// - a un driver que ya tiene (`existing_driver`): «Insert» (`0xC066`) con el driver seleccionado abre
    ///   «Equipment Selection» (lista 4826);
    /// - si no, con un driver nuevo: «Insert» con «IO Manager» seleccionado abre «New Driver» (fabricante 4817,
    ///   drivers 2584, equipos 4826; los drivers que ya tiene el target no salen) y luego «Driver Configuration»,
    ///   que se acepta con sus valores por defecto. Vijeo crea `<Driver>01` con su primer equipo `<Equipo>01`.
    ///
    /// Luego renombra driver y equipo editando su etiqueta y, con `ip`/`unit_id`, los pone en «Equipment
    /// Configuration» (`0xC424`: IP 1000, Unit ID 1002, como Modbus TCP). Si algo falla después de crear, borra lo
    /// creado (el driver nuevo o el equipo) y devuelve el error. Devuelve (driver, equipo) como quedan.
    pub fn add_equipment(&mut self, target: &str, spec: &NewEquipment) -> VijeoResult<(String, String)> {
        let tree = self.tree()?;
        let titem = self.target_item(target)?;
        tree.expand(titem);
        let io = tree
            .children(titem)
            .into_iter()
            .find(|&c| tree.text(c).is_some_and(|t| t.eq_ignore_ascii_case(IO_MANAGER_NODE)))
            .ok_or_else(|| VijeoError::Internal(format!("no se encontró «{IO_MANAGER_NODE}» bajo «{target}» en el Navigator")))?;
        tree.expand(io);
        // Vijeo puede abrir él mismo «Equipment Configuration» del equipo nuevo (verificado al añadir un equipo a
        // ModbusTCP): se rellena ahí. Un error de esa configuración se devuelve después de encontrar los nodos, para
        // poder borrar lo creado.
        let mut configured = false;
        let pending: Option<VijeoError>;
        let (drv, eq, created_driver) = match &spec.existing_driver {
            Some(name) => {
                let d = tree
                    .children(io)
                    .into_iter()
                    .find(|&c| tree.text(c).is_some_and(|t| node_name(&t).eq_ignore_ascii_case(name)))
                    .ok_or_else(|| VijeoError::Internal(format!("no se encontró el driver «{name}» en el Navigator")))?;
                tree.expand(d);
                let before = tree.children(d);
                if !tree.focus(d) {
                    return Err(VijeoError::Internal(format!("no se pudo seleccionar el driver «{name}» en el Navigator")));
                }
                std::thread::sleep(Duration::from_millis(100));
                self.command(CMD_INSERT)?;
                let dlg = self.wait_dialog("Equipment Selection", |d| d.has_control(EQUIPMENT_LIST) && !d.has_control(NEW_DRIVER_MANUFACTURER))?;
                choose_equipment(&dlg, spec)?;
                pending = self.auto_equipment_config("añadir el equipo", spec, &mut configured)?;
                let eq = self.wait_until("añadir el equipo", self.t.call, |p| {
                    let t = p.tree().ok()?;
                    t.expand(d);
                    t.children(d).into_iter().find(|c| !before.contains(c))
                })?;
                (d, eq, false)
            }
            None => {
                let before = tree.children(io);
                if !tree.focus(io) {
                    return Err(VijeoError::Internal(format!("no se pudo seleccionar «{IO_MANAGER_NODE}» en el Navigator")));
                }
                std::thread::sleep(Duration::from_millis(100));
                self.command(CMD_INSERT)?;
                let dlg = self.wait_dialog("New Driver", |d| d.has_control(NEW_DRIVER_MANUFACTURER) && d.has_control(NEW_DRIVER_LIST))?;
                let cancel = |d: &UiDialog, e: VijeoError| {
                    let _ = d.click(IDCANCEL);
                    e
                };
                let makers = dlg.combo_items(NEW_DRIVER_MANUFACTURER);
                let m = pick(&makers, &spec.manufacturer).map_err(|why| cancel(&dlg, VijeoError::invalid("manufacturer", why)))?;
                let before_drivers = dlg.list_items(NEW_DRIVER_LIST);
                if !dlg.select(NEW_DRIVER_MANUFACTURER, m) {
                    return Err(cancel(&dlg, VijeoError::Internal("no se pudo elegir el fabricante en New Driver".into())));
                }
                let drivers = wait_items_update(&before_drivers, Duration::from_millis(700), Duration::from_millis(150), || dlg.list_items(NEW_DRIVER_LIST));
                let k = pick(&drivers, &spec.driver).map_err(|why| {
                    cancel(
                        &dlg,
                        VijeoError::invalid(
                            "driver",
                            format!("{why} (de «{}»). Los drivers que ya tiene el target no salen en New Driver: para añadir un equipo a uno de ellos, indica su nombre en el proyecto", makers[m]),
                        ),
                    )
                })?;
                let before_equips = dlg.list_items(EQUIPMENT_LIST);
                if !dlg.list_select(NEW_DRIVER_LIST, k) {
                    return Err(cancel(&dlg, VijeoError::Internal("no se pudo elegir el driver en New Driver".into())));
                }
                let _ = wait_items_update(&before_equips, Duration::from_millis(700), Duration::from_millis(150), || dlg.list_items(EQUIPMENT_LIST));
                choose_equipment(&dlg, spec)?;
                pending = self.auto_equipment_config("crear el driver", spec, &mut configured)?;
                let (d, eq) = self.wait_until("crear el driver", self.t.call, |p| {
                    let t = p.tree().ok()?;
                    t.expand(io);
                    let d = t.children(io).into_iter().find(|c| !before.contains(c))?;
                    t.expand(d);
                    t.children(d).first().map(|&e| (d, e))
                })?;
                (d, eq, true)
            }
        };
        let r = match pending {
            Some(e) => Err(e),
            None => self.configure_new_equipment(drv, eq, created_driver, spec, configured),
        };
        if let Err(e) = r {
            let (item, what) = if created_driver { (drv, "el driver") } else { (eq, "el equipo") };
            let tail = match self.delete_node(item) {
                Ok(()) => format!("; se borró {what} que se había creado"),
                Err(d) => format!("; {what} quedó creado y no se pudo borrar: {d}"),
            };
            self.save()?;
            return Err(match e {
                VijeoError::InvalidArgument { field, reason } => VijeoError::InvalidArgument { field, reason: format!("{reason}{tail}") },
                e => VijeoError::Internal(format!("{e}{tail}")),
            });
        }
        let tree = self.tree()?;
        let names = (tree.text(drv).map(|t| node_name(&t)).unwrap_or_default(), tree.text(eq).map(|t| node_name(&t)).unwrap_or_default());
        self.save()?;
        Ok(names)
    }

    /// Termina los diálogos tras New Driver / Equipment Selection. Si Vijeo abre «Equipment Configuration», pone
    /// ahí IP y Unit ID (si se piden) y la acepta; un campo que falta no corta: se acepta con lo que trae y el error
    /// vuelve como `Ok(Some(error))` para que quien llama borre lo creado.
    fn auto_equipment_config(&mut self, op: &str, spec: &NewEquipment, configured: &mut bool) -> VijeoResult<Option<VijeoError>> {
        let Some(dlg) = self.finish_device_dialogs(op)? else { return Ok(None) };
        let problem = fill_equipment_config(&dlg, spec).err();
        std::thread::sleep(Duration::from_millis(100));
        dlg.click(IDOK);
        *configured = true;
        self.wait_config_closed(op)?;
        if let Some(again) = self.finish_device_dialogs(op)? {
            let _ = again.click(IDCANCEL);
            return Err(VijeoError::Internal(format!("{op}: «Equipment Configuration» volvió a abrirse")));
        }
        Ok(problem)
    }

    /// Espera a que se cierre «Equipment Configuration» tras OK (el clic es asíncrono). Si Vijeo avisa de un valor
    /// no válido, se cierra el aviso y la configuración (Cancel) y se devuelve el texto como error.
    fn wait_config_closed(&mut self, op: &str) -> VijeoResult<()> {
        let start = Instant::now();
        let mut backoff = Backoff::new();
        while start.elapsed() < Duration::from_secs(15) {
            let ds = self.ui.dialogs();
            if let Some(m) = ds.iter().find(|d| d.info.message_box && !d.info.title.contains("Configuration")) {
                let text = m.info.text.clone();
                let _ = m.click(if m.button_ids().contains(&IDOK) { IDOK } else { IDCANCEL });
                std::thread::sleep(Duration::from_millis(200));
                for d in self.ui.dialogs().into_iter().filter(|d| d.info.title.contains("Equipment Configuration")) {
                    let _ = d.click(IDCANCEL);
                }
                return Err(VijeoError::invalid("equipment", format!("{op}: Vijeo no aceptó la configuración del equipo: {text}")));
            }
            if !ds.iter().any(|d| d.info.title.contains("Equipment Configuration")) {
                return Ok(());
            }
            backoff.sleep();
        }
        Err(VijeoError::Internal(format!("{op}: «Equipment Configuration» no se cerró con OK")))
    }

    /// Nombres, IP y Unit ID del driver/equipo recién creados (IP y Unit ID, si no se pusieron ya en la
    /// configuración que abrió Vijeo al crearlo).
    fn configure_new_equipment(&mut self, drv: TreeItem, eq: TreeItem, created_driver: bool, spec: &NewEquipment, configured: bool) -> VijeoResult<()> {
        if created_driver {
            if let Some(n) = &spec.driver_name {
                self.rename_node(drv, n, "driver_name")?;
            }
        }
        if let Some(n) = &spec.name {
            self.rename_node(eq, n, "name")?;
        }
        if configured || (spec.ip.is_none() && spec.unit_id.is_none()) {
            return Ok(());
        }
        let tree = self.tree()?;
        if !tree.focus(eq) {
            return Err(VijeoError::Internal("no se pudo seleccionar el equipo en el Navigator".into()));
        }
        std::thread::sleep(Duration::from_millis(100));
        self.command(CMD_EQUIPMENT_CONFIG)?;
        let dlg = self.wait_dialog("Equipment Configuration", |d| d.info.title.contains("Equipment Configuration") || d.has_control(EQUIP_IP))?;
        if let Err(e) = fill_equipment_config(&dlg, spec) {
            let _ = dlg.click(IDCANCEL);
            return Err(e);
        }
        std::thread::sleep(Duration::from_millis(100));
        dlg.click(IDOK);
        self.wait_config_closed("configurar el equipo")?;
        match self.finish_device_dialogs("configurar el equipo")? {
            None => Ok(()),
            Some(again) => {
                let _ = again.click(IDCANCEL);
                Err(VijeoError::Internal("«Equipment Configuration» volvió a abrirse".into()))
            }
        }
    }

    /// Termina los diálogos que siguen a New Driver / Equipment Selection / Equipment Configuration: «Driver
    /// Configuration» se acepta tal cual; un aviso es un error con su texto; los demás conocidos se responden.
    /// Acaba cuando lleva un rato sin diálogos (`None`) o al aparecer «Equipment Configuration», que se devuelve.
    fn finish_device_dialogs(&mut self, op: &str) -> VijeoResult<Option<UiDialog>> {
        let start = Instant::now();
        let mut quiet = Instant::now();
        let mut backoff = Backoff::new();
        while start.elapsed() < self.t.call {
            let ds = self.ui.dialogs();
            if ds.is_empty() {
                if quiet.elapsed() >= Duration::from_millis(1500) {
                    return Ok(None);
                }
            } else {
                quiet = Instant::now();
                backoff = Backoff::new();
                for d in ds {
                    if d.info.title.contains("Equipment Configuration") {
                        return Ok(Some(d));
                    } else if d.info.title.contains("Driver Configuration") {
                        d.click(IDOK);
                    } else if d.info.message_box && !matches!(classify(&d), Answer::Click(..) | Answer::Fill(..)) {
                        let text = d.info.text.clone();
                        let _ = d.click(if d.button_ids().contains(&IDOK) { IDOK } else { IDCANCEL });
                        return Err(VijeoError::invalid("equipment", format!("{op}: Vijeo avisó «{text}»")));
                    } else {
                        self.handle_dialogs(&|_| false)?;
                    }
                }
            }
            backoff.sleep();
        }
        Err(VijeoError::Timeout { op: op.to_owned(), ms: self.t.call.as_millis() as u64 })
    }
}

/// Pone IP y Unit ID (los que pida `spec`) en «Equipment Configuration». No pulsa OK.
fn fill_equipment_config(dlg: &UiDialog, spec: &NewEquipment) -> VijeoResult<()> {
    let missing = |field: &str, what: &str| VijeoError::invalid(field, format!("la configuración de este equipo no tiene {what} (sólo los equipos de red como Modbus TCP)"));
    if let Some(ip) = spec.ip {
        if !dlg.set_ip(EQUIP_IP, ip) {
            return Err(missing("ip_address", "dirección IP"));
        }
    }
    if let Some(u) = spec.unit_id {
        if !dlg.has_control(EQUIP_UNIT_ID) || !dlg.enter_text(EQUIP_UNIT_ID, &u.to_string()) {
            return Err(missing("unit_id", "Unit ID"));
        }
    }
    Ok(())
}

/// Elige el tipo de equipo en la lista 4826 (New Driver o Equipment Selection) y pulsa OK.
fn choose_equipment(dlg: &UiDialog, spec: &NewEquipment) -> VijeoResult<()> {
    let items = dlg.list_items(EQUIPMENT_LIST);
    let i = match &spec.equipment_type {
        Some(w) => pick(&items, w).map_err(|why| {
            let _ = dlg.click(IDCANCEL);
            VijeoError::invalid("equipment_type", why)
        })?,
        None if !items.is_empty() => 0,
        None => {
            let _ = dlg.click(IDCANCEL);
            return Err(VijeoError::Internal("la lista de tipos de equipo está vacía".into()));
        }
    };
    if !dlg.list_select(EQUIPMENT_LIST, i) {
        let _ = dlg.click(IDCANCEL);
        return Err(VijeoError::Internal("no se pudo elegir el tipo de equipo".into()));
    }
    std::thread::sleep(Duration::from_millis(100));
    dlg.click(IDOK);
    Ok(())
}
