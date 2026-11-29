# vijeo-mcp

[![Release](https://img.shields.io/github/v/release/jcostasuarez/vijeo-mcp?label=release)](https://github.com/jcostasuarez/vijeo-mcp/releases/latest)
[![Platform](https://img.shields.io/badge/platform-Windows%20x64-0078D6)](#requisitos)
[![Language](https://img.shields.io/badge/Rust-100%25%20native-DEA584)](#arquitectura-y-compilación)
[![MCP](https://img.shields.io/badge/MCP-62%20tools%20%7C%2045%20offline%20%7C%2017%20compact-2ea44f)](#catálogo-de-herramientas)

Servidor **Model Context Protocol (MCP)** por `stdio`, escrito en Rust puro (`rmcp` 3.12), para inspeccionar, validar, renderizar, editar y compilar proyectos de **Vijeo-Designer 6.3** desde cualquier agente de IA.

### Qué ofrece

- **Offline-first en milisegundos (incluso sin Vijeo instalado)**: lee, valida y edita archivos `.vdz` / `.SwxCF` directamente en memoria (variables, alarmas BOOL y numéricas, UDTs, indirectas, pantallas base/popup/maestro, widgets incluyendo `TrendGraph`, acciones, scripts, comunicaciones, seguridad, recetas y data logging) **sin abrir `Vijeo-Frame.exe` ni tocar el portapapeles**; si Vijeo-Designer no está instalado, arranca automáticamente en modo offline puro.
- **Compilación de scripts en `< 1 ms`**: incluye el puente COM nativo de 32 bits `vijeo-script-x86.exe` contra `ScriptEngine.dll` (sin PowerShell ni C#/.NET).
- **Transacciones atómicas (`vdz_batch`)**: encadena múltiples ediciones sobre un mismo `.SwxCF` en memoria, valida con `vdz_validate` y escribe el `.vdz` una sola vez (rollback limpio ante cualquier error).
- **Previsualización visual SVG/PNG, Resumen ejecutivo, Diff y Documentación**: inspecciona un proyecto en 1 llamada (`vdz_overview`), renderiza paneles a SVG en `< 10 ms` y a **PNG** con vista previa multimodal (`include_image: true` / `save_png`) detectando solapamientos (`vdz_panel_render`), compara dos `.vdz` (`vdz_diff`) y exporta documentación técnica en Markdown (`vdz_doc_export`).
- **Automatización online cuando hace falta**: pilota `Vijeo-Frame.exe` (sin API COM) para `Build All`, proyectos/targets nuevos, piezas de la Toolchest y exportación `.vxml`.

---

## Inicio rápido

### 1. Descargar el release

Descargá **`vijeo-mcp-1.1.0.zip`** desde [Releases](https://github.com/jcostasuarez/vijeo-mcp/releases/latest) y descomprimilo en una carpeta fija (por ejemplo `C:\tools\vijeo-mcp\`).

El paquete contiene:
- `vijeo-mcp.exe` (servidor MCP x64, CRT estático — no requiere redistribuible de VC++).
- `vijeo-script-x86.exe` (puente COM nativo x86 para `ScriptEngine.dll`, debe quedar junto a `vijeo-mcp.exe`).
- `README.md`.

### 2. Verificar el entorno

```powershell
C:\tools\vijeo-mcp\vijeo-mcp.exe --doctor
```

Comprueba la instalación de Vijeo-Designer 6.3, `vijeo-script-x86.exe` (self-test en frío y caliente), catálogos `TargetInfo`/`Toolchest`, `public.xsd`, `DataConverter.exe` y carpetas temporales.

### 3. Registrar en tu cliente MCP

**Claude Code:**

```bash
# Modo completo (62 herramientas: offline + automatización de Vijeo-Frame)
claude mcp add vijeo -- C:\tools\vijeo-mcp\vijeo-mcp.exe

# Modo sólo offline (45 herramientas, menor consumo de tokens de esquema)
claude mcp add vijeo -- C:\tools\vijeo-mcp\vijeo-mcp.exe --profile offline

# Modo compacto (17 herramientas esenciales: vdz_overview, vdz_batch, vdz_validate, vdz_panel_render, lecturas...)
claude mcp add vijeo -- C:\tools\vijeo-mcp\vijeo-mcp.exe --profile compact
```

**Cliente MCP genérico (`.mcp.json` / Cursor / Antigravity / Claude Desktop):**

```json
{
  "mcpServers": {
    "vijeo": {
      "command": "C:\\tools\\vijeo-mcp\\vijeo-mcp.exe",
      "args": []
    }
  }
}
```

> Agregá `"--profile", "offline"` (o `"--offline-only"`) si sólo vas a trabajar sobre archivos `.vdz` sin abrir Vijeo-Frame, o `"--profile", "compact"` para exponer únicamente las 17 herramientas troncales.

---

## Ejemplos rápidos

### Diagnóstico y benchmark CLI

```powershell
# Diagnóstico del entorno (admite --json)
vijeo-mcp.exe --doctor

# Benchmark offline reproducible (frío vs. caliente de SwxCache y ScriptEngine)
vijeo-mcp.exe --bench C:\proyectos\MiPlanta.vdz
```

Ejemplo de salida de `--doctor`:

```text
[OK] Instalacion   Vijeo-Designer 6.3.0.103 (vd63, exact)
[OK] ScriptEngine  vijeo-script-x86.exe | self-test cold 35.2 ms, warm 0.29 ms
[OK] TargetInfo    59 modelos (56 creables, 15 familias) | cache: hit (8.3 ms)
[OK] Toolchest     139 bibliotecas, 4481 piezas | cache: hit
[OK] Auxiliares    public.xsd: OK | DataConverter.exe: OK
```

### Lote transaccional con `vdz_batch`

En una sola llamada podés crear variables con alarma numérica, crear una pantalla, insertar un `BarGraph` y validar todo antes de escribir el `.vdz`:

```json
{
  "path": "C:\\proyectos\\Planta.vdz",
  "save_as": "C:\\proyectos\\Planta_v2.vdz",
  "validate_after": true,
  "steps": [
    {
      "step": "variables",
      "operations": [
        {
          "op": "add",
          "name": "NivelTanque",
          "data_type": "REAL",
          "settings": {
            "alarm": { "enabled": true, "lolo": 5.0, "lo": 15.0, "hi": 85.0, "hihi": 95.0, "deadband": 1.0, "group": "AlarmGroup1" }
          }
        }
      ]
    },
    { "step": "panel_create", "name": "Tanques" },
    {
      "step": "panel_insert",
      "panel": "Tanques",
      "items": [
        { "kind": "bar_graph", "name": "BG_Nivel", "x": 40, "y": 40, "width": 60, "height": 220, "variable": "NivelTanque", "min": 0, "max": 100 }
      ]
    }
  ]
}
```

---

## Opciones de línea de comandos

| Opción | Descripción |
|---|---|
| `--profile <full\|offline\|compact>` | Perfil de herramientas expuestas: `full` (**62**), `offline` (**45**) o `compact` (**17** esenciales) |
| `--offline-only` | Alias compatible de `--profile offline` (oculta las 17 herramientas de UI online) |
| `-V`, `--version` | Muestra la versión de `vijeo-mcp` y sale |
| `--doctor [--json]` | Diagnóstico del entorno sin arrancar el servidor (exit `0` si está saludable) |
| `--bench <ruta.vdz> [--json]` | Benchmark offline (frío vs. caliente) sobre un `.vdz` o `.SwxCF` |
| `--probe-models` / `--probe-only <texto>` | Prueba en Vijeo qué modelos permite crear la licencia instalada y cachea el resultado en `%LOCALAPPDATA%\vijeo-mcp` |
| `--vijeo-version 6.3` | Fija la versión de Vijeo-Designer a utilizar |
| `--max-instances 3` | Máximo de instancias simultáneas de `Vijeo-Frame.exe` |
| `--start-timeout 30` | Timeout base de arranque (mínimo 180 s al abrir/crear proyectos por migración de versión) |
| `--call-timeout 60` / `--build-timeout 600` | Timeouts de operaciones UI y compilación / exportación XML |
| `--dialog-grace 1500` | Margen (ms) antes de fallar ante un diálogo desconocido |
| `--protect <dir>` | Carpeta adicional protegida contra escritura (repetible) |
| `--cache-dir <dir>` / `--log-file <ruta>` | Directorio de caché y archivo de log (nivel con `RUST_LOG`) |

---

## Requisitos

- **Windows** (x64). Para herramientas offline sobre `.vdz`/`.SwxCF` (`vdz_*`, `target_config*`, `panel_*` con `path`, etc.), **no es obligatorio tener Vijeo-Designer instalado**: si no se detecta instalación, el servidor arranca automáticamente en modo offline puro.
- **Vijeo-Designer 6.3** (`6.3.0.103` verificado, con `TargetInfo`, `HMI IO` y `ScriptEngine.dll`) y sesión de escritorio únicamente para compilación de scripts con `ScriptEngine.dll`, catálogos de la instalación y herramientas online que abren `Vijeo-Frame.exe`.
- Sólo para `project_export_xml`: clave de registro `HKLM\SOFTWARE\WOW6432Node\Schneider Electric\Vijeo-Designer63\Vijeo-Frame\Options\SupportsXMLImportExport = 1` (DWORD). Ninguna herramienta offline (`vdz_*`, `script_lint`, `variable_lookup`) requiere esa clave ni `Export Project`.

---

## Catálogo de herramientas

> **62 herramientas** en modo completo (`--profile full`) · **45 herramientas** con `--profile offline` / `--offline-only` · **17 herramientas** con `--profile compact` · **3 MCP Resources** (`vijeo://guide/offline-tools`, `vijeo://guide/variables-and-scripts`, `vijeo://guide/panels-and-ui`) · **5 MCP Prompts** (`auditar_proyecto`, `crear_pantalla_hmi`, `clonar_equipo_y_variables`, `documentar_proyecto`, `revisar_alarmas`).
>
> Las herramientas unificadas aceptan **`path`** (offline sobre `.vdz`, preferido) o **`project`** (proyecto abierto en Vijeo-Frame; en lecturas pasá `sync_from_ui: true` sólo si editaste a mano en la ventana de Vijeo).

### Resumen ejecutivo, lotes, validación, diff y documentación

| Herramienta | Modo | Qué hace |
|---|---|---|
| `vdz_overview` | `path` / `project` | Resumen ejecutivo del proyecto en 1 llamada: target/modelo/resolución/red ETH1-ETH2, totales de variables, equipos, paneles, acciones y subsistemas |
| `vdz_batch` | Offline | Transacción atómica multi-paso (16 tipos de operación) en memoria con `validate_after` y rollback automático |
| `vdz_validate` | `path` / `project` | Validador estático pre-build en `< 1 s`: enlaces rotos (`4310`), smart objects vacíos (`4336`), `PanelID` colgantes (`2010`), red/ETH2 (`1125`/`1126`/`1331`), reglas de variables (`1110`/`2003`) y scripts |
| `vdz_diff` | Offline | Comparación semántica entre dos `.vdz`/`.SwxCF` (targets, I/O, variables, alarmas, pantallas, objetos, acciones y scripts; `summary_only: true` para resumen rápido) |
| `vdz_doc_export` | `path` / `project` | Genera documentación técnica completa en Markdown (comunicaciones, variables, alarmas, pantallas, acciones y referencias cruzadas), con `save_to` opcional |

### Variables, alarmas y referencias cruzadas

| Herramienta | Modo | Qué hace |
|---|---|---|
| `vdz_variable_list` | `path` / `project` | Lista variables con filtros (`folder`, `data_type`, `has_alarm`, `include_system`, `include_elements`) y paginación (`limit`/`offset`) |
| `variable_lookup` | `path` / `project` | Consulta existencia, tipo y dirección de una variable sin exportar `.vxml` |
| `vdz_variable_edit` | Offline | CRUD en lote: variables (`add`, `set`, `clone`, `delete`, `rename`, `move`), carpetas, UDTs (`add_data_type`), estructuras (`add_structure_variable`), indirectas (`add_indirect`, `set_indirect_template`), grupos de alarmas (`add_alarm_group`, `rename_alarm_group`), alarmas BOOL y **numéricas** (`lolo`/`lo`/`hi`/`hihi`/`deadband`/`target`/`minor`/`major`), `retentive`, `sharing`, `input_range` y `data_scaling` |
| `variables_import` | `path` / `project` | Importación masiva desde CSV (`csv`, `csv_text`) o lista `variables` (offline directo a `.vdz` u online vía Vijeo) |
| `variables_generate_csv` | Offline / `project` | Genera un CSV en formato Export/Import de Vijeo validando palabras reservadas |
| `vdz_cross_references` | `path` / `project` | Mapa de usos por variable, variables sin usar (`only_unused`) y enlaces rotos (`only_broken`), con paginación |

### Pantallas, widgets y render SVG/PNG

| Herramienta | Modo | Qué hace |
|---|---|---|
| `vdz_panel_list` | `path` / `project` | Lista paneles base (con carpetas `BP:\Carpeta\Panel`), maestros y popups con `PanelID`/`WindowID` y cantidad de objetos |
| `vdz_panel_objects` | `path` / `project` | Inspecciona objetos de paneles **base, popup o maestro** directo del `.SwxCF` (incluidos `BarGraph`, `Meter`, `Arc`, `Polyline`, `Polygon`, `Image`, `NativeList`, `TrendGraph` y `SmartObject`), con filtros `kind`/`text` y paginación `limit`/`offset` |
| `vdz_panel_render` | `path` / `project` | Renderiza cualquier panel a **SVG 1.1** en `< 10 ms` y a **PNG** (`save_png` o `include_image: true` como `ContentBlock::image` para inspección visual multimodal), detectando objetos fuera de límites o solapados (`layout_issues`), con `save_svg` opcional |
| `panel_create`, `panel_rename`, `panel_delete` | `path` / `project` | Crea, renombra o borra paneles (offline sobre `.vdz` o vía Navigator en Vijeo-Frame) |
| `vdz_panel_clone`, `vdz_panel_folder_create` | Offline | Clona paneles base, maestros o ventanas emergentes (`group`, `panel_id`, `master_panel_id`, `empty: true` en base) o crea carpetas anidadas de paneles |
| `panel_edit`, `panel_insert` | `path` / `project` | Edita (`remap_panel_ids`, `set_master_panel` para enlazar/desenlazar paneles maestros offline, textos, colores, acciones, animaciones, smart objects) e inserta objetos (botones con scripts, lámparas, displays, textos, formas, `BarGraph`, `Meter`, `Arc`, `Polyline`, `Polygon`, **`TrendGraph`**, **`AlarmSummary`**). Con `path` opera directo sobre `.SwxCF`; con `project` usa portapapeles OLE (necesario para piezas de `toolchest`). Soporta `return_objects` y `defer_save` |

### Acciones y scripts

| Herramienta | Modo | Qué hace |
|---|---|---|
| `vdz_action_list`, `vdz_panel_report` | `path` / `project` | Lee acciones globales y acciones de panel directo de `ActionsManagerStream` (`vdz_action_list` admite paginación `limit`/`offset`) |
| `vdz_action_edit` | Offline | Crea, actualiza o borra acciones globales y de panel (`OnOpen`, `OnClose`, `WhileOpen`, periódicas, condicionales, etc.) resolviendo OIDs y compilando scripts vía `vijeo-script-x86.exe` |
| `script_lint` | `path` / `project` / texto | Linter Rust + compilación real contra `ScriptEngine.dll` (soporta `Sys`, `Sound`, `LPopupWindow`, `LAlarmGroup`, `LAlarm`, `LRecipe`, `TextFile`, `LPanel`, etc.) |

### Comunicaciones, I/O y subsistemas

| Herramienta | Modo | Qué hace |
|---|---|---|
| `target_config` | `path` / `project` | Descarga (ETH1/ETH2), drivers, equipos y `scan_group_details` (`scan_rate_ms`, `data_sharing`) |
| `target_config_set` | Offline | Edita ETH1/ETH2, `DriverConfig`, equipos Modbus TCP/serie (`ProtocolConfig`) y propiedades/renombrado/`initial_panel_id` de target |
| `vdz_equipment_add`, `vdz_equipment_remove`, `vdz_scangroup_edit` | Offline | Alta/baja de equipos Modbus TCP bajo drivers existentes (con registro automático del grupo de escaneo en `TagDatabase`) y edición/renombrado de grupos de escaneo |
| `vdz_subsystems` | `path` / `project` | Lee seguridad (grupos, usuarios, política), recetas y registro de datos (`section`: `all`/`security`/`recipes`/`data_logging`) |
| `vdz_security_user_edit` | Offline | Alta, edición y baja de usuarios y grupos (`add_group`, `remove_group`, inicialización automática en proyectos sin BD de usuarios) con hashes compatibles con Vijeo 6.3 |
| `vdz_recipes_edit` | Offline | Alta, edición y baja de recetas, renombrado y creación de nuevos grupos de recetas con ingredientes (`add_group`, incluso desde cero) |
| `vdz_datalogging_edit` | Offline | Alta, edición y baja de grupos y horarios de registro de datos |

### Estado, catálogos y utilidades

| Herramienta | Qué hace |
|---|---|
| `vijeo_installations`, `vijeo_status` | Instalaciones detectadas, capacidades, instancias abiertas y carpetas temporales huérfanas |
| `catalog_list_models`, `catalog_list_families`, `catalog_list_drivers` | Catálogo de HMIs y drivers instalados (carga diferida con caché en disco) |
| `toolchest_list` | Bibliotecas y búsqueda indexada en caché de piezas de la Toolchest |
| `vdz_copy`, `vdz_rename`, `vdz_delete` | Copia, renombra o envía `.vdz` a la Papelera sin abrir Vijeo |
| `xml_validate`, `data_convert` | Valida `.vxml` contra `public.xsd` (worker persistente) y convierte `.rcp`/`.dat` ↔ CSV con `DataConverter.exe` |

<details>
<summary><strong>Herramientas online de Vijeo-Frame (17 tools — ocultas con <code>--offline-only</code>)</strong></summary>

| Herramienta | Qué hace |
|---|---|
| `project_new`, `project_open`, `project_info`, `project_save`, `project_close`, `project_rename`, `project_show_in_vijeo` | Ciclo de vida completo de proyectos abiertos en instancias visibles de `Vijeo-Frame.exe` (sobre copias temporales) |
| `target_list`, `target_add`, `target_rename`, `target_delete` | Gestión de targets en un proyecto abierto |
| `project_build`, `target_build`, `project_messages` | `Build All` con diagnóstico estructurado de la Feedback Zone (`include_output: true` para log crudo). Acepta `project` o `path` |
| `project_export_xml` | Exporta `<proyecto>.vxml` e imágenes (requiere `SupportsXMLImportExport=1`) |
| `project_goto` | Abre un panel base en la ventana de Vijeo-Frame |
| `equipment_add` | Añade equipos/drivers (Modbus TCP/RTU, XWAY, Siemens, Rockwell…) mediante el asistente New Driver |

</details>

---

## Rendimiento, protocolo MCP y seguridad

- **Cachés y baja latencia**: carga diferida con caché en disco (`%LOCALAPPDATA%\vijeo-mcp`) para `TargetInfo` y `Toolchest`; caché en memoria `SwxCache` por `(ruta, mtime, tamaño)` para `.vdz`/`.SwxCF`; puente nativo `vijeo-script-x86.exe` en `< 1 ms` caliente y worker XSD persistente en `~10 ms`.
- **Protocolo MCP completo**: `notifications/progress` en operaciones largas cuando el cliente envía `progressToken`, cancelación cooperativa, errores estructurados `{code, message, hint}` con sugerencias *"¿quisiste decir...?"*, paginación/filtros, 3 MCP Resources y 5 MCP Prompts.
- **Protección de proyectos reales**: nunca abre ni guarda dentro de `Vijeo-Manager` (salvo sus propias carpetas temporales `MCP_TMP_<pid>_<n>`), la carpeta de instalación ni rutas `--protect`. No existen herramientas de descarga a HMI.
- **Escritura atómica con verificación**: todas las mutaciones offline (`vdz_batch`, `target_config_set`, `vdz_equipment_*`, `vdz_scangroup_edit`, `vdz_variable_edit`, `variables_import`, `panel_*`, `vdz_action_edit`, `vdz_security_user_edit`, `vdz_recipes_edit`, `vdz_datalogging_edit`) escriben a un temporal único `<destino>.mcp-tmp-<pid>-<n>`, verifican el roundtrip completo antes de renombrar atómicamente y rechazan destinos abiertos con `project_open`.
- **Cierre limpio**: al cerrarse `stdin` o recibir `Ctrl+C`, cierra todas las instancias de Vijeo sin guardar y finaliza los workers hijos sin dejar procesos huérfanos.

---

## Arquitectura y compilación

El workspace está dividido en 7 crates Rust:

- `crates/vijeo-core` — modelos de dominio, capacidades, errores, sugerencias y traits del backend.
- `crates/vijeo-dat` — lector/escritor de catálogos `.dat`.
- `crates/vijeo-vdz` — motor binario offline puro `.vdz`/`.SwxCF` (variables, pantallas, widgets, acciones, subsistemas, validación, render SVG/PNG, diff y docs; cero dependencias de Win32/`vijeo-ui`).
- `crates/vijeo-ui` — automatización Win32/OLE, portapapeles STA persistente y gestión de procesos.
- `crates/vijeo-backend-vd63` — driver de Vijeo-Designer 6.3, automatización UI, caché/orquestación y fallback offline.
- `crates/vijeo-script-x86` — puente COM nativo 32 bits (`i686-pc-windows-msvc`) para `ScriptEngine.dll`.
- `crates/vijeo-mcp` — servidor MCP (`rmcp` 3.12), CLI (`--profile`, `--doctor`, `--bench`, `--version`), MCP Resources y MCP Prompts.

### Compilar desde fuente

Requiere toolchain Rust MSVC con los targets `x86_64-pc-windows-msvc` e `i686-pc-windows-msvc`:

```bash
rustup target add i686-pc-windows-msvc
cargo build --release -p vijeo-mcp
cargo build --release --target i686-pc-windows-msvc -p vijeo-script-x86
```

### Pruebas

```bash
# Suite offline (unitarias, integración y smoke tests del servidor MCP)
cargo test --workspace

# Suite contra Vijeo-Designer 6.3 real (abre ventanas visibles sobre copias en %TEMP%)
cargo test --workspace --features vijeo-backend-vd63/live-vijeo,vijeo-mcp/live-vijeo -- --test-threads=1
```

### Releases

```powershell
.\scripts\release.ps1                 # pruebas + build x64/x86 + dist\vijeo-mcp-<versión>.zip + .sha256
.\scripts\release.ps1 -Publish        # crea el release v<versión>; release.yml adjunta los assets en CI
```

Ver historial de cambios completo en [CHANGELOG.md](CHANGELOG.md).
