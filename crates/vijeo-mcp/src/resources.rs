//! Recursos MCP (guías de referencia) para mantener `INSTRUCTIONS` y docstrings compactos.

use rmcp::model::{ListResourcesResult, ReadResourceResult, Resource, ResourceContents};
use rmcp::ErrorData as McpError;

struct Guide {
    uri: &'static str,
    name: &'static str,
    title: &'static str,
    description: &'static str,
    content: &'static str,
}

const GUIDES: &[Guide] = &[
    Guide {
        uri: "vijeo://guide/offline-tools",
        name: "offline-tools",
        title: "Guía de herramientas offline (.vdz)",
        description: "Edición, inspección, validación y ciclo de vida de paneles y configuración sin abrir Vijeo-Designer.",
        content: r#"# Herramientas offline (.vdz)

Las herramientas `vdz_*` y `target_config*` operan directamente sobre el `.vdz` en milisegundos sin abrir Vijeo-Designer (usa `--profile compact` para exponer sólo las 17 herramientas troncales y reducir tokens de esquema).
No escriben sobre ficheros que estén abiertos en el MCP (`project_save` + `project_close` antes). Al terminar cualquier edición offline sobre un `.vdz`, ejecuta **siempre** `vdz_validate` seguido de compilación real con `project_build` (`path`) cuando Vijeo-Frame esté disponible para verificar 0 errores reales de compilador.

## Inspección, renderizado, diff y documentación
- `vdz_overview`: resumen ejecutivo del proyecto en 1 sola llamada (target, modelo, resolución, red ETH1/ETH2, `initial_panel_id`, conteos de variables/carpetas/tipos, equipos/grupos de escaneo, resumen de paneles, acciones y subsistemas; `path` o `project`).
- `vdz_panel_list`: paneles base (con carpetas y `panel_ref` `BP:\...`), maestros y ventanas emergentes (`path` o `project` + `sync_from_ui`).
- `vdz_panel_objects`: lee objetos (posición, textos, variables, smart objects y widgets ricos como `BarGraph`, `Meter`, `Arc`, `Polyline`, `Polygon`, `Image`, `NativeList`, `TrendGraph`) de paneles base, maestros o popups directo del `.SwxCF` (`path` o `project` + `sync_from_ui`, sin portapapeles); admite filtros `kind`, `text` y paginación `limit`/`offset`.
- `vdz_panel_render`: renderiza un panel (base, popup o maestro) a SVG 1.1 en `< 10 ms` detectando objetos fuera de límites o solapados (`layout_issues`). Con `save_svg` guarda el SVG, con `save_png` guarda un PNG rasterizado y con `include_image: true` devuelve vista previa PNG en `ContentBlock::image` (omite el SVG del JSON salvo `include_svg: true`).
- `vdz_diff`: comparación semántica entre dos `.vdz`/`.SwxCF` (`path_a` vs `path_b`): targets, configuración de red/drivers/equipos, variables, pantallas, objetos gráficos, acciones y scripts; usa `summary_only: true` para un resumen rápido sin objetos ni scripts.
- `vdz_doc_export`: exporta documentación técnica completa en Markdown (`path` o `project`), con opción `save_to` para escribir a disco sin volcar el texto en tokens.
- `vdz_action_list` / `vdz_panel_report`: acciones globales y acciones de panel directamente desde `.SwxCF` (`path` o `project` + `sync_from_ui`); `vdz_action_list` admite paginación `limit`/`offset`.
- `vdz_subsystems`: lee seguridad (grupos, usuarios, política de contraseñas), recetas (grupos, ingredientes, recetas) y registro de datos (`data_logging`) con filtro `section`.
- `vdz_cross_references`: dónde se usa cada variable, variables sin usar (`only_unused`) y enlaces rotos (`only_broken`), con paginación `limit`/`offset`.
- `vdz_validate`: validación estática previa a compilación (enlaces rotos, acciones, variables, scripts con `include_scripts`, sin usar con `include_unused`).
- `target_config`: drivers, equipos (con `scan_group_details`: nombre, storage, `scan_rate_ms`, `data_sharing`), IP/máscara/puerta y propiedades de descarga.

## Lote transaccional multi-paso (`vdz_batch`)
- `vdz_batch`: abre el `.vdz`/`.SwxCF` una sola vez en memoria, ejecuta secuencialmente pasos de `variables`, `config`, `panel_create`, `panel_clone`, `panel_rename`, `panel_delete`, `panel_folder_create`, `panel_edit`, `panel_insert`, `actions`, `equipment_add`, `equipment_remove`, `scan_group_edit`, `security_users`, `recipes` y `data_logging`, valida opcionalmente con `validate_after` (`fail_on_validation_errors: true` por defecto) y escribe el `.vdz` atómicamente una sola vez (rollback limpio si cualquier paso o validación falla).

## Acciones, seguridad, recetas y registro de datos offline
- `vdz_action_edit`: crea, actualiza o elimina acciones globales y de panel (`add_global`, `update_global`, `delete_global`, `add_panel_action`, `update_panel_action`, `delete_panel_action`), resolviendo OIDs desde `TagDb` y compilando scripts vía `vijeo-script-x86.exe` (`save_as`, `overwrite`, `dry_run`).
- `vdz_security_user_edit`: crea, modifica o elimina usuarios y grupos de seguridad (`add`, `set`, `remove`, `add_group`, `remove_group`), inicializando automáticamente seguridad en proyectos con `/Document` corto (`has_user_db == 0`) o sin `SecurityManagerStream` y generando hashes compatibles con Vijeo 6.3 (`save_as`, `overwrite`, `dry_run`).
- `vdz_recipes_edit`: crea, modifica o elimina recetas, renombra grupos y crea nuevos grupos de recetas con `ingredients` incluso desde cero (`add_group`, `add_recipe`, `set_recipe`, `delete_recipe`, `rename_group`) directamente en `.vdz`.
- `vdz_datalogging_edit`: crea, modifica o elimina grupos de registro de datos y cambia horario (`add_group`, `set_group`, `delete_group`, `set_schedule`) directamente en `.vdz`.

## I/O offline (equipos y grupos de escaneo)
- `vdz_equipment_add`: añade/clona un equipo Modbus TCP (`Schneider_Modbus_PDL_TCP`) bajo un driver existente con su grupo de escaneo inicial (`save_as`, `overwrite`, `dry_run`).
- `vdz_equipment_remove`: elimina un equipo y sus grupos de escaneo de `ProtocolList` y `NameServer` (`save_as`, `overwrite`, `dry_run`).
- `vdz_scangroup_edit`: cambia `scan_rate_ms` y/o renombra un grupo de escaneo en `DeviceProperties`, `DeviceList` y `NameServer` (`save_as`, `overwrite`, `dry_run`).

## Ciclo de vida de ficheros y paneles offline
- `vdz_copy` / `vdz_rename` / `vdz_delete` (envía a Papelera; confirmar con el usuario).
- `panel_create` (`path`): crea un panel base vacío en el `.vdz` (opcionalmente en `folder`; con `project`, crea panel base o popup en Vijeo).
- `vdz_panel_clone`: clona un panel existente (con `empty: true` lo vacía); admite `group` (`"Base Panels"`, `"Popup Windows"`, `"Master Panels"`), `panel_id` explícito (`PanelID`/`WindowID`) y `master_panel_id` para enlazar paneles base a un panel maestro.
- `panel_rename` (`path` o `project`): renombra un panel o popup manteniendo su ID.
- `panel_delete` (`path` o `project`): borra un panel o popup (rechaza si hay referencias salvo `force: true`).
- `vdz_panel_folder_create`: crea una carpeta de paneles base.
- `panel_edit` / `panel_insert` (`path` o `project`): editan (incluyendo `remap_panel_ids` para actualizar en lote `PanelID` en acciones `ChangePanel`/`PopupOpen`/`PopupOpenCentered`/`PopupClose` de `Switch` y `set_master_panel` para enlazar/desenlazar un panel base a un panel maestro offline) o insertan objetos (`create`: `switch`, `lamp`, `numeric_display`, `string_display`, `text`, `rectangle`, `ellipse`, `line`, `bar_graph`, `meter`, `arc`, `polyline`, `polygon`, `trend_graph`, `alarm_summary`; o `from_panel`) en paneles base, maestros o popups directamente en el `.vdz` con `path` (con `dry_run` y `return_objects: false`; piezas `toolchest` requieren `project`).

## Configuración extendida (`target_config_set`)
Modifica sin abrir Vijeo:
- `download`: IP, máscara y puerta de enlace ETH1 (en modelos `dual_ethernet`, la puerta de enlace valida contra ETH2).
- `eth2`: IP, máscara y puerta de enlace de la segunda Ethernet (HMIG2U/G3U/G3X).
- `props`: `description`, `download_path`, `serial_port`, `baud_rate`, `initial_panel_id` (`InitialPanelID`), `new_name` (renombrar target).
- `drivers`: ajustes clave/valor en `DriverConfig` (`null` elimina la clave).
- `equipment`: IP, puerto, `unit_id`, `transport`, `secondary_ip`, `frame_length`, `uses_iec_syntax`, `word_order`, `byte_order`, `iec_address_mode`, `slave_address`.
Usa `dry_run: true` para previsualizar los cambios antes de escribir.
"#,
    },
    Guide {
        uri: "vijeo://guide/variables-and-scripts",
        name: "variables-and-scripts",
        title: "Guía de variables y scripts",
        description: "Edición de variables, tipos de datos (UDT), estructuras, indirectas, alarmas, importación CSV y linting de scripts.",
        content: r#"# Variables y scripts

## Lectura y búsqueda
- `vdz_variable_list`: lee variables de un `.vdz` (`path`) o proyecto abierto (`project`, `sync_from_ui` por defecto `false`).
  - Filtros: `target`, `text`, `source` (`Internal`/`External`), `folder`, `data_type`, `has_alarm`, `include_elements`, `include_system`.
  - Paginación: `limit` y `offset` (devuelve `total`, `returned`, `truncated`).
- `variable_lookup`: comprueba existencia y tipo de una variable en un proyecto abierto (`project`) o directamente en un `.vdz` (`path`).

## Edición offline (`vdz_variable_edit`)
Preferible a abrir Vijeo e importar CSV. Operaciones (`op`) aplicadas en orden (atómicas; usa `dry_run: true` para comprobar):
- `add` / `set`: tipos `BOOL`, `INT`, `UINT`, `DINT`, `UDINT`, `Integer`, `REAL`, `STRING`. Ajustes: `source`, `scan_group`, `address`, `description`, `initial_value`, `logging_group`, `string_bytes`, `sharing` (`None`/`Read Only`), `retentive`, `input_range` (`{enabled, min, max}`), `data_scaling` (`{enabled, raw_min, raw_max, scaled_min, scaled_max}`), y `alarm` tanto en BOOL (`{enabled, message, trigger, severity, group}`) como en numéricas (`{enabled, message, alarm_type, deadband, lolo, lo, hi, hihi, target, minor, major, severity, group}`; `null` en un límite lo desactiva).
- `delete` (rechaza si está en uso salvo `force: true`), `delete_alarm` (BOOL y numéricas).
- `rename`, `rename_folder`, `move`, `move_folder`: actualizan automáticamente usos en pantallas, acciones, scripts, alarmas y plantillas de variables indirectas.
- `add_folder`, `delete_folder`.
- `add_data_type`: crea un tipo estructurado (UDT) con `members`.
- `add_structure_variable`: instancia un UDT con `settings` y `member_settings`.
- `add_indirect` / `set_indirect_template`: crea o actualiza variables indirectas (`%s` + `param_var`).
- `clone`: clona una variable simple preservando sus propiedades, con sustituciones opcionales de `scan_group`, `alarm_group`, `description` y/o `alarm_message`.
- `add_alarm_group` / `rename_alarm_group`: crea un grupo de alarmas offline (asignable en el mismo lote) o renombra uno existente.

## Importación masiva
- `variables_import`: con `path`, importa CSV (`csv` o `csv_text`) o lista `variables` directamente en un `.vdz` sin abrir Vijeo (soporta `replace_existing`, `save_as`, `overwrite` y `dry_run`); con `project`, usa `Variables › Import Variables` en Vijeo.
- `variables_generate_csv`: genera el fichero CSV en el formato de Export/Import Variables.

## Scripts (`script_lint`)
- Acepta `path` (`.vdz` offline) o `project` (abierto), opcionalmente con `script` para revisar un fragmento suelto.
- Compila con `ScriptEngine.dll` vía el helper nativo 32-bit Rust `vijeo-script-x86.exe` (sin PowerShell/C#/.NET) y aplica reglas estáticas (sintaxis, tipos, mayúsculas de variables, API).
- `project_build` NO compila fuentes de scripts de acción: usa siempre `script_lint` o `vdz_validate`.
"#,
    },
    Guide {
        uri: "vijeo://guide/panels-and-ui",
        name: "panels-and-ui",
        title: "Guía de edición de pantallas y flujo UI",
        description: "Proyectos abiertos en Vijeo-Frame, portapapeles de paneles, objetos nuevos, animaciones, Toolchest y compilación.",
        content: r#"# Edición de pantallas y flujo UI

## Ciclo de proyecto abierto
1. `project_open` (`.vdz` existente) o `project_new` (con primer target de `catalog_list_models` con `creatable: true`) → devuelve `project` (id).
2. Cada proyecto abierto corre en su propio `Vijeo-Frame.exe` sobre una copia temporal (`Vijeo-Manager\MCP_TMP_*`, se borra al cerrar).
3. El `.vdz` sólo cambia con `project_save`. Al terminar, cierra con `project_close`.
4. Los `.vdz` creados/guardados por el MCP no aparecen en la lista de Vijeo-Manager hasta abrirlos con `project_show_in_vijeo`.

## Edición visual de paneles (offline con `path` o online con `project`)
- `vdz_panel_objects`: lee objetos del panel base, maestro o popup (`path` o `project`, directo del `.SwxCF` sin portapapeles).
- `panel_edit`: `rename`, `move`, `move_to`, `resize`, `set_text`, `replace`, `delete`, `animate`, `remove_animations`, `set_actions`, `set_colors`, `set_properties`, `remap_panel_ids`, `set_master_panel` (acepta `path` offline o `project` online).
- `panel_insert`: inserta objetos nuevos (`create`: `switch`, `lamp`, `numeric_display`, `string_display`, `text`, `rectangle`, `ellipse`, `line`, `bar_graph`, `meter`, `arc`, `polyline`, `polygon`, `trend_graph`, `alarm_summary`), copias de otro panel (`from_panel` + `object`) o, con `project`, piezas de `toolchest_list` (`toolchest` + `properties` en smart objects).
- Eficiencia en ediciones encadenadas: usa `defer_save: true` en pasos intermedios (para evitar pausas de guardado) y `return_objects: false` cuando no necesites la lista completa de objetos en la respuesta.
- Las variables referenciadas deben existir previamente en el target. Después de editar: `project_build` (un smart object sin variables da error 4336) y `project_save`.

## Compilación y exportación
- `project_build` / `target_build`: aceptan `project` o `path`. Al finalizar ediciones offline sobre un `.vdz`, ejecuta **siempre** `vdz_validate` y luego `project_build` con `path` (si Vijeo-Frame está disponible) para confirmar 0 errores reales de compilación. Por defecto omiten el log crudo `output` cuando los `messages` se parsearon correctamente (pasa `include_output: true` para verlo completo).
- `project_export_xml` / `xml_validate` / `data_convert`: exportación `.vxml`, validación contra `public.xsd` y conversión `.rcp`/`.dat`.
"#,
    },
];

pub fn list_resources() -> ListResourcesResult {
    let resources = GUIDES
        .iter()
        .map(|g| {
            Resource::new(g.uri, g.name)
                .with_title(g.title)
                .with_description(g.description)
                .with_mime_type("text/markdown")
                .with_size(g.content.len() as u64)
        })
        .collect();
    ListResourcesResult::with_all_items(resources)
}

pub fn read_resource(uri: &str) -> Result<ReadResourceResult, McpError> {
    let Some(g) = GUIDES.iter().find(|g| g.uri == uri) else {
        return Err(McpError::resource_not_found(format!("recurso no encontrado: {uri}"), None));
    };
    Ok(ReadResourceResult::new(vec![
        ResourceContents::text(g.content, g.uri).with_mime_type("text/markdown"),
    ]))
}
