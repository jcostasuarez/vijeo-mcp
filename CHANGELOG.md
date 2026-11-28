# Changelog

Todos los cambios notables de `vijeo-mcp` se documentan en este fichero.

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
