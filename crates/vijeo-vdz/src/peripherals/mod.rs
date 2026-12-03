//! Offline decoders and editors for Vijeo-Designer 6.3 target peripherals:
//!
//! - [`data_files`]: `DataFileList/*` streams (`DataFiles.dll`) and `.vdz` `DataFilesBackup/T_<N>/`
//!   archive synchronization (`Sound`, `Text`, `Video`, `Browser`, `FEP`, download destination).
//! - [`function_keys`]: target `FunctionKeyManagerStorage/FunctionKeyManagerStream`
//!   (`DDTTagDatabase.dll` + `MainDocument.dll`) and `IlluminatedSwitchStorage/IlluminatedSwitchStream`
//!   (`HMIManagers.dll`).
//! - [`forms_prefs`]: `MainDocumentData` Backlight, TimeZone/DST & input peripherals (`MainDocument.dll`),
//!   `EmailManager/EmailManager` (`HMIManagers.dll`), `PrimaryTarget/Document` Printer block
//!   (`TaylorWBCOM.dll`), and `FormsAndGroups/FormList` (`FormManagerUI.dll`).

pub mod data_files;
pub mod forms_prefs;
pub mod function_keys;

use std::io::Cursor;
use std::path::Path;

use cfb::CompoundFile;
use vijeo_core::{VijeoError, VijeoResult};

use crate::swx;

pub use data_files::{
    add_data_file, add_data_file_in_cfb, delete_data_file, delete_data_file_in_cfb, edit_data_files_properties,
    list_data_files, list_data_files_from_cfb, parse_data_file_category_stream, parse_data_file_list,
    parse_data_files_folder_properties, parse_data_files_properties, serialize_data_file_category_stream,
    serialize_data_file_list, serialize_data_files_folder_properties, serialize_data_files_properties,
    AddDataFileRequest, DataFileBackupEntry, DataFileCategory, DataFileDownloadTo, DataFileEntry,
    DataFileMutationOutcome, DataFilesFolderConfig, DataFilesInventory, DataFilesProperties,
    DataFilesPropertiesEdits, RawDataFileEntry,
};
pub use forms_prefs::{
    edit_backlight_timezone, edit_email_config, edit_printer_config, edit_target_peripherals, list_forms,
    parse_email_manager, parse_form_list, parse_main_document_data, parse_printer_config,
    patch_printer_config, read_backlight_timezone, read_email_config, read_printer_config,
    read_target_peripherals, serialize_email_manager, serialize_main_document_data, AlarmBacklightConfig,
    AlarmBacklightSeverityRule, BacklightBrightnessMode, BacklightConfig, BacklightTimeZoneConfig,
    BacklightTimeZoneEdits, DstAdjustmentType, DstRuleConfig, DstWeekRule, EmailConfig, EmailConfigEdits,
    EmailGroupConfig, EmailServerConfig, FormListHeader, FormSummary, FormsReport, InputPeripheralsConfig,
    MainDocumentDataRaw, PaperOrientation, PaperSize, PrinterConfig, PrinterConfigEdits,
    PrinterFlowControl, PrinterParity, PrinterStopBits, PrinterType, TargetPeripheralsEdits,
    TargetPeripheralsReport, TimeZoneConfig, UsbKeyboardLanguage,
};
pub use function_keys::{
    edit_function_key, edit_illuminated_switch, list_function_keys, list_illuminated_switches,
    parse_function_key_stream, parse_illuminated_switch_stream, serialize_function_key_stream,
    serialize_illuminated_switch_stream, AlarmSwitchOperation, FunctionKeyActionList,
    FunctionKeyActionSpec, FunctionKeyEdit, FunctionKeyEntry, FunctionKeyId, FunctionKeyModifiers,
    FunctionKeyOperationCondition, FunctionKeyRaw, FunctionKeyStateRaw, FunctionKeyStreamRaw,
    FunctionKeysReport, IlluminatedSwitchEdit, IlluminatedSwitchInfo, IlluminatedSwitchLampState,
    IlluminatedSwitchRaw, IlluminatedSwitchStreamRaw, IlluminatedSwitchesReport, LampBlink, LampColor,
    LampMode,
};

pub type Cfb = CompoundFile<Cursor<Vec<u8>>>;

pub(crate) const END_MARK: u32 = 0x1CED_50DA;

/// Resolves the storage name (`Target1`, `Target2`, ...) for `target_index`.
pub(crate) fn target_storage_name(cfb: &Cfb, target_index: usize) -> VijeoResult<String> {
    swx::target_storages(cfb)
        .into_iter()
        .nth(target_index)
        .ok_or_else(|| VijeoError::invalid("target_index", format!("target index {target_index} out of range")))
}

/// Resolves `/Targets/<TargetStorage>` for `target_index`.
pub(crate) fn target_base(cfb: &Cfb, target_index: usize) -> VijeoResult<String> {
    Ok(format!("/Targets/{}", target_storage_name(cfb, target_index)?))
}

/// Finds the target's main component storage (`/Targets/<Target>/Component <M>`) by locating
/// `MainDocumentData`. Never hardcodes `Component 1` because multi-target and migrated projects
/// may place the main document under `Component 3`, `Component 5`, etc.
pub(crate) fn target_main_component(cfb: &Cfb, target_index: usize) -> VijeoResult<String> {
    let base = target_base(cfb, target_index)?;
    let Ok(entries) = cfb.read_storage(&base) else {
        return Err(VijeoError::Internal(format!("target storage {base} is not readable")));
    };
    let mut comps: Vec<(u32, String)> = entries
        .filter(|e| e.is_storage())
        .filter_map(|e| {
            let num: u32 = e.name().strip_prefix("Component ")?.trim().parse().ok()?;
            Some((num, e.name().to_owned()))
        })
        .collect();
    comps.sort();
    for (_, name) in &comps {
        let candidate = format!("{base}/{name}");
        if cfb.is_stream(format!("{candidate}/MainDocumentData")) {
            return Ok(candidate);
        }
    }
    if let Some((_, first)) = comps.first() {
        return Ok(format!("{base}/{first}"));
    }
    Err(VijeoError::Internal(format!("no Component storage found under {base}")))
}

/// Ensures every intermediate storage along `storage_path` (e.g. `/Targets/Target1/Component 1/EmailManager`) exists.
pub(crate) fn ensure_storage(cfb: &mut Cfb, storage_path: &str) -> VijeoResult<()> {
    let trimmed = storage_path.trim_matches('/');
    if trimmed.is_empty() {
        return Ok(());
    }
    let mut cur = String::new();
    for part in trimmed.split('/') {
        cur.push('/');
        cur.push_str(part);
        if !cfb.is_storage(&cur) {
            cfb.create_storage(&cur)
                .map_err(|e| VijeoError::Internal(format!("failed to create storage {cur}: {e}")))?;
        }
    }
    Ok(())
}

/// Opens either a `.vdz` archive or a standalone `.SwxCF` file into memory.
pub(crate) fn open_vdz_or_swx(path: &Path) -> VijeoResult<Cfb> {
    let lower = path.to_string_lossy().to_ascii_lowercase();
    if lower.ends_with(".swxcf") {
        swx::open_swx(path)
    } else {
        swx::open_vdz(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::swx;
    use std::path::{Path, PathBuf};

    fn repo_corpus(rel: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join(rel)
    }

    fn unique_temp_path(stem: &str, ext: &str) -> PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!("vijeo_periph_{stem}_{}_{n}.{ext}", std::process::id()))
    }

    #[test]
    fn data_files_binary_roundtrip_synthetic() {
        let cats: Vec<String> = data_files::DEFAULT_CATEGORIES.iter().map(|s| (*s).to_owned()).collect();
        let list_bytes = serialize_data_file_list(&cats);
        assert_eq!(list_bytes.len(), 83);
        assert_eq!(parse_data_file_list(&list_bytes).unwrap(), cats);

        let props = DataFilesProperties {
            version: 6,
            flags: 0,
            download_to_raw: 1,
            download_to: Some(DataFileDownloadTo::SecondaryDrive),
        };
        let props_bytes = serialize_data_files_properties(&props);
        assert_eq!(props_bytes.len(), 10);
        assert_eq!(parse_data_files_properties(&props_bytes).unwrap(), props);

        let entries = vec![data_files::RawDataFileEntry {
            flags: 0,
            alias: "AlarmBeep".to_owned(),
            data_file_path: "beep.wav".to_owned(),
            timestamp: 0x01DB_0000_1234_5678,
        }];
        let cat_bytes = serialize_data_file_category_stream(6, &entries);
        let (ver, parsed) = parse_data_file_category_stream(&cat_bytes).unwrap();
        assert_eq!(ver, 6);
        assert_eq!(parsed, entries);

        let folder = DataFilesFolderConfig {
            category: DataFileCategory::Browser,
            version: 7,
            option: 0,
            folder_path: "C:\\WebDocs".to_owned(),
            folder_date_stamp: 42,
        };
        let fb = serialize_data_files_folder_properties(&folder);
        assert_eq!(parse_data_files_folder_properties(DataFileCategory::Browser, &fb).unwrap(), folder);
    }

    #[test]
    fn function_keys_binary_roundtrip_synthetic() {
        let empty = FunctionKeyStreamRaw::default();
        let empty_bytes = serialize_function_key_stream(&empty);
        assert_eq!(
            empty_bytes,
            vec![0x02, 0x00, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xDA, 0x50, 0xED, 0x1C, 0x00]
        );
        assert_eq!(parse_function_key_stream(&empty_bytes).unwrap(), empty);
    }

    #[test]
    fn email_manager_binary_roundtrip_synthetic() {
        let empty = EmailConfig { stream_present: true, ..EmailConfig::default() };
        let empty_bytes = serialize_email_manager(&empty);
        assert_eq!(empty_bytes.len(), 29);
        assert_eq!(parse_email_manager(&empty_bytes).unwrap(), empty);

        let populated = EmailConfig {
            stream_present: true,
            version: 1,
            enabled: true,
            next_server_id: 2,
            next_group_id: 2,
            selected_server_id: 1,
            servers: vec![EmailServerConfig {
                server_id: 1,
                address: "smtp.example.com".to_owned(),
                port: 587,
                auth_enabled: true,
                username: "hmi@example.com".to_owned(),
                password: "secret".to_owned(),
                sender_name: "Plant HMI".to_owned(),
                reply_address: "noreply@example.com".to_owned(),
                retry_count: 3,
                time_before_retry: 30,
                is_selected: true,
            }],
            groups: vec![EmailGroupConfig {
                email_id: 1,
                server_id: 1,
                alias_name: "Operators".to_owned(),
                email_address: "ops@example.com".to_owned(),
            }],
        };
        let bytes = serialize_email_manager(&populated);
        assert_eq!(parse_email_manager(&bytes).unwrap(), populated);
    }

    #[test]
    fn corpus_all_streams_roundtrip_and_edits() {
        let candidates = [
            repo_corpus("docs/reference/vd-6.3/corpus/McpAlarmas.vdz"),
            repo_corpus("docs/reference/vd-6.3/corpus/McpCarpetas.vdz"),
            repo_corpus("docs/reference/vd-6.3/corpus/McpDosTargets.vdz"),
            repo_corpus("docs/reference/vd-6.3/corpus/cosas/cosas.SwxCF"),
            repo_corpus("docs/reference/vd-6.3/corpus/analogicalarm/analogicalarm.SwxCF"),
            repo_corpus("print/demo_planta/PlantaDemo.vdz"),
            PathBuf::from(r"C:\Users\Operador\Documents\SET03\EZEIZA_SET3.vdz"),
            PathBuf::from(r"C:\Users\Operador\Documents\SET03\reimportado.vdz"),
            PathBuf::from(r"C:\Users\Public\Documents\Vijeo-Designer 6.3\Vijeo-Manager\Samples\Application\Manual_GXU\Manual_GXU.SwxCF"),
        ];

        for path in candidates {
            if !path.is_file() {
                continue;
            }
            let mut cfb = open_vdz_or_swx(&path).unwrap_or_else(|e| panic!("open {}: {e}", path.display()));
            let targets = swx::target_storages(&cfb);
            assert!(!targets.is_empty(), "{} has no targets", path.display());

            for (ti, target_name) in targets.iter().enumerate() {
                let comp = target_main_component(&cfb, ti).unwrap();

                // 1. MainDocumentData roundtrip (exact match up to serialized length; ignores Vijeo stale tail).
                let md_bytes = swx::stream(&mut cfb, &format!("{comp}/MainDocumentData")).unwrap();
                let md_raw = parse_main_document_data(&md_bytes)
                    .unwrap_or_else(|e| panic!("MainDocumentData {} T{ti}: {e}", path.display()));
                let md_re = serialize_main_document_data(&md_raw);
                assert_eq!(
                    md_re.as_slice(),
                    &md_bytes[..md_re.len()],
                    "MainDocumentData byte mismatch on {} target {ti}",
                    path.display()
                );

                // 2. EmailManager byte-exact roundtrip when present.
                if let Some(em_bytes) = swx::stream(&mut cfb, &format!("{comp}/EmailManager/EmailManager")) {
                    let em = parse_email_manager(&em_bytes)
                        .unwrap_or_else(|e| panic!("EmailManager {} T{ti}: {e}", path.display()));
                    let em_re = serialize_email_manager(&em);
                    assert_eq!(em_re, em_bytes, "EmailManager mismatch on {} T{ti}", path.display());
                }

                // 3. FunctionKeyManagerStream roundtrip when present (note: Vijeo calls IStream::SetSize(pos+1)
                // without writing the final padding byte, so the trailing byte may retain old sector data).
                if let Some(fk_bytes) =
                    swx::stream(&mut cfb, &format!("{comp}/FunctionKeyManagerStorage/FunctionKeyManagerStream"))
                {
                    let fk = parse_function_key_stream(&fk_bytes)
                        .unwrap_or_else(|e| panic!("FunctionKey {} T{ti}: {e}", path.display()));
                    let fk_re = serialize_function_key_stream(&fk);
                    assert_eq!(fk_re.len(), fk_bytes.len(), "FunctionKey len mismatch on {} T{ti}", path.display());
                    assert_eq!(
                        &fk_re[..fk_re.len() - 1],
                        &fk_bytes[..fk_bytes.len() - 1],
                        "FunctionKey payload mismatch on {} T{ti}",
                        path.display()
                    );
                }

                // 4. IlluminatedSwitchStream byte-exact roundtrip when present.
                if let Some(sw_bytes) =
                    swx::stream(&mut cfb, &format!("{comp}/IlluminatedSwitchStorage/IlluminatedSwitchStream"))
                {
                    let sw = parse_illuminated_switch_stream(&sw_bytes)
                        .unwrap_or_else(|e| panic!("IlluminatedSwitch {} T{ti}: {e}", path.display()));
                    let sw_re = serialize_illuminated_switch_stream(&sw);
                    assert_eq!(sw_re, sw_bytes, "IlluminatedSwitch mismatch on {} T{ti}", path.display());
                }

                // 5. Printer no-op patch byte-exact roundtrip.
                let doc_path = format!("/Targets/{target_name}/PrimaryTarget/Document");
                let doc_bytes = swx::stream(&mut cfb, &doc_path).unwrap();
                let (patched, _) = patch_printer_config(&doc_bytes, &PrinterConfigEdits::default())
                    .unwrap_or_else(|e| panic!("Printer {} T{ti}: {e}", path.display()));
                assert_eq!(patched, doc_bytes, "Printer no-op mismatch on {} T{ti}", path.display());

                // 6. Full aggregate read succeeds.
                let report = read_target_peripherals(&mut cfb, ti)
                    .unwrap_or_else(|e| panic!("read_target_peripherals {} T{ti}: {e}", path.display()));
                assert_eq!(report.target_index, ti);
                assert!(report.forms.stream_present);
            }
        }
    }

    #[test]
    fn corpus_vdz_data_files_add_list_delete_sync() {
        let src = repo_corpus("docs/reference/vd-6.3/corpus/McpCarpetas.vdz");
        if !src.is_file() {
            return;
        }
        let dest = unique_temp_path("df_sync", "vdz");
        let wav_bytes = b"RIFF\x24\x00\x00\x00WAVEfmt ".to_vec();

        let added = add_data_file(
            &src,
            &dest,
            0,
            &AddDataFileRequest {
                category: DataFileCategory::Sound,
                alias: "BeepAlarm".to_owned(),
                file_name: Some("beep_alarm.wav".to_owned()),
                source_path: None,
                bytes: Some(wav_bytes.clone()),
                data_file_path: None,
                download_to: Some(DataFileDownloadTo::SecondaryDrive),
                overwrite: false,
            },
        )
        .unwrap();
        assert_eq!(added.alias, "BeepAlarm");
        assert_eq!(added.backup_zip_path.as_deref(), Some("DataFilesBackup/T_1/Sound/BeepAlarm.wav"));
        assert_eq!(added.total_in_category, 1);

        let inv = list_data_files(&dest, 0).unwrap();
        assert_eq!(inv.properties.download_to, Some(DataFileDownloadTo::SecondaryDrive));
        assert_eq!(inv.entries.len(), 1);
        assert_eq!(inv.entries[0].alias, "BeepAlarm");
        assert_eq!(inv.entries[0].has_backup_in_vdz, Some(true));
        assert!(inv.backup_files.iter().any(|b| b.zip_path == "DataFilesBackup/T_1/Sound/BeepAlarm.wav" && b.size_bytes == wav_bytes.len() as u64));

        // Delete in-place and confirm both .SwxCF entry and ZIP backup file are removed.
        let deleted = delete_data_file(&dest, &dest, 0, DataFileCategory::Sound, "BeepAlarm").unwrap();
        assert_eq!(deleted.total_in_category, 0);
        let inv_after = list_data_files(&dest, 0).unwrap();
        assert!(inv_after.entries.is_empty());
        assert!(!inv_after.backup_files.iter().any(|b| b.zip_path.contains("BeepAlarm.wav")));

        let _ = std::fs::remove_file(&dest);
    }

    #[test]
    fn corpus_edit_function_keys_backlight_timezone_email_printer() {
        let src = repo_corpus("docs/reference/vd-6.3/corpus/McpCarpetas.vdz");
        if !src.is_file() {
            return;
        }
        let mut cfb = swx::open_vdz(&src).unwrap();

        // 1. Add F1 function key with ChangePanel + BitToggle + interlock + security + hold delay.
        let fk = edit_function_key(
            &mut cfb,
            0,
            &FunctionKeyEdit {
                key: FunctionKeyId::F1,
                modifiers: FunctionKeyModifiers { shift: true, ctrl: false, alt: false },
                remove: false,
                states: Some(vec![FunctionKeyActionList {
                    condition_raw: 0,
                    condition: Some(FunctionKeyOperationCondition::WhenTouch),
                    actions: vec![
                        function_keys::FunctionKeyActionSpec::ChangePanel { panel_id: "2".to_owned() },
                        function_keys::FunctionKeyActionSpec::BitToggle { variable: "HMI.CmdStart".to_owned() },
                    ],
                }]),
                interlock_enabled: Some(true),
                interlock_expr: Some("HMI.Permissive".to_owned()),
                security_group_id: Some("Operators".to_owned()),
                hold_delay_enabled: Some(true),
                hold_delay: Some(2),
            },
        )
        .unwrap();
        assert_eq!(fk.key, FunctionKeyId::F1);
        assert!(fk.modifiers.shift);
        assert_eq!(fk.states.len(), 1);
        assert_eq!(fk.states[0].actions.len(), 2);
        assert!(fk.interlock_enabled);
        assert_eq!(fk.security_group_id, "Operators");
        assert_eq!(fk.hold_delay, Some(2));

        let listed = list_function_keys(&mut cfb, 0).unwrap();
        assert_eq!(listed.keys.len(), 1);
        assert_eq!(listed.keys[0], fk);

        // Remove F1 and verify empty.
        edit_function_key(
            &mut cfb,
            0,
            &FunctionKeyEdit {
                key: FunctionKeyId::F1,
                modifiers: FunctionKeyModifiers { shift: true, ctrl: false, alt: false },
                remove: true,
                states: None,
                interlock_enabled: None,
                interlock_expr: None,
                security_group_id: None,
                hold_delay_enabled: None,
                hold_delay: None,
            },
        )
        .unwrap();
        assert!(list_function_keys(&mut cfb, 0).unwrap().keys.is_empty());

        // 2. Edit Backlight, TimeZone, Email, Printer in one batched edit_target_peripherals call.
        let updated = edit_target_peripherals(
            &mut cfb,
            0,
            &TargetPeripheralsEdits {
                backlight_timezone: Some(BacklightTimeZoneEdits {
                    backlight_saver_enabled: Some(true),
                    backlight_timeout_minutes: Some(15),
                    backlight_brightness_mode: Some(BacklightBrightnessMode::ExtendedDimming),
                    timezone_bias_minutes: Some(180),
                    timezone_display_text: Some("(UTC-03:00) City of Buenos Aires".to_owned()),
                    auto_adjust_clock: Some(false),
                    usb_keyboard_enabled: Some(true),
                    usb_keyboard_language: Some(UsbKeyboardLanguage::Spanish),
                    ..Default::default()
                }),
                email: Some(EmailConfigEdits {
                    enabled: Some(true),
                    servers: Some(vec![EmailServerConfig {
                        server_id: 0,
                        address: "mail.plant.local".to_owned(),
                        port: 25,
                        sender_name: "HMI-01".to_owned(),
                        reply_address: "hmi01@plant.local".to_owned(),
                        ..Default::default()
                    }]),
                    groups: Some(vec![EmailGroupConfig {
                        email_id: 0,
                        server_id: 0,
                        alias_name: "Alarms".to_owned(),
                        email_address: "alarms@plant.local".to_owned(),
                    }]),
                    selected_server_id: None,
                }),
                printer: Some(PrinterConfigEdits {
                    enabled: Some(true),
                    printer_type: Some(PrinterType::Pcl),
                    port: Some("LPR".to_owned()),
                    ip_address: Some("192.168.10.50".to_owned()),
                    orientation: Some(PaperOrientation::Landscape),
                    paper_size: Some(PaperSize::Letter),
                    ..Default::default()
                }),
                data_files_properties: Some(DataFilesPropertiesEdits {
                    download_to: Some(DataFileDownloadTo::OptionalDrive),
                    browser_folder_path: None,
                    fep_folder_path: None,
                }),
            },
        )
        .unwrap();

        assert!(updated.backlight_timezone.backlight.saver_enabled);
        assert_eq!(updated.backlight_timezone.backlight.timeout_minutes, Some(15));
        assert_eq!(
            updated.backlight_timezone.backlight.brightness_mode,
            Some(BacklightBrightnessMode::ExtendedDimming)
        );
        let tz = updated.backlight_timezone.timezone.unwrap();
        assert_eq!(tz.bias_minutes, 180);
        assert_eq!(tz.display_text, "(UTC-03:00) City of Buenos Aires");
        assert!(updated.backlight_timezone.input_peripherals.usb_keyboard_enabled);
        assert_eq!(
            updated.backlight_timezone.input_peripherals.usb_keyboard_language,
            Some(UsbKeyboardLanguage::Spanish)
        );

        assert!(updated.email.enabled);
        assert_eq!(updated.email.servers.len(), 1);
        assert_eq!(updated.email.servers[0].server_id, 1);
        assert_eq!(updated.email.groups.len(), 1);
        assert_eq!(updated.email.groups[0].server_id, 1);

        assert!(updated.printer.enabled);
        assert_eq!(updated.printer.printer_type, Some(PrinterType::Pcl));
        assert_eq!(updated.printer.port, "LPR");
        assert_eq!(updated.printer.ip_address, "192.168.10.50");
        assert_eq!(updated.printer.orientation, Some(PaperOrientation::Landscape));
        assert_eq!(updated.printer.paper_size, Some(PaperSize::Letter));

        assert_eq!(updated.data_files.properties.download_to, Some(DataFileDownloadTo::OptionalDrive));
    }

    #[test]
    fn corpus_illuminated_switch_edit_roundtrip() {
        let path = PathBuf::from(r"C:\Users\Operador\Documents\SET03\reimportado.vdz");
        if !path.is_file() {
            return;
        }
        let mut cfb = swx::open_vdz(&path).unwrap();
        let before = list_illuminated_switches(&mut cfb, 0).unwrap();
        assert!(before.stream_present);
        assert_eq!(before.switches.len(), 5);

        let edited = edit_illuminated_switch(
            &mut cfb,
            0,
            2,
            &IlluminatedSwitchEdit {
                lamp_enabled: Some(true),
                lamp_mode: Some(LampMode::Variable),
                lamp_variable_expr: Some("HMI.RunLamp".to_owned()),
                variable_on_lamp: Some(IlluminatedSwitchLampState {
                    enabled: true,
                    color_raw: LampColor::Green.to_raw(),
                    color: Some(LampColor::Green),
                    blink_raw: LampBlink::Fast.to_raw(),
                    blink: Some(LampBlink::Fast),
                    dim: false,
                }),
                switch_enabled: Some(true),
                link_to_function_key: Some(true),
                linked_key: Some(FunctionKeyId::F2),
                alarm_operation: Some(AlarmSwitchOperation::AlarmAckAll),
                ..Default::default()
            },
        )
        .unwrap();

        assert_eq!(edited.switch_no, 2);
        assert!(edited.lamp_enabled);
        assert_eq!(edited.lamp_mode, Some(LampMode::Variable));
        assert_eq!(edited.lamp_variable_expr.as_deref(), Some("HMI.RunLamp"));
        assert_eq!(edited.variable_on_lamp.color, Some(LampColor::Green));
        assert_eq!(edited.variable_on_lamp.blink, Some(LampBlink::Fast));
        assert_eq!(edited.linked_key, FunctionKeyId::F2);
        assert_eq!(edited.alarm_operation, Some(AlarmSwitchOperation::AlarmAckAll));

        let reread = list_illuminated_switches(&mut cfb, 0).unwrap();
        assert_eq!(reread.switches[1], edited);
    }

    #[test]
    fn function_key_always_writes_all_three_states_and_resolves_tag_oids() {
        let src = repo_corpus("docs/reference/vd-6.3/corpus/McpAlarmas.vdz");
        if !src.is_file() {
            return;
        }
        let mut cfb = swx::open_vdz(&src).unwrap();

        let t_bytes = swx::stream(&mut cfb, "/Services/TagDatabase").unwrap();
        let ns_bytes = swx::stream(&mut cfb, "/Services/NameServer").unwrap();
        let mut db = crate::tagdb::TagDb::parse(t_bytes, ns_bytes).unwrap();
        db.select(0).unwrap();
        let real_var = db.vars.first().expect("corpus has at least one variable").name.clone();

        let fk = edit_function_key(
            &mut cfb,
            0,
            &FunctionKeyEdit {
                key: FunctionKeyId::F2,
                modifiers: FunctionKeyModifiers::default(),
                remove: false,
                states: Some(vec![FunctionKeyActionList {
                    condition_raw: 0,
                    condition: Some(FunctionKeyOperationCondition::WhenTouch),
                    actions: vec![FunctionKeyActionSpec::BitToggle { variable: real_var.clone() }],
                }]),
                interlock_enabled: None,
                interlock_expr: None,
                security_group_id: None,
                hold_delay_enabled: None,
                hold_delay: None,
            },
        )
        .unwrap();
        // Public API keeps only non-empty states for clean JSON output.
        assert_eq!(fk.states.len(), 1);
        assert_eq!(fk.states[0].condition, Some(FunctionKeyOperationCondition::WhenTouch));

        // Raw binary stream MUST contain all 3 states [0, 1, 2] for BuildJava.dll FUN_609267f0
        // and real TagDb OIDs (`:1.<id>,`) instead of placeholder `:2.0,`.
        let comp = target_main_component(&cfb, 0).unwrap();
        let stream_bytes =
            swx::stream(&mut cfb, &format!("{comp}/FunctionKeyManagerStorage/FunctionKeyManagerStream")).unwrap();
        let raw = parse_function_key_stream(&stream_bytes).unwrap();
        assert_eq!(raw.primary_keys.len(), 1);
        let states = &raw.primary_keys[0].states;
        assert_eq!(states.len(), 3);
        assert_eq!(states.iter().map(|s| s.condition_raw).collect::<Vec<_>>(), vec![0, 1, 2]);
        assert_eq!(states[0].actions.len(), 1);
        assert!(states[1].actions.is_empty());
        assert!(states[2].actions.is_empty());
        match &states[0].actions[0].op {
            crate::widgets::action::Op::BitToggle(expr) => {
                assert!(
                    expr.raw.contains("{T,2:1."),
                    "expected resolved TagDb OID in expr.raw for {real_var}, got: {}",
                    expr.raw
                );
                assert!(!expr.raw.contains(":2.0,"), "unexpected placeholder OID in {}", expr.raw);
            }
            other => panic!("expected BitToggle op, got {other:?}"),
        }
    }

    #[test]
    fn data_file_text_normalizes_utf8_to_utf16le_bom_idempotently() {
        let src = repo_corpus("docs/reference/vd-6.3/corpus/McpCarpetas.vdz");
        if !src.is_file() {
            return;
        }
        let mut cfb = swx::open_vdz(&src).unwrap();

        // 1. Plain UTF-8 text is converted to UTF-16LE with FF FE BOM (Vijeo 6.3 Error 2096).
        let (_, ops1) = add_data_file_in_cfb(
            &mut cfb,
            0,
            &AddDataFileRequest {
                category: DataFileCategory::Text,
                alias: "NoticeTxt".to_owned(),
                file_name: Some("notice.txt".to_owned()),
                source_path: None,
                bytes: Some(b"Hello Vijeo\r\n".to_vec()),
                data_file_path: None,
                download_to: None,
                overwrite: false,
            },
        )
        .unwrap();
        let put1 = ops1
            .iter()
            .find_map(|op| match op {
                crate::vdz::DataFileOp::Put { bytes, .. } => Some(bytes.as_slice()),
                _ => None,
            })
            .expect("expected Put op");
        assert!(put1.starts_with(&[0xFF, 0xFE]));
        let decoded: String = String::from_utf16(
            &put1[2..].as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect::<Vec<_>>(),
        )
        .unwrap();
        assert_eq!(decoded, "Hello Vijeo\r\n");

        // 2. Already UTF-16LE + BOM bytes are preserved identically (no double BOM).
        let already_utf16 = put1.to_vec();
        let (_, ops2) = add_data_file_in_cfb(
            &mut cfb,
            0,
            &AddDataFileRequest {
                category: DataFileCategory::Text,
                alias: "NoticeTxt".to_owned(),
                file_name: Some("notice.txt".to_owned()),
                source_path: None,
                bytes: Some(already_utf16.clone()),
                data_file_path: None,
                download_to: None,
                overwrite: true,
            },
        )
        .unwrap();
        let put2 = ops2
            .iter()
            .find_map(|op| match op {
                crate::vdz::DataFileOp::Put { bytes, .. } => Some(bytes.as_slice()),
                _ => None,
            })
            .expect("expected Put op");
        assert_eq!(put2, already_utf16.as_slice());
    }
}
