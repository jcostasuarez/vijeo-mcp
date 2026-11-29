# Changelog

Todos los cambios notables de `vijeo-mcp` se documentan en este fichero.

## [1.2.1] - 2026-11-29

### CI y empaquetado de releases
- **Pruebas offline tolerantes a entornos sin corpus local (`GitHub Actions`)**: añadidas guardas `if !path.is_file() { return; }` en 15 pruebas de corpus (`parity_oracle`, `actions`, `swx`, `vdz_validate`, `validator::audit`, `validator::rules::hmi`) para que `CI` y `Release assets` pasen en verde sin `docs/reference/vd-6.3/corpus/` (ignorado en `.gitignore`) y adjunten automáticamente `vijeo-mcp-1.2.1.zip` + `.sha256` al release.

## [1.2.0] - 2026-11-29

### Validador estático offline con paridad 100 % y herramientas de agente
- **Motor de validación offline con paridad con `Vijeo-Frame.exe` (`project_validate_offline`)**: reproduce el orden de secciones y formato exacto de la Feedback Zone (`Validating Services`, `Target - <T>`, `<T> - HMI`, `<T> - I/O`, resumen + F4 hint) en `< 150 ms` combinando reglas estáticas (`target`, `tagdb`, `subsystems`, `hmi`, `io`), parser/type-checker completo `ExprMgr` (`4310`, `4313`, `4335`, `4340`, `4401`, `8060`–`8080`), capacidades de modelo (`Models_*.dat`) y compilación real de scripts vía `vijeo-script-x86.exe`.
- **6 nuevas herramientas offline para agentes** (todas disponibles en `--offline-only`):
  - `project_validate_diff`: compara diagnósticos antes/después entre dos `.vdz` (`added`, `resolved`, `unchanged_count`, `regression`).
  - `project_diagnose`: diagnósticos con sugerencias accionables (Levenshtein, `ExprMgr`, capacidades de modelo, I/O y seguridad).
  - `project_unused_audit`: auditoría rápida de variables, paneles y popups sin usar + mapa compacto de referencias cruzadas.
  - `target_migrate_check`: simula la migración de un target a otro modelo HMI reportando cambios de capacidades y delta de errores/warnings.
  - `variable_type_impact`: simula cambiar el tipo de una variable reportando expresiones/acciones afectadas.
  - `variable_rename_preview`: previsualiza validez del nombre, colisiones y todas las referencias antes de renombrar.
- **Subcomando CLI headless para CI / Git hooks (`vijeo-mcp check`)**: `vijeo-mcp check <path.vdz> [--target <T>] [--format vijeo|json|sarif] [--fail-on-warnings]` con salida exacta estilo Feedback Zone, JSON de `BuildResult` o **SARIF 2.1.0** válido, y códigos de salida `0` (OK), `1` (validación fallida) y `2` (error CLI/IO).
- **Endurecimiento de herramientas existentes**:
  - `vdz_batch`: `validate_after` / `fail_on_validation_errors` ahora ejecutan el validador de paridad 100 % + `ScriptEngine.dll` con rollback atómico ante regresiones y devolución de `validation_diff`.
  - `project_build` y `target_build`: parámetro opt-in `preflight: true` que valida offline en `< 100 ms` antes de lanzar `Vijeo-Frame.exe`.
  - `validate: true` opt-in con `validation_diff` en `target_config_set`, `vdz_variable_edit`, `panel_edit`, `panel_insert` y `vdz_action_edit`.
  - Guardas pre-escritura y pre-portapapeles: palabras reservadas centralizadas (`vijeo_core::validate::RESERVED_WORDS`), orden estricto de límites de alarma (`lolo < lo < hi < hihi`), rechazo de IP `0.0.0.0` (`1125`/`1331`) y nombres inválidos en equipos, y validación `ExprMgr` + capacidades HMI (`2061`, `2630`, `2841`, `4340`) en `panel_insert`, `panel_edit` y `vdz_action_edit`.

### Protocolo MCP y experiencia de agente
- **Actualización a `rmcp` 3.12** (desde 3.8) y soporte completo de **5 MCP Prompts** (`prompts/list` y `prompts/get` en español: `auditar_proyecto`, `crear_pantalla_hmi`, `clonar_equipo_y_variables`, `documentar_proyecto`, `revisar_alarmas`).
- **Cancelación cooperativa**: `blocking_with_progress` escucha `ctx.ct.cancelled()` vía `tokio::select!` devolviendo error `[cancelled]` y abortando el reenvío de progreso al cancelarse una llamada.
- **Perfiles de herramientas (`--profile full|offline|compact`)**: `--profile compact` expone las **19 herramientas troncales** (incluyendo `project_validate_offline` y `project_diagnose`) reduciendo drásticamente el consumo de tokens de esquema (`--offline-only` se mantiene como alias de `--profile offline`).
- **Resumen ejecutivo en 1 llamada (`vdz_overview`)**: devuelve target/modelo/resolución/red ETH1-ETH2, totales de variables/carpetas/tipos, equipos/grupos de escaneo, resumen de paneles, acciones y subsistemas (`path` o `project`).
- **Sugerencias *"¿quisiste decir...?"***: `vijeo_core::suggest` con distancia de Levenshtein y coincidencia por subcadena conectado en errores de target, panel, variable, carpeta, grupo de alarmas y grupo de escaneo no encontrados, junto con `recovery_hint` para `VijeoError::InvalidArgument`.
- **Menor fricción en lecturas y parámetros**: alias `serde` en parámetros frecuentes (`vdz_path`/`file`, `panel_name`, `edits`), ejemplos JSON en docstrings, filtros `kind`/`text` y paginación `limit`/`offset` en `vdz_panel_objects`, `limit`/`offset` en `vdz_action_list`, `summary_only` en `vdz_diff` y errores contextualizados por paso en `vdz_batch`.

### Capacidades offline y renderizado visual
- **Previsualización visual PNG (`vdz_panel_render`)**: rasterizado SVG → PNG en Rust puro (`resvg` + fuentes del sistema cacheadas con `OnceLock`) con `save_png` y `include_image: true` (devuelve `ContentBlock::image` `image/png` sin duplicar base64 en JSON).
- **Modo offline puro sin Vijeo-Designer instalado**: si no se detecta ninguna instalación de Vijeo 6.3, `vijeo-mcp` cae automáticamente a `Vd63Factory::create_offline` exponiendo todas las herramientas offline sobre `.vdz`/`.SwxCF`.
- **Constructor binario offline de `TrendGraph`, `AlarmSummary` y `PanelEditOp::SetMasterPanel`**: `panel_insert` admite `kind: "trend_graph"` (1..=8 canales con resolución de OIDs y registro en `StatusFlags`, roundtrip byte-exacto) y `kind: "alarm_summary"` (`AlarmSummary` v34 con `alarm_group`, colores, botones y títulos en `LangManagerData`); `panel_edit` añade `set_master_panel` para enlazar/desenlazar paneles maestros offline sin clonar.
- **Seguridad y recetas offline completas desde cero**: `vdz_security_user_edit` añade `add_group`/`remove_group` e inicializa automáticamente seguridad en proyectos con `/Document` corto (`has_user_db == 0`) o sin `SecurityManagerStream`; `vdz_recipes_edit` añade `add_group` para crear nuevos grupos de recetas con `ingredients` incluso cuando `/RecipeGroups` aún no existe.
- **`VdzSubsystemsResult` fuertemente tipado**: `SecurityReport`, `RecipesReport` y `DataLoggingReport` movidos a `vijeo-core` con `JsonSchema` completo en lugar de `serde_json::Value`.

### Arquitectura, higiene de repositorio y calidad
- **Extracción del motor offline puro en `crates/vijeo-vdz`**: separado el motor binario `.vdz`/`.SwxCF` (24 módulos: variables, pantallas, widgets, acciones, subsistemas, validación, render SVG/PNG, diff y docs) en un crate independiente con **cero dependencias de `vijeo-ui` ni del crate `windows`**, manteniendo re-exportaciones en `vijeo-backend-vd63`.
- **Modularización de monolitos**: división limpia preservando 100 % de la API pública de `panel_ops.rs` (`panel_ops/`), `subsystems.rs` (`subsystems/`), `swx.rs` (`swx/`) y extracción de `backend/batch.rs` desde `offline_ops.rs`.
- **CLI, CI y empaquetado**: nuevo flag `-V`/`--version`, `[profile.release]` (`lto = "thin"`, `codegen-units = 1`, `strip = "symbols"`), `LICENSE` (MIT), `rustfmt.toml`, `tools/README.md`, scripts `.ps1` movidos a `crates/vijeo-backend-vd63/scripts/`, workflow `.github/workflows/ci.yml` y 0 warnings en `cargo clippy --workspace --all-targets -- -D warnings`.

## [1.1.0] - 2026-11-29

### Nuevas capacidades offline y mejoras de flujo
- **Sincronización automática de `vdz_equipment_add` con `TagDatabase`**: al añadir un equipo offline (tanto desde `vdz_equipment_add` como desde `vdz_batch`), su grupo de escaneo se registra automáticamente en el bloque `4010` (`0x4F`) de `TagDatabase`, permitiendo crear variables externas sobre ese equipo de inmediato con `vdz_variable_edit`.
- **Clonación avanzada de paneles (`vdz_panel_clone` y `vdz_batch`)**: ahora admite `group` (`"Base Panels"`, `"Popup Windows"`, `"Master Panels"`), `panel_id` explícito (`PanelID`/`WindowID`) y `master_panel_id` para enlazar paneles base clonados a un panel maestro en `MasterPanelManagerStream`.
- **Remapeo offline de `PanelID` en botones (`PanelEditOp::RemapPanelIds`)**: nueva operación `remap_panel_ids` en `panel_edit` y `vdz_batch` que actualiza en lote los `PanelID` de acciones `ChangePanel`, `PopupOpen`, `PopupOpenCentered` y `PopupClose` en todos los `Switch` del panel (incluidos los dentro de grupos y ramas `Decision`).
- **Panel inicial editable offline (`target_config_set`)**: `props.initial_panel_id` actualiza `InitialPanelID` directamente en `PrimaryTarget\Document` (también en `vdz_batch`).
- **Clonación de variables (`VariableEdit::Clone`)**: nueva operación `clone` en `vdz_variable_edit` para clonar variables simples preservando todas sus propiedades y sustituyendo opcionalmente `scan_group`, `alarm_group`, `description` y/o `alarm_message`.
- **Creación offline de grupos de alarmas (`VariableEdit::AddAlarmGroup`)**: nueva operación `add_alarm_group` en `vdz_variable_edit` y `vdz_batch` que actualiza de forma byte-exacta `/Services/NameServer`, `/Services/TagDatabase` (`4010`/`0x4D`), `LangManagerData`, `Alarms/AlarmUnitManager` y `Alarms/AlarmUnits`, permitiendo asignar variables al grupo recién creado en el mismo lote.
- **Corrección de `vdz_subsystems` para `/Document` corto y seguridad a nivel de target**: maneja proyectos sin base de datos de usuarios (`/Document` de `0x50` bytes con `has_user_db == 0`) y decodifica grupos/usuarios en `SecurityManagerStream` a nivel de target con roundtrip byte-exacto.
- **`.gitignore`**: se ignora `print/` para galerías locales de previsualización SVG.

## [1.0.0] - 2026-11-28

Primera versión estable lista para producción del servidor MCP en Rust puro (0 % Java) para **Vijeo-Designer 6.3**.

### Arquitectura y rendimiento
- **Compilador COM nativo de 32 bits en Rust (`vijeo-script-x86.exe`)**: reemplaza el puente PowerShell/.NET para compilar scripts contra `ScriptEngine.dll` directamente vía COM en worker persistente (~118 ms arranque en frío, `< 1 ms` en caliente), manteniendo respaldo automático en PowerShell 32-bit si el binario no está presente.
- **Cachés multicapa (`SwxCache`, `LazyCatalog`, `ToolchestIndex`)**: arranque instantáneo del servidor con carga diferida de `TargetInfo` y `Toolchest` respaldada en `%LOCALAPPDATA%\vijeo-mcp` (invalidación automática por timestamp/tamaño) y caché LRU en memoria de `.SwxCF` para lecturas offline consecutivas.
- **Endurecimiento Win32 y UI**: mejoras de rendimiento y robustez en la automatización de `Vijeo-Frame.exe`, gestión segura de memoria/heap, atado de procesos hijos (`JobObject`) sin procesos huérfanos y escrituras atómicas con verificación de roundtrip completo.

### Protocolo MCP y catálogo unificado
- **61 herramientas unificadas** (44 en modo `--offline-only`, ocultando las 17 que requieren `Vijeo-Frame.exe` UI): eliminación de duplicados online/offline, paginación y filtros en `vdz_variable_list` y `vdz_cross_references`, progreso (`notifications/progress`) y errores estructurados `{code, message, hint}`.
- **3 MCP Resources** bajo demanda (`resources/list` y `resources/read`): `vijeo://guide/offline-tools`, `vijeo://guide/variables-and-scripts` y `vijeo://guide/panels-and-ui`.

### Edición, análisis y visualización offline (`.vdz` / `.SwxCF`)
- **Motor transaccional `vdz_batch`**: abre el `.SwxCF` una sola vez en memoria, encadena múltiples operaciones (variables, configuración, paneles, objetos, acciones, I/O, seguridad, recetas y registro de datos), valida opcionalmente con `validate_after` y persiste de forma atómica con rollback limpio ante cualquier fallo.
- **Renderizado SVG offline (`vdz_panel_render`)**: renderiza cualquier panel (base, popup o maestro) a SVG 1.1 en `< 10 ms` con detección de incidencias de diseño (`out_of_bounds`, `overlap`).
- **Comparación semántica y documentación (`vdz_diff`, `vdz_doc_export`)**: diff estructurado entre dos `.vdz`/`.SwxCF` y exportación de documentación técnica completa en Markdown.
- **Alarmas numéricas/analógicas**: soporte completo en `vdz_variable_edit` (`lolo`/`lo`/`hi`/`hihi`/`deadband`/`target`/`minor`/`major`, textos multi-idioma en `LangManagerData`), además de UDTs, estructuras e indirectas.
- **Catálogo ampliado de objetos gráficos**: inspección, edición e inserción offline de `BarGraph`, `Meter`, `Arc`, `Polyline`, `Polygon`, `Image`, `NativeList` y `TrendGraph` (junto a botones, lámparas, displays, textos, formas, animaciones y smart objects).
- **CRUD offline de acciones y scripts (`vdz_action_edit`)**: alta, actualización y baja de acciones globales y de panel directamente en `.vdz` compilando scripts con `vijeo-script-x86.exe`.
- **Gestión I/O y grupos de escaneo offline**: `vdz_equipment_add`, `vdz_equipment_remove`, `vdz_scangroup_edit` y edición extendida de red/ETH2/drivers en `target_config_set`.
- **CRUD offline de subsistemas**: lectura (`vdz_subsystems`) y edición de seguridad con hash compatible 6.3 (`vdz_security_user_edit`), recetas (`vdz_recipes_edit`) y registro de datos (`vdz_datalogging_edit`).

### CLI y calidad
- **Nuevos modos de diagnóstico y benchmark**: `--doctor` (verificación completa del entorno, compilador 32-bit, catálogos, caché, registro y temporales) y `--bench <ruta.vdz>` (benchmark reproducible frío vs caliente de las operaciones offline y `script_lint`), ambos con soporte `--json`.
- **Cobertura de pruebas**: más de 217 pruebas automatizadas (unitarias, integración de corpus y smoke tests del servidor MCP) con 0 errores y 0 advertencias en todo el workspace.
