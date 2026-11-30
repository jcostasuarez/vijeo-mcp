//! Adding and configuring drivers and equipment in Vijeo-Frame's IO Manager.

use std::time::{Duration, Instant};

use vijeo_core::{VijeoError, VijeoResult};
use vijeo_ui::tree::TreeItem;
use vijeo_ui::ui::UiDialog;

use crate::profile::UiProfile;

use super::dialogs::{classify, wait_items_update, Answer, Backoff};
use super::navigator::{node_name, pick};
use super::{UiProject, IDCANCEL, IDOK};

/// Equipment specification added via [`UiProject::add_equipment`].
#[derive(Debug, Clone, Default)]
pub struct NewEquipment {
    /// Existing target driver to add to (Navigator name); `None` creates a new driver via New Driver.
    pub existing_driver: Option<String>,
    /// Manufacturer and driver as displayed in New Driver (or a unique substring).
    pub manufacturer: String,
    pub driver: String,
    /// Equipment type from the list (`Modbus Equipment`); defaults to the first item.
    pub equipment_type: Option<String>,
    pub driver_name: Option<String>,
    pub name: Option<String>,
    pub ip: Option<[u8; 4]>,
    pub unit_id: Option<u8>,
}

impl UiProject {
    /// Adds equipment to the target (verified live, Modbus example):
    /// - to an existing driver (`existing_driver`): "Insert" (`0xC066`) with the driver selected opens
    ///   "Equipment Selection" (list 4826);
    /// - otherwise, with a new driver: "Insert" with "IO Manager" selected opens "New Driver" (manufacturer 4817,
    ///   drivers 2584, equipment 4826; drivers already present on the target are omitted) and then "Driver Configuration",
    ///   which is accepted with its defaults. Vijeo creates `<Driver>01` with its first equipment `<Equipment>01`.
    ///
    /// Then renames the driver and equipment by editing their labels and, if `ip`/`unit_id` are set, enters them
    /// in "Equipment Configuration" (`0xC424`: IP 1000, Unit ID 1002, as in Modbus TCP). If anything fails after
    /// creation, deletes what was created (the new driver or equipment) and returns the error. Returns `(driver, equipment)`.
    pub fn add_equipment(&mut self, target: &str, spec: &NewEquipment) -> VijeoResult<(String, String)> {
        let ui = self.profile;
        let tree = self.tree()?;
        let titem = self.target_item(target)?;
        tree.expand(titem);
        let io = tree
            .children(titem)
            .into_iter()
            .find(|&c| tree.text(c).is_some_and(|t| t.eq_ignore_ascii_case(ui.io_manager_node)))
            .ok_or_else(|| VijeoError::Internal(format!("\"{}\" was not found under \"{target}\" in the Navigator", ui.io_manager_node)))?;
        tree.expand(io);
        // Vijeo may open "Equipment Configuration" automatically for the new equipment (verified when adding
        // equipment to ModbusTCP): fill it there. Any configuration error is returned after locating the nodes
        // so that the newly created items can be deleted.
        let mut configured = false;
        let pending: Option<VijeoError>;
        let (drv, eq, created_driver) = match &spec.existing_driver {
            Some(name) => {
                let d = tree
                    .children(io)
                    .into_iter()
                    .find(|&c| tree.text(c).is_some_and(|t| node_name(&t).eq_ignore_ascii_case(name)))
                    .ok_or_else(|| VijeoError::Internal(format!("driver \"{name}\" was not found in the Navigator")))?;
                tree.expand(d);
                let before = tree.children(d);
                if !tree.focus(d) {
                    return Err(VijeoError::Internal(format!("failed to select driver \"{name}\" in the Navigator")));
                }
                std::thread::sleep(Duration::from_millis(100));
                self.command(ui.cmd_insert)?;
                let dlg = self.wait_dialog("Equipment Selection", |d| d.has_control(ui.equipment_list) && !d.has_control(ui.new_driver_manufacturer))?;
                choose_equipment(ui, &dlg, spec)?;
                pending = self.auto_equipment_config("add equipment", spec, &mut configured)?;
                let eq = self.wait_until("add equipment", self.t.call, |p| {
                    let t = p.tree().ok()?;
                    t.expand(d);
                    t.children(d).into_iter().find(|c| !before.contains(c))
                })?;
                (d, eq, false)
            }
            None => {
                let before = tree.children(io);
                if !tree.focus(io) {
                    return Err(VijeoError::Internal(format!("failed to select \"{}\" in the Navigator", ui.io_manager_node)));
                }
                std::thread::sleep(Duration::from_millis(100));
                self.command(ui.cmd_insert)?;
                let dlg = self.wait_dialog("New Driver", |d| d.has_control(ui.new_driver_manufacturer) && d.has_control(ui.new_driver_list))?;
                let cancel = |d: &UiDialog, e: VijeoError| {
                    let _ = d.click(IDCANCEL);
                    e
                };
                let makers = dlg.combo_items(ui.new_driver_manufacturer);
                let m = pick(&makers, &spec.manufacturer).map_err(|why| cancel(&dlg, VijeoError::invalid("manufacturer", why)))?;
                let before_drivers = dlg.list_items(ui.new_driver_list);
                if !dlg.select(ui.new_driver_manufacturer, m) {
                    return Err(cancel(&dlg, VijeoError::Internal("failed to select manufacturer in New Driver".into())));
                }
                let drivers = wait_items_update(&before_drivers, Duration::from_millis(700), Duration::from_millis(150), || dlg.list_items(ui.new_driver_list));
                let k = pick(&drivers, &spec.driver).map_err(|why| {
                    cancel(
                        &dlg,
                        VijeoError::invalid(
                            "driver",
                            format!("{why} (from \"{}\"). Drivers already on the target do not appear in New Driver: to add equipment to an existing driver, specify its project name", makers[m]),
                        ),
                    )
                })?;
                let before_equips = dlg.list_items(ui.equipment_list);
                if !dlg.list_select(ui.new_driver_list, k) {
                    return Err(cancel(&dlg, VijeoError::Internal("failed to select driver in New Driver".into())));
                }
                let _ = wait_items_update(&before_equips, Duration::from_millis(700), Duration::from_millis(150), || dlg.list_items(ui.equipment_list));
                choose_equipment(ui, &dlg, spec)?;
                pending = self.auto_equipment_config("create driver", spec, &mut configured)?;
                let (d, eq) = self.wait_until("create driver", self.t.call, |p| {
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
            let (item, what) = if created_driver { (drv, "the driver") } else { (eq, "the equipment") };
            let tail = match self.delete_node(item) {
                Ok(()) => format!("; rolled back {what} that had been created"),
                Err(d) => format!("; {what} remained created and could not be deleted: {d}"),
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

    /// Finishes dialogs following New Driver / Equipment Selection. If Vijeo opens "Equipment Configuration", sets
    /// IP and Unit ID (if requested) and clicks OK; a missing field does not abort: it accepts the defaults and returns
    /// the error as `Ok(Some(error))` so the caller can delete what was created.
    fn auto_equipment_config(&mut self, op: &str, spec: &NewEquipment, configured: &mut bool) -> VijeoResult<Option<VijeoError>> {
        let Some(dlg) = self.finish_device_dialogs(op)? else { return Ok(None) };
        let problem = fill_equipment_config(self.profile, &dlg, spec).err();
        std::thread::sleep(Duration::from_millis(100));
        dlg.click(IDOK);
        *configured = true;
        self.wait_config_closed(op)?;
        if let Some(again) = self.finish_device_dialogs(op)? {
            let _ = again.click(IDCANCEL);
            return Err(VijeoError::Internal(format!("{op}: \"Equipment Configuration\" reopened")));
        }
        Ok(problem)
    }

    /// Waits for "Equipment Configuration" to close after clicking OK (the click is asynchronous). If Vijeo warns
    /// about an invalid value, dismisses the warning and cancels the dialog, returning the message as an error.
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
                return Err(VijeoError::invalid("equipment", format!("{op}: Vijeo rejected the equipment configuration: {text}")));
            }
            if !ds.iter().any(|d| d.info.title.contains("Equipment Configuration")) {
                return Ok(());
            }
            backoff.sleep();
        }
        Err(VijeoError::Internal(format!("{op}: \"Equipment Configuration\" did not close after OK")))
    }

    /// Sets names, IP, and Unit ID of the newly created driver/equipment (IP and Unit ID only if not already set
    /// in the configuration dialog opened automatically by Vijeo).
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
            return Err(VijeoError::Internal("failed to select equipment in the Navigator".into()));
        }
        std::thread::sleep(Duration::from_millis(100));
        let ui = self.profile;
        self.command(ui.cmd_equipment_config)?;
        let dlg = self.wait_dialog("Equipment Configuration", |d| d.info.title.contains("Equipment Configuration") || d.has_control(ui.equip_ip))?;
        if let Err(e) = fill_equipment_config(ui, &dlg, spec) {
            let _ = dlg.click(IDCANCEL);
            return Err(e);
        }
        std::thread::sleep(Duration::from_millis(100));
        dlg.click(IDOK);
        self.wait_config_closed("configure equipment")?;
        match self.finish_device_dialogs("configure equipment")? {
            None => Ok(()),
            Some(again) => {
                let _ = again.click(IDCANCEL);
                Err(VijeoError::Internal("\"Equipment Configuration\" reopened".into()))
            }
        }
    }

    /// Finishes dialogs following New Driver / Equipment Selection / Equipment Configuration: "Driver
    /// Configuration" is accepted as-is; an alert becomes an error with its text; other known dialogs are answered.
    /// Returns `None` once no dialogs appear for a quiet period, or `Some(dlg)` if "Equipment Configuration" opens.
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
                    } else if d.info.message_box && !matches!(classify(self.profile, &d), Answer::Click(..) | Answer::Fill(..)) {
                        let text = d.info.text.clone();
                        let _ = d.click(if d.button_ids().contains(&IDOK) { IDOK } else { IDCANCEL });
                        return Err(VijeoError::invalid("equipment", format!("{op}: Vijeo warned \"{text}\"")));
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

/// Fills IP and Unit ID (whichever `spec` requests) in "Equipment Configuration". Does not click OK.
fn fill_equipment_config(ui: &UiProfile, dlg: &UiDialog, spec: &NewEquipment) -> VijeoResult<()> {
    let missing = |field: &str, what: &str| VijeoError::invalid(field, format!("this equipment's configuration has no {what} field (only network equipment such as Modbus TCP)"));
    if let Some(ip) = spec.ip {
        if !dlg.set_ip(ui.equip_ip, ip) {
            return Err(missing("ip_address", "IP address"));
        }
    }
    if let Some(u) = spec.unit_id {
        if !dlg.has_control(ui.equip_unit_id) || !dlg.enter_text(ui.equip_unit_id, &u.to_string()) {
            return Err(missing("unit_id", "Unit ID"));
        }
    }
    Ok(())
}

/// Picks the equipment type from the equipment list (New Driver or Equipment Selection) and clicks OK.
fn choose_equipment(ui: &UiProfile, dlg: &UiDialog, spec: &NewEquipment) -> VijeoResult<()> {
    let items = dlg.list_items(ui.equipment_list);
    let i = match &spec.equipment_type {
        Some(w) => pick(&items, w).map_err(|why| {
            let _ = dlg.click(IDCANCEL);
            VijeoError::invalid("equipment_type", why)
        })?,
        None if !items.is_empty() => 0,
        None => {
            let _ = dlg.click(IDCANCEL);
            return Err(VijeoError::Internal("equipment type list is empty".into()));
        }
    };
    if !dlg.list_select(ui.equipment_list, i) {
        let _ = dlg.click(IDCANCEL);
        return Err(VijeoError::Internal("failed to select equipment type".into()));
    }
    std::thread::sleep(Duration::from_millis(100));
    dlg.click(IDOK);
    Ok(())
}
