# vijeo-mcp

Servidor MCP (stdio, Rust puro + `rmcp` 3.8) para inspeccionar, validar, editar y compilar proyectos de **Vijeo-Designer 6.3**.

Combina dos modos complementarios:
- **Modo offline directo sobre `.vdz` / `.SwxCF` (preferido)**: lee, valida y modifica variables, alarmas, UDTs, indirectas, pantallas (base, popups y maestros), objetos gráficos, acciones, scripts y configuración de red/drivers en milisegundos, sin abrir `Vijeo-Frame.exe` ni tocar el portapapeles de Windows.
- **Modo online pilotando `Vijeo-Frame.exe`**: abre cada proyecto en su propia instancia de Vijeo-Frame (sin API COM) para compilar (`Build All`), crear proyectos/targets nuevos, añadir equipos/drivers, insertar piezas de la Toolchest o exportar `.vxml`.

La documentación de diseño y de ingeniería inversa se guarda aparte, en local (`docs/`, fuera del repositorio).

## Compilar

```bash
cargo build --release -p vijeo-mcp
```

Binario: `target\release\vijeo-mcp.exe`. Requiere Windows con Vijeo-Designer instalado (6.3.0.103 verificado). Para las herramientas online requiere sesión de escritorio (cada proyecto abierto es una ventana visible de Vijeo). Se enlaza con el CRT estático (`.cargo\config.toml`), así que no necesita el redistribuible de Visual C++ x64.

### Releases

Cada release publicado en GitHub lleva `vijeo-mcp-<versión>.zip` (exe x64 + README) y su `.sha256`. Los genera el workflow [`release.yml`](.github/workflows/release.yml) al publicar el release, también si se crea desde la web. El tag tiene que ser `v<versión>` de `Cargo.toml`. Desde Actions › Release assets › Run workflow se rehacen los assets de un tag que ya tenga release.

```powershell
.\scripts\release.ps1                 # pruebas + compilación + dist\vijeo-mcp-<versión>.zip, en local
.\scripts\release.ps1 -Publish        # además crea el release v<versión>; GitHub Actions adjunta los assets
```

Antes de publicar hay que subir la versión en `[workspace.package]` de `Cargo.toml`. Si el MCP está usando `target\release\vijeo-mcp.exe`, el script lo renombra a `vijeo-mcp.run-HHMMSS.exe` antes de compilar.

## Registrar en Claude Code

```bash
claude mcp add vijeo -- C:\mcp\vijeo-mcp\target\release\vijeo-mcp.exe
```

Opciones (`vijeo-mcp --help`):
- `--offline-only`: oculta las 17 herramientas que requieren `Vijeo-Frame.exe` UI y expone sólo las 44 herramientas offline y de catálogos/utilidades.
- `--doctor [--json]`: no arranca el servidor MCP; ejecuta un diagnóstico completo del entorno (instalación de Vijeo-Designer, `vijeo-script-x86.exe` + self-test contra `ScriptEngine.dll`, catálogos `TargetInfo`/`Toolchest` y caché, `public.xsd`, `DataConverter.exe`, registro `SupportsXMLImportExport` y carpetas temporales `MCP_TMP_*`) y sale con código `0` si todo está saludable.
- `--bench <ruta.vdz> [--json]`: no arranca el servidor MCP; ejecuta un benchmark offline reproducible (frío vs caliente de `SwxCache` y `vijeo-script-x86.exe`) sobre un `.vdz` o `.SwxCF` midiendo `vdz_variable_list`, `vdz_panel_list`, `vdz_cross_references`, `vdz_validate`, `vdz_panel_render` y `script_lint`.
- Opciones de servidor: `--vijeo-version 6.3`, `--max-instances 3`, `--start-timeout 30`, `--call-timeout 60`, `--build-timeout 600`, `--dialog-grace 1500`, `--protect <dir>` (repetible), `--cache-dir <dir>`, `--log-file <ruta>`. Nivel de log con `RUST_LOG`.

Qué modelos se pueden crear: la regla del catálogo supone la licencia estándar. Para comprobarlo en esta instalación, `vijeo-mcp --probe-models` (sin servidor; unos 15 minutos, abre y cierra Vijeo) crea y borra un target de cada modelo y guarda el resultado en `%LOCALAPPDATA%\vijeo-mcp`; el MCP lo usa desde el siguiente arranque. `--probe-only <texto>` prueba sólo algunos modelos.

- `--start-timeout`: al abrir o crear un proyecto se esperan al menos 180 s, porque la actualización de versión puede tardar.
- `--call-timeout`: guardar, los asistentes y borrar targets. `--build-timeout`: compilar y exportar el `.vxml`.
- `--dialog-grace` (ms): tiempo que se tolera un aviso desconocido antes de fallar.

## Requisitos

- Vijeo-Designer 6.3 instalado, con su catálogo de modelos (`TargetInfo`), sus drivers (`HMI IO`) y su compilador de scripts (`ScriptEngine.dll`).
- Sólo para `project_export_xml`: `HKLM\SOFTWARE\WOW6432Node\Schneider Electric\Vijeo-Designer63\Vijeo-Frame\Options\SupportsXMLImportExport` = `1` (DWORD). El resto de lecturas (`vdz_variable_list`, `variable_lookup`, `vdz_panel_list`, `vdz_panel_objects`, `vdz_action_list`, `vdz_panel_report`, `vdz_cross_references`, `vdz_validate` y `script_lint`) leen directo del `.SwxCF` y **no requieren** esa clave ni `Export Project`.

## Rendimiento y protocolo MCP

- **Arranque instantáneo y cachés**: el catálogo `TargetInfo` y el índice de `Toolchest` se cargan de forma diferida con caché en disco (`%LOCALAPPDATA%\vijeo-mcp`) invalidada por timestamp/tamaño; las lecturas offline sobre `.vdz`/`.SwxCF` comparten una caché en memoria por `(ruta, mtime, tamaño)`.
- **Workers persistentes 32-bit y XSD**: `script_lint`/`ScriptEngine.dll` usa el helper nativo 32-bit en Rust **`vijeo-script-x86.exe`** (~118 ms arranque en frío, `< 1 ms` en caliente, sin PowerShell/C#/.NET) y `xml_validate` (~10 ms en caliente con `XmlSchemaSet` cacheado) mantiene un worker persistente atado al ciclo de vida del proceso padre (sin procesos huérfanos).
- **Ahorro de tokens**: `--offline-only` reduce el catálogo de 61 a 44 herramientas; las herramientas unificadas (`panel_create`/`panel_rename`/`panel_delete`/`panel_edit`/`panel_insert`/`variables_import`, `vdz_panel_objects`, `vdz_panel_report`, `vdz_action_list`) eliminan duplicados online/offline; `vdz_batch` agrupa múltiples pasos en una sola llamada; `vdz_variable_list` y `vdz_cross_references` soportan paginación (`limit`/`offset`) y filtros; `panel_edit`/`panel_insert` aceptan `return_objects: false`; `project_build`/`target_build` omiten el log crudo por defecto (`include_output: false`) cuando los mensajes se parsean limpios.
- **Progreso y errores estructurados**: las operaciones largas (`project_new`, `project_open`, `project_save`, `project_build`, `target_build`, `project_export_xml`, `variables_import`, `vdz_validate`, `vdz_batch`) emiten `notifications/progress` cuando el cliente envía `progressToken`. Los errores devuelven `{code, message, hint}` con pista de recuperación.
- **MCP Resources**: guías detalladas disponibles bajo demanda en `resources/list` y `resources/read`:
  - `vijeo://guide/offline-tools`
  - `vijeo://guide/variables-and-scripts`
  - `vijeo://guide/panels-and-ui`

## Herramientas (61 en modo completo; 44 con `--offline-only`)

### 1. Estado, catálogos y utilidades offline

| Herramienta | Qué hace |
|---|---|
| `vijeo_installations`, `vijeo_status` | Instalaciones, backend elegido, capacidades, instancias de Vijeo (arrancando, lista, ocupada o caída), proyectos abiertos y carpetas temporales huérfanas |
| `catalog_list_models`, `catalog_list_families` | Catálogo de HMI descifrado de la instalación (con carga diferida y caché en disco). `creatable` = se puede crear con el asistente |
| `catalog_list_drivers` | Drivers de comunicación instalados (`HMI IO\*_PDL.dll`), con filtro por fabricante, medio y texto |
| `toolchest_list` | Bibliotecas de la Toolchest de la instalación y búsqueda indexada en caché de sus piezas (`id` para `panel_insert`, tipos y tamaño) |
| `vdz_copy`, `vdz_rename`, `vdz_delete` | Copian un `.vdz` (con otro nombre de proyecto), lo renombran o lo mandan a la Papelera sin abrir Vijeo. Nunca en `Vijeo-Manager` ni sobre proyectos abiertos |
| `variables_generate_csv` | Escribe un CSV de variables en el formato de Export/Import Variables, rechazando palabras reservadas; con `project` avisa de duplicados y grupos de escaneo desconocidos |
| `xml_validate` | Valida un `.vxml` contra el `public.xsd` de la instalación usando un worker persistente con esquema cacheado |
| `data_convert` | Convierte recetas `.rcp` y registros `.dat` a CSV, y CSV a `.rcp`, con `DataConverter.exe` |

### 2. Lectura, validación y edición offline de `.vdz` / `.SwxCF`

*(Las herramientas de lectura también aceptan `project` para leer un proyecto abierto sin guardar cambios manualmente; pasá `sync_from_ui: true` sólo si editaste a mano en la ventana de Vijeo.)*

| Herramienta | Qué hace |
|---|---|
| `vdz_batch` | **Lote transaccional multi-paso** sobre `.vdz`: abre el `.SwxCF` una sola vez en memoria, ejecuta en orden `variables`, `config`, `panel_create`, `panel_clone`, `panel_rename`, `panel_delete`, `panel_folder_create`, `panel_edit`, `panel_insert`, `actions`, `equipment_add`, `equipment_remove`, `scan_group_edit`, `security_users`, `recipes` y `data_logging`, valida opcionalmente con `validate_after` y escribe atómicamente una sola vez (rollback limpio si falla cualquier paso o validación) |
| `vdz_validate` | Validador estático pre-build en `< 1 s` sin Vijeo (acepta `path` o `project`): detecta enlaces rotos (`4310`), smart objects sin variable (`4336`), `PanelID`/`InitialPanelID` colgantes (`2010`), errores de red/ETH2/IP (`1125`/`1126`/`1331`), reglas de variables (`1110`/`2003`), scripts y warnings |
| `target_config` | Drivers, equipos (IP, puerto, Unit ID, parámetros y **`scan_group_details`**: nombre, storage, `scan_rate_ms`, `data_sharing`) y propiedades de descarga (ETH1/ETH2) de cada target, desde un `.vdz` o un proyecto abierto |
| `target_config_set` | Edita sin Vijeo en un `.vdz`: descarga ETH1 y **ETH2** (dual-Ethernet), **`DriverConfig`** (`COM`, baudrate, paridad, IP local), equipos Modbus TCP y serie (`ProtocolConfig`: IP, puerto, Unit ID, slave RTU, modo IEC, orden de bytes/palabras, IP respaldo) y propiedades/renombrado de target. Soporta `save_as` y `dry_run` |
| `vdz_equipment_add`, `vdz_equipment_remove`, `vdz_scangroup_edit` | Gestión I/O offline sobre `.vdz`: añadir/clonar equipos Modbus TCP (`Schneider_Modbus_PDL_TCP`) bajo un driver existente, eliminar equipos (actualizando `ProtocolList` y `NameServer`) y editar `scan_rate_ms` o renombrar grupos de escaneo (`DeviceProperties`, `DeviceList`, `NameServer`), con `save_as`, `overwrite` y `dry_run` |
| `vdz_variable_list` | Lista variables del `.SwxCF` (`path` o `project`, con `include_system`, `include_elements`, `target`, filtros `folder`, `data_type`, `has_alarm` y paginación `limit`/`offset`) |
| `variable_lookup` | Comprueba existencia, tipo y dirección de una variable en un `.vdz` (`path`) o proyecto abierto (`project`), sin exportar `.vxml` |
| `vdz_variable_edit` | Edición transaccional en lote sobre `.vdz` en `< 1 s`: `add`, `set`, `delete`, `rename`, `move`, `add_folder`, `rename_folder`, `move_folder`, **`add_data_type` (UDT)**, **`add_structure_variable`**, **`add_indirect`**, **`set_indirect_template`**, **`rename_alarm_group`**, alarmas BOOL y **numéricas/analógicas** (`lolo`/`lo`/`hi`/`hihi`/`deadband`/`target`/`minor`/`major`, multi-idioma en `LangManagerData`), `retentive`, `sharing`, `input_range` y `data_scaling`. Actualiza referencias en pantallas, acciones, scripts, smart objects y plantillas indirectas verificando roundtrip |
| `variables_import` | Importación masiva de variables desde CSV (`csv`, `csv_text`) o lista `variables`: con `path` escribe directo al `.vdz` offline (`save_as`, `overwrite`, `dry_run`); con `project` usa `Variables › Import Variables` en Vijeo |
| `vdz_cross_references` | Dónde se usa cada variable (`path` o `project`): pantallas y objetos, acciones globales, alarmas e indirectas; variables sin usar y enlaces rotos. Soporta `only_unused`, `only_broken` y paginación `limit`/`offset` |
| `vdz_panel_list` | Lista paneles base (con carpetas `BP:\Carpeta\Panel`), paneles maestros y ventanas emergentes con `PanelID`/`WindowID` y cantidad de objetos (`path` o `project`) |
| `vdz_panel_objects` | Lee objetos de cualquier panel (**base, popup o maestro**) directo del `.SwxCF` (`path` o `project` + `sync_from_ui`, sin portapapeles) —incluidos **`BarGraph`**, **`Meter`**, **`Arc`**, **`Polyline`**, **`Polygon`**, **`Image`**, **`NativeList`** y **`TrendGraph`**— resolviendo textos en `LangTable` |
| `panel_create`, `panel_rename`, `panel_delete` | Ciclo de vida unificado de pantallas: con `path` operan offline sobre `.vdz` (`save_as`, `overwrite`, `dry_run`); con `project` operan en el Navigator de Vijeo-Frame (paneles base y popups) |
| `vdz_panel_clone`, `vdz_panel_folder_create` | Clona un panel base existente (con `empty: true` lo vacía) o crea carpetas anidadas de paneles base offline en `.vdz` |
| `panel_edit`, `panel_insert` | Editan e insertan objetos de pantalla (botones con acciones/scripts compilados, lámparas, displays, textos, formas, **`BarGraph`**, **`Meter`**, **`Arc`**, **`Polyline`**, **`Polygon`**, animaciones, smart objects): con `path` operan directo sobre `.SwxCF` (paneles base, popups y maestros, con `save_as`/`overwrite`/`dry_run`); con `project` operan vía portapapeles OLE (necesario para piezas de `toolchest`, con `defer_save`) |
| `vdz_panel_render` | Renderiza offline en `< 10 ms` cualquier panel (base, popup o maestro) a SVG 1.1 (`path` o `project`), detectando objetos fuera de límites o solapados (`layout_issues`). Con `save_svg` escribe el archivo y omite el SVG del JSON salvo `include_svg: true` |
| `vdz_diff` | Comparación semántica offline entre dos `.vdz`/`.SwxCF` (`path_a` vs `path_b`): targets, red/drivers/equipos, variables, pantallas, objetos gráficos, acciones y scripts |
| `vdz_doc_export` | Exporta documentación técnica completa en Markdown de un `.vdz`/`.SwxCF` o proyecto abierto (targets, red, I/O, variables, alarmas, pantallas, acciones, scripts y referencias cruzadas), con `save_to` opcional |
| `vdz_action_list`, `vdz_panel_report` | Acciones globales (disparador, enclavamiento, script/operaciones) y reporte de acciones por panel leídos directo de `ActionsManagerStream` (`path` o `project` + `sync_from_ui`, sin `.vxml`) |
| `vdz_action_edit` | Crea, actualiza o elimina acciones globales y acciones de panel (`add_global`, `update_global`, `delete_global`, `add_panel_action`, `update_panel_action`, `delete_panel_action`) directamente en `.vdz`, resolviendo OIDs desde `TagDb` y compilando scripts vía `vijeo-script-x86.exe` (`save_as`, `overwrite`, `dry_run`) |
| `vdz_subsystems` | Lee subsistemas del target offline (`path` o `project`, con filtro `section`: `all`/`security`/`recipes`/`data_logging`): seguridad (grupos, usuarios, política de contraseñas), recetas (grupos, ingredientes, recetas) y registro de datos |
| `vdz_security_user_edit` | Crea, modifica o elimina usuarios de seguridad (`add`, `set`, `remove` con `name`, `password`, `description`, `group`) directamente en `.vdz` con hash de contraseña compatible con Vijeo 6.3 (`save_as`, `overwrite`, `dry_run`) |
| `vdz_recipes_edit` | Crea, modifica o elimina recetas y renombra grupos de recetas (`add_recipe`, `set_recipe`, `delete_recipe`, `rename_group`) directamente en `.vdz` (`save_as`, `overwrite`, `dry_run`) |
| `vdz_datalogging_edit` | Crea, modifica o elimina grupos y horario de registro de datos (`add_group`, `set_group`, `delete_group`, `set_schedule`) directamente en `.vdz` (`save_as`, `overwrite`, `dry_run`) |
| `script_lint` | Revisa scripts de un `.vdz` (`path`), de un proyecto abierto (`project`) o un texto suelto combinando el linter Rust y el compilador `ScriptEngine.dll` en worker persistente (con soporte de `Sys`, `Sound`, `LPopupWindow`, `LAlarmGroup`, `LAlarm`, `LRecipe`, `TextFile`, `LPanel`, etc.) |

### 3. Ciclo de vida, compilación y operaciones online (`Vijeo-Frame.exe`, ocultas con `--offline-only`)

| Herramienta | Qué hace |
|---|---|
| `project_new` | Crea un proyecto con su primer target (asistente New Project; `target` obligatorio), lo guarda como `.vdz` en `save_as` y lo deja abierto |
| `project_open`, `project_info`, `project_close` | Abre un `.vdz` en su propia instancia de Vijeo (sobre una copia temporal), consulta nombre/ruta/`dirty`/targets y lo cierra |
| `project_save`, `project_rename` | Guarda la copia de trabajo y empaqueta el `.vdz` en su ruta o en `save_as`. `project_rename` cambia el nombre al empaquetar |
| `project_show_in_vijeo` | Abre un `.vdz` en una ventana de Vijeo para el usuario (como doble clic). Se niega si Vijeo ya tiene un proyecto con ese nombre |
| `target_list`, `target_add`, `target_rename`, `target_delete` | Gestión de targets en un proyecto abierto |
| `project_build`, `target_build` | `Build All` con errores y warnings de la Feedback Zone (`include_output: true` para incluir el log crudo). Con `project` compila el abierto; con `path` compila una copia temporal del `.vdz` sin tocarlo |
| `project_messages` | Contenido actual de la Feedback Zone de un proyecto abierto |
| `project_export_xml` | `Export Project`: escribe `<dir>\<proyecto>.vxml` (`public.xsd`) y la carpeta de imágenes (requiere `SupportsXMLImportExport=1`) |
| `project_goto` | Abre un panel base en la ventana de Vijeo del proyecto (Navigator) |
| `equipment_add` | Añade un equipo de comunicación (PLC, variador…) a un target abierto (driver existente o New Driver: Modbus TCP/RTU, XWAY, Siemens, Rockwell…) |

Notas sobre las herramientas online:
- Cada proyecto abierto es una instancia de Vijeo-Frame que trabaja sobre una copia del `.vdz` en `Vijeo-Manager\MCP_TMP_<pid>_<n>`. El `.vdz` sólo cambia con `project_save` o con las herramientas `vdz_*` / `target_config_set`.
- `project_close` falla si hay cambios sin guardar del MCP, salvo con `discard=true`.
- `panel_insert` fusiona objetos compatibles en un único pegado; `panel_edit` aplica un único ciclo de corte/pegado con rollback automático. El texto del portapapeles se restaura al terminar.
- Las herramientas cuya capacidad no existe en la versión instalada no aparecen en `tools/list`.

## Seguridad

- Nunca abre ni guarda dentro de `Vijeo-Manager` (proyectos reales), de la carpeta de instalación ni de las carpetas `--protect` (salvo las carpetas temporales `MCP_TMP_<pid>_<n>` creadas por el propio MCP).
- Sólo `.vdz`. No hay herramientas de descarga a HMI.
- Todas las escrituras offline (`target_config_set`, `vdz_equipment_*`, `vdz_scangroup_edit`, `vdz_variable_edit`, `vdz_variables_import`, `vdz_panel_*`) escriben a un temporal único `<destino>.mcp-tmp-<pid>-<n>`, verifican el roundtrip completo antes de renombrar atómicamente sobre el destino, y rechazan un destino abierto con `project_open`.
- Los diálogos conocidos de Vijeo se responden automáticamente; un aviso desconocido falla tras `--dialog-grace` con `modal_dialog`.
- Al salir (`stdin` cerrado o `Ctrl+C`), cierra todas las instancias de Vijeo sin guardar y apaga limpiamente los workers persistentes de scripts y XSD.

## Pruebas

Pruebas offline (unitarias, integración de corpus y smoke tests del servidor MCP):

```bash
cargo test --workspace
```

Con Vijeo real (lanzan instancias visibles y trabajan sobre copias en `%TEMP%`):

```bash
cargo test --workspace --features vijeo-backend-vd63/live-vijeo,vijeo-mcp/live-vijeo -- --test-threads=1
```
