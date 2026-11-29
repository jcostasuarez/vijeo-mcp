//! Prompts MCP reutilizables en español para flujos habituales de Vijeo-Designer.

use rmcp::model::{
    GetPromptRequestParams, GetPromptResult, JsonObject, ListPromptsResult, Prompt, PromptArgument, PromptMessage, Role,
};
use rmcp::ErrorData as McpError;

fn arg(name: &str, description: &str, required: bool) -> PromptArgument {
    PromptArgument::new(name).with_description(description).with_required(required)
}

fn req_arg(args: Option<&JsonObject>, key: &str) -> Result<String, McpError> {
    let val = args
        .and_then(|m| m.get(key))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match val {
        Some(s) => Ok(s.to_owned()),
        None => Err(McpError::invalid_params(
            format!("falta el argumento obligatorio «{key}»"),
            None,
        )),
    }
}

fn opt_arg(args: Option<&JsonObject>, key: &str) -> Option<String> {
    args.and_then(|m| m.get(key))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

pub fn list_prompts() -> ListPromptsResult {
    let prompts = vec![
        Prompt::new(
            "auditar_proyecto",
            Some("Audita un proyecto .vdz offline: validación estática, referencias cruzadas, scripts y subsistemas."),
            Some(vec![
                arg("path", "Ruta completa al fichero .vdz o .SwxCF a auditar.", true),
                arg("target", "Nombre del target HMI a auditar (opcional; por defecto todos).", false),
            ]),
        )
        .with_title("Auditar proyecto HMI"),
        Prompt::new(
            "crear_pantalla_hmi",
            Some("Diseña, crea y verifica visualmente una pantalla HMI offline usando vdz_batch y vdz_panel_render."),
            Some(vec![
                arg("path", "Ruta completa al fichero .vdz del proyecto.", true),
                arg("panel_name", "Nombre del nuevo panel base (sin espacios ni puntos).", true),
                arg("description", "Descripción funcional y elementos deseados en la pantalla (opcional).", false),
            ]),
        )
        .with_title("Crear pantalla HMI"),
        Prompt::new(
            "clonar_equipo_y_variables",
            Some("Clona un equipo PLC, sus variables y pantallas asociadas de forma atómica con vdz_batch."),
            Some(vec![
                arg("path", "Ruta completa al fichero .vdz del proyecto.", true),
                arg("source_equipment", "Nombre del equipo origen a clonar.", true),
                arg("new_equipment", "Nombre del nuevo equipo destino.", true),
                arg("new_ip", "Dirección IPv4 del nuevo equipo destino.", true),
            ]),
        )
        .with_title("Clonar equipo y variables"),
        Prompt::new(
            "documentar_proyecto",
            Some("Genera documentación técnica en Markdown de un proyecto .vdz incluyendo subsistemas y estado de validación."),
            Some(vec![
                arg("path", "Ruta completa al fichero .vdz del proyecto.", true),
                arg("output_path", "Ruta del fichero .md de salida donde guardar la documentación (opcional).", false),
            ]),
        )
        .with_title("Documentar proyecto HMI"),
        Prompt::new(
            "revisar_alarmas",
            Some("Audita alarmas BOOL y numéricas de un proyecto .vdz comprobando configuración y referencias cruzadas."),
            Some(vec![
                arg("path", "Ruta completa al fichero .vdz del proyecto.", true),
                arg("target", "Nombre del target HMI a revisar (opcional; por defecto todos).", false),
            ]),
        )
        .with_title("Revisar alarmas"),
    ];
    ListPromptsResult::with_all_items(prompts)
}

pub fn get_prompt(request: &GetPromptRequestParams) -> Result<GetPromptResult, McpError> {
    let args = request.arguments.as_ref();
    match request.name.as_str() {
        "auditar_proyecto" => {
            let path = req_arg(args, "path")?;
            let target = opt_arg(args, "target");
            let target_hint = target
                .as_deref()
                .map(|t| format!(" (filtrando por `target: \"{t}\"` en cada herramienta)"))
                .unwrap_or_default();
            let text = format!(
                "Realiza una auditoría técnica offline completa del proyecto Vijeo-Designer en `{path}`{target_hint}.\n\n\
                 Sigue estos pasos en orden sin abrir Vijeo-Designer:\n\
                 1. Ejecuta `project_validate_offline` y `project_diagnose` con `path: \"{path}\"` (<150 ms, paridad 100% con el compilador de Vijeo 6.3 + `ScriptEngine.dll` + sugerencias accionables), o `vdz_validate` si prefieres el informe estructurado.\n\
                 2. Ejecuta `vdz_cross_references` con `only_broken: true` para listar todas las referencias rotas, y después `project_unused_audit` (o `vdz_cross_references` con `only_unused: true`) para detectar variables, paneles y popups huérfanos.\n\
                 3. Ejecuta `script_lint` con `path: \"{path}\"` para revisar en detalle la compilación y reglas estáticas de los scripts de acciones.\n\
                 4. Ejecuta `vdz_subsystems` con `path: \"{path}\"` para inspeccionar seguridad (grupos, usuarios y política de contraseñas), recetas y registro de datos (`data_logging`).\n\
                 5. Si el servidor tiene modo online con Vijeo-Frame disponible y necesitas verificación final en el IDE, ejecuta `project_build` (`path: \"{path}\"`, `preflight: true`).\n\
                 6. Presenta un informe estructurado por severidad (Crítico / Advertencia / Informativo) con recomendaciones concretas de corrección."
            );
            Ok(GetPromptResult::new(vec![PromptMessage::new_text(Role::User, text)])
                .with_description("Auditoría estática offline del proyecto Vijeo-Designer"))
        }
        "crear_pantalla_hmi" => {
            let path = req_arg(args, "path")?;
            let panel_name = req_arg(args, "panel_name")?;
            let description = opt_arg(args, "description");
            let desc_block = description
                .as_deref()
                .map(|d| format!("\nRequisitos funcionales indicados por el usuario:\n> {d}\n"))
                .unwrap_or_default();
            let text = format!(
                "Crea la nueva pantalla HMI `{panel_name}` en el proyecto `{path}` usando el flujo offline.{desc_block}\n\
                 Sigue estos pasos:\n\
                 1. Inspecciona las pantallas existentes con `vdz_panel_list` (`path: \"{path}\"`) para respetar convenciones de nombres, carpetas, numeración y paneles maestros.\n\
                 2. Consulta las variables disponibles con `vdz_variable_list` (`path: \"{path}\"`, usando filtros `folder`, `text` o `data_type` si el proyecto es grande) para enlazar únicamente variables existentes.\n\
                 3. Usa `vdz_batch` con `path: \"{path}\"` (prueba primero con `dry_run: true` si es complejo) combinando los pasos:\n\
                    - `panel_create` para crear el panel base `{panel_name}`.\n\
                    - `panel_insert` para insertar los widgets necesarios (`text`, `numeric_display`, `string_display`, `switch`, `lamp`, `bar_graph`, `meter`, formas, etc.) con coordenadas limpias y sin solapamientos.\n\
                    - Activa `validate_after: true` para garantizar atomicidad.\n\
                 4. Ejecuta `vdz_validate` (`path: \"{path}\"`) para confirmar que no se introdujeron enlaces rotos ni errores.\n\
                 5. Ejecuta `vdz_panel_render` sobre `{panel_name}` (con `include_image: true`) para comprobar `layout_issues` (objetos fuera de límites o solapados) y verificar visualmente el resultado.\n\
                 6. Si el modo online con Vijeo-Frame está disponible, ejecuta la compilación real con `project_build` (`path: \"{path}\"`) para confirmar 0 errores del compilador de Vijeo-Designer."
            );
            Ok(GetPromptResult::new(vec![PromptMessage::new_text(Role::User, text)])
                .with_description("Creación y verificación visual offline de una pantalla HMI"))
        }
        "clonar_equipo_y_variables" => {
            let path = req_arg(args, "path")?;
            let source_equipment = req_arg(args, "source_equipment")?;
            let new_equipment = req_arg(args, "new_equipment")?;
            let new_ip = req_arg(args, "new_ip")?;
            let text = format!(
                "Clona el equipo `{source_equipment}` como `{new_equipment}` (IP `{new_ip}`) junto con sus variables y pantallas asociadas en `{path}`.\n\n\
                 Sigue estos pasos de forma segura y atómica:\n\
                 1. Ejecuta `target_config` con `path: \"{path}\"` para identificar el target, el driver, el equipo `{source_equipment}`, su configuración de red y sus `scan_group_details`.\n\
                 2. Ejecuta `vdz_variable_list` con `path: \"{path}\"` filtrando por el equipo o carpeta de `{source_equipment}` para inventariar todas las variables y grupos de escaneo/alarmas a replicar.\n\
                 3. Identifica las pantallas asociadas con `vdz_panel_list` y `vdz_cross_references`.\n\
                 4. Ejecuta un único lote transaccional con `vdz_batch` (`path: \"{path}\"`, probando primero con `dry_run: true` y `validate_after: true`) que encadene:\n\
                    - `equipment_add`: crear `{new_equipment}` bajo el mismo driver con `ip_address: \"{new_ip}\"` y su nuevo grupo de escaneo.\n\
                    - `variables` (operación `clone`): clonar cada variable de `{source_equipment}` apuntando al nuevo `scan_group` y ajustando `alarm_group`/`description`/`alarm_message` si aplica.\n\
                    - `panel_clone`: clonar las pantallas de `{source_equipment}` para `{new_equipment}`.\n\
                    - `panel_edit` con `remap_panel_ids` (y sustituciones de variables/textos necesarias): actualizar la navegación (`ChangePanel`/`PopupOpen`) hacia los nuevos `PanelID`.\n\
                 5. Verifica el resultado con `vdz_validate` y, si el modo online con Vijeo-Frame está disponible, ejecuta la compilación real con `project_build` (`path: \"{path}\"`) para confirmar 0 errores reales de compilación antes de resumir el equipo añadido, variables clonadas y paneles remapeados."
            );
            Ok(GetPromptResult::new(vec![PromptMessage::new_text(Role::User, text)])
                .with_description("Clonación atómica de equipo, variables y pantallas con vdz_batch"))
        }
        "documentar_proyecto" => {
            let path = req_arg(args, "path")?;
            let output_path = opt_arg(args, "output_path");
            let save_hint = match output_path.as_deref() {
                Some(out) => format!("con `save_to: \"{out}\"` para guardar el Markdown en disco sin volcarlo completo en la respuesta"),
                None => "en línea (o propone una ruta `save_to` junto al `.vdz` si el proyecto es muy grande)".to_owned(),
            };
            let text = format!(
                "Genera la documentación técnica completa del proyecto Vijeo-Designer en `{path}`.\n\n\
                 Sigue estos pasos:\n\
                 1. Ejecuta `vdz_doc_export` con `path: \"{path}\"`, `include_scripts: true`, `include_xrefs: true`, {save_hint}.\n\
                 2. Ejecuta `vdz_subsystems` con `path: \"{path}\"` para recopilar el detalle de seguridad (grupos/usuarios/política), recetas y registro de datos (`data_logging`).\n\
                 3. Ejecuta `vdz_validate` con `path: \"{path}\"` (`include_scripts: true`) para adjuntar el estado de salud actual del proyecto (errores y advertencias).\n\
                 4. Entrega un resumen ejecutivo con métricas clave (targets, drivers/equipos, variables, pantallas, subsistemas y resultado de validación) e indica la ruta del documento generado si se guardó en disco."
            );
            Ok(GetPromptResult::new(vec![PromptMessage::new_text(Role::User, text)])
                .with_description("Generación de documentación técnica en Markdown del proyecto"))
        }
        "revisar_alarmas" => {
            let path = req_arg(args, "path")?;
            let target = opt_arg(args, "target");
            let target_hint = target
                .as_deref()
                .map(|t| format!(" en el target `{t}`"))
                .unwrap_or_default();
            let text = format!(
                "Audita todas las alarmas (BOOL y numéricas/analógicas) del proyecto `{path}`{target_hint}.\n\n\
                 Sigue estos pasos:\n\
                 1. Ejecuta `vdz_variable_list` con `path: \"{path}\"` y `has_alarm: true` (paginando con `limit`/`offset` si `truncated: true`) para obtener todas las variables con alarma configurada.\n\
                 2. Clasifica las alarmas en:\n\
                    - **Alarmas BOOL**: revisa mensaje, trigger (`ActiveHigh`/`ActiveLow`), severidad y grupo de alarma.\n\
                    - **Alarmas numéricas/analógicas**: revisa `alarm_type`, banda muerta (`AlarmDeadband`), límites (`AlarmLoLo`, `AlarmLo`, `AlarmHi`, `AlarmHiHi` o `target`/`minor`/`major`), coherencia de rangos (`LoLo < Lo < Hi < HiHi`), severidad y grupo.\n\
                 3. Ejecuta `vdz_cross_references` con `path: \"{path}\"` para comprobar qué variables de alarma se usan en pantallas, acciones o scripts, y detectar posibles alarmas sin mensaje, sin grupo o con enlaces rotos.\n\
                 4. Presenta una tabla resumen de hallazgos y anomalías (mensajes vacíos, límites invertidos, bandas muertas ausentes, grupos incoherentes o variables sin referencia) y sugiere correcciones aplicables con `vdz_variable_edit`."
            );
            Ok(GetPromptResult::new(vec![PromptMessage::new_text(Role::User, text)])
                .with_description("Auditoría de alarmas BOOL y numéricas del proyecto"))
        }
        other => Err(McpError::invalid_params(format!("prompt desconocido: {other}"), None)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Map, Value};

    fn args_obj(v: Value) -> Option<JsonObject> {
        match v {
            Value::Object(m) => Some(m),
            _ => Some(Map::new()),
        }
    }

    fn text_of(res: &GetPromptResult) -> &str {
        res.messages[0]
            .content
            .as_text()
            .expect("mensaje de texto")
            .text
            .as_str()
    }

    #[test]
    fn list_prompts_returns_all_five() {
        let res = list_prompts();
        let names: Vec<&str> = res.prompts.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "auditar_proyecto",
                "crear_pantalla_hmi",
                "clonar_equipo_y_variables",
                "documentar_proyecto",
                "revisar_alarmas",
            ]
        );
        for p in &res.prompts {
            assert!(p.description.as_deref().is_some_and(|d| !d.is_empty()), "sin descripción: {}", p.name);
            assert!(p.arguments.as_ref().is_some_and(|a| !a.is_empty()), "sin argumentos: {}", p.name);
        }
    }

    #[test]
    fn get_prompt_works_for_all_five_prompts() {
        let cases = [
            (
                "auditar_proyecto",
                json!({"path": "C:\\proj\\A.vdz", "target": "HMI1"}),
                &["vdz_validate", "vdz_cross_references", "script_lint", "vdz_subsystems", "project_build", "HMI1"][..],
            ),
            (
                "crear_pantalla_hmi",
                json!({"path": "C:\\proj\\A.vdz", "panel_name": "Bombas", "description": "Control de 2 bombas"}),
                &["vdz_panel_list", "vdz_variable_list", "vdz_batch", "panel_create", "panel_insert", "vdz_validate", "vdz_panel_render", "project_build", "Bombas", "Control de 2 bombas"][..],
            ),
            (
                "clonar_equipo_y_variables",
                json!({"path": "C:\\proj\\A.vdz", "source_equipment": "PLC1", "new_equipment": "PLC2", "new_ip": "192.168.1.20"}),
                &["target_config", "vdz_variable_list", "vdz_batch", "equipment_add", "panel_clone", "remap_panel_ids", "project_build", "PLC1", "PLC2", "192.168.1.20"][..],
            ),
            (
                "documentar_proyecto",
                json!({"path": "C:\\proj\\A.vdz", "output_path": "C:\\proj\\doc.md"}),
                &["vdz_doc_export", "vdz_subsystems", "vdz_validate", "C:\\proj\\doc.md"][..],
            ),
            (
                "revisar_alarmas",
                json!({"path": "C:\\proj\\A.vdz", "target": "HMI1"}),
                &["vdz_variable_list", "has_alarm: true", "vdz_cross_references", "BOOL", "HMI1"][..],
            ),
        ];

        for (name, args, expected_tokens) in cases {
            let mut req = GetPromptRequestParams::new(name);
            req.arguments = args_obj(args);
            let res = get_prompt(&req).unwrap_or_else(|e| panic!("falló {name}: {e:?}"));
            assert_eq!(res.messages.len(), 1);
            assert_eq!(res.messages[0].role, Role::User);
            let txt = text_of(&res);
            for tok in expected_tokens {
                assert!(txt.contains(tok), "prompt {name} no contiene {tok:?}:\n{txt}");
            }
        }
    }

    #[test]
    fn get_prompt_rejects_unknown_and_missing_required() {
        let err = get_prompt(&GetPromptRequestParams::new("no_existe")).unwrap_err();
        assert!(err.message.contains("desconocido"), "{err:?}");

        let err = get_prompt(&GetPromptRequestParams::new("auditar_proyecto")).unwrap_err();
        assert!(err.message.contains("path"), "{err:?}");

        let mut req = GetPromptRequestParams::new("clonar_equipo_y_variables");
        req.arguments = args_obj(json!({"path": "C:\\a.vdz", "source_equipment": "PLC1"}));
        let err = get_prompt(&req).unwrap_err();
        assert!(err.message.contains("new_equipment"), "{err:?}");
    }
}
