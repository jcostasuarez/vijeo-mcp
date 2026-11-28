//! Operaciones sobre ficheros: validación XSD, generación de CSV, DataConverter y gestión de `.vdz`.

use std::path::{Path, PathBuf};

use vijeo_core::*;

use crate::{dataconv, langdb, swx, validate, varcsv, vdz, xsd};

use super::cache::unique_tmp_path;
use super::offline_ops::read_tagdb;
use super::{check_vdz_input, same_path, select_target, Vd63Backend, PUBLIC_XSD};

/// CSV de variables listo para escribir, con lo que se vio al compararlo con el proyecto.
pub(super) struct GeneratedCsv {
    pub(super) bytes: Vec<u8>,
    pub(super) variables: usize,
    pub(super) folders: usize,
    pub(super) language: String,
    /// Variables que ya existen en el target.
    pub(super) repeated: Vec<String>,
    pub(super) warnings: Vec<String>,
    pub(super) notes: Vec<String>,
}

impl Vd63Backend {
    /// Variables y grupos de escaneo del target `target` del proyecto `p` (o del único que tenga),
    /// leídos directamente del `.SwxCF` sin Export Project.
    fn csv_context(&self, p: ProjectId, target: Option<&str>) -> VijeoResult<(Option<String>, Vec<VariableInfo>, Vec<String>)> {
        let inst = self.get(p)?;
        let mut cfb = self.swx_cache.open_swx(&inst.swx_path)?;
        let (db, name) = read_tagdb(&mut cfb, target)?;
        let lang = langdb::load(&mut cfb, db.active).and_then(|(_, r)| r.ok()).and_then(|t| t.language_names().first().map(|s| (*s).to_owned()));
        let vars = db.variables(&name, true, false);
        let mut groups: Vec<String> = Vec::new();
        for c in select_target(swx::read_targets(&mut cfb, None), Some(&name))? {
            for d in c.drivers {
                for e in d.equipment {
                    groups.push(e.name.clone());
                    groups.extend(e.scan_groups);
                }
            }
        }
        Ok((lang, vars, groups))
    }

    /// Genera el CSV de `variables`; con `project` toma de él el idioma y avisa de nombres repetidos y de
    /// grupos de escaneo que no son de ningún equipo del target.
    pub(super) fn generate_csv(
        &self,
        variables: &[VariableSpec],
        language: Option<&str>,
        encoding: CsvEncoding,
        project: Option<(ProjectId, Option<&str>)>,
    ) -> VijeoResult<GeneratedCsv> {
        let mut warnings = Vec::new();
        let mut notes = Vec::new();
        let context = match project {
            Some((p, target)) => Some(self.csv_context(p, target)?),
            None => None,
        };
        let language = match (language, context.as_ref().and_then(|c| c.0.clone())) {
            (Some(l), Some(pl)) if !l.trim().eq_ignore_ascii_case(&pl) => {
                warnings.push(format!("el primer idioma del proyecto es «{pl}» y se pidió «{}»", l.trim()));
                l.trim().to_owned()
            }
            (Some(l), _) => l.trim().to_owned(),
            (None, Some(pl)) => pl,
            (None, None) => {
                notes.push("sin project, la columna del idioma se llama «Idioma1 ID»: si el proyecto tiene otro idioma (p.ej. Español), indícalo en language".into());
                "Idioma1".into()
            }
        };
        let v = self.inst.product_version;
        let csv = varcsv::build(variables, &language, &format!("{}.{}.{}", v.major, v.minor, v.patch))?;
        let mut repeated = Vec::new();
        if let Some((_, existing, groups)) = &context {
            let names: std::collections::BTreeSet<String> = existing.iter().map(|v| v.name.to_lowercase()).collect();
            repeated = csv.rows.iter().filter(|r| names.contains(&r.name.to_lowercase())).map(|r| r.name.clone()).collect();
            let mut unknown: Vec<&str> = csv.rows.iter().filter_map(|r| r.scan_group.as_deref()).filter(|g| !groups.iter().any(|x| x.eq_ignore_ascii_case(g))).collect();
            unknown.sort();
            unknown.dedup();
            if !unknown.is_empty() {
                warnings.push(format!("grupos de escaneo que no son de ningún equipo del target (Vijeo pedirá a cuál asignarlos): {}", unknown.join(", ")));
            }
        }
        let (bytes, lossy) = varcsv::encode(&csv.text, encoding == CsvEncoding::Unicode);
        if lossy {
            warnings.push(format!(
                "algunos caracteres no existen en la página de códigos OEM {} y se escribieron como «?»: usa encoding=unicode",
                vijeo_ui::text::oem_code_page()
            ));
        }
        Ok(GeneratedCsv { bytes, variables: csv.rows.len(), folders: csv.folders.len(), language, repeated, warnings, notes })
    }

    /// Se niega si `p` está abierto como proyecto en el MCP (su ventana no vería el cambio y lo pisaría al guardar).
    fn refuse_open(&self, field: &str, p: &Path) -> VijeoResult<()> {
        for i in self.pool.lock().unwrap_or_else(|e| e.into_inner()).map.values() {
            if i.path().is_some_and(|q| same_path(&q, p)) {
                return Err(VijeoError::Refused(format!("{field}: {} está abierto como proyecto {}: ciérralo antes con project_close", p.display(), i.id)));
            }
        }
        Ok(())
    }

    /// Destino `.vdz` válido: fuera de las carpetas protegidas, con carpeta, no abierto en el MCP y, si existe, sólo con
    /// `overwrite` (salvo que sea `src`).
    fn vdz_target(&self, field: &str, dest: &Path, overwrite: bool, src: Option<&Path>) -> VijeoResult<PathBuf> {
        let d = validate::vdz_path(field, dest, &self.protected)?;
        if !d.parent().is_some_and(Path::is_dir) {
            return Err(VijeoError::invalid(field, format!("la carpeta de {} no existe", d.display())));
        }
        let is_src = src.is_some_and(|s| same_path(s, &d));
        if d.exists() && !is_src && !overwrite {
            return Err(VijeoError::invalid(field, format!("{} ya existe (usa overwrite=true para reemplazarlo)", d.display())));
        }
        self.refuse_open(field, &d)?;
        Ok(d)
    }

    /// Aviso si Vijeo ya tiene en su lista un proyecto con ese nombre.
    fn vijeo_list_note(&self, name: &str) -> Option<String> {
        self.workspace.join(name).exists().then(|| {
            format!("Vijeo ya tiene un proyecto «{name}» en su lista: project_show_in_vijeo se negaría a abrir éste (cambia el nombre con name)")
        })
    }
}

impl FileOps for Vd63Backend {
    fn validate_xml(&self, path: &Path, max_issues: usize) -> VijeoResult<XmlValidation> {
        self.require(Capability::XmlValidate)?;
        // Sólo se lee: puede estar en cualquier carpeta.
        if !path.is_absolute() || !path.is_file() {
            return Err(VijeoError::invalid("path", format!("{} no es la ruta absoluta de un fichero que exista", path.display())));
        }
        let mut r = xsd::validate(path, &self.inst.frame_dir.join(PUBLIC_XSD), max_issues.clamp(1, 1000))?;
        if !r.valid && r.fatal.is_none() {
            r.notes.push(
                "los .vxml que exporta Vijeo 6.3 tampoco validan del todo contra public.xsd (p.ej. Download sin DHCP/UseNAT/DNS, PopPanel sin Condition, \
                 atributos RTN/UNACK/ACK de las alarmas): compara con el XML exportado del mismo proyecto antes de dar un error por bueno"
                    .into(),
            );
        }
        Ok(r)
    }

    fn variables_csv(&self, req: &VariableCsvRequest) -> VijeoResult<VariableCsvResult> {
        self.require(Capability::VariableCsv)?;
        if !req.path.extension().is_some_and(|e| e.eq_ignore_ascii_case("csv")) {
            return Err(VijeoError::invalid("path", "tiene que ser un .csv"));
        }
        let dest = validate::output_dir("path", &req.path, &self.protected)?;
        if dest.exists() && !req.overwrite {
            return Err(VijeoError::invalid("path", format!("{} ya existe (usa overwrite=true para reemplazarlo)", dest.display())));
        }
        if !dest.parent().is_some_and(Path::is_dir) {
            return Err(VijeoError::invalid("path", "la carpeta de destino no existe"));
        }
        let project = match req.project {
            Some(p) => Some((p, req.target.as_deref())),
            None if req.target.is_some() => return Err(VijeoError::invalid("target", "sólo con project")),
            None => None,
        };
        let g = self.generate_csv(&req.variables, req.language.as_deref(), req.encoding, project)?;
        let mut warnings = g.warnings;
        let mut notes = g.notes;
        if !g.repeated.is_empty() {
            warnings.push(format!(
                "{} variable(s) ya existen en el target y sólo se reemplazan si al importar eliges «Overwrite existing variables»: {}",
                g.repeated.len(),
                g.repeated.iter().take(20).cloned().collect::<Vec<_>>().join(", ")
            ));
        }
        let tmp = unique_tmp_path(&dest);
        std::fs::write(&tmp, &g.bytes).and_then(|_| std::fs::rename(&tmp, &dest)).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            VijeoError::io(&dest, e)
        })?;
        notes.push("impórtalo con variables_import (csv) o en Vijeo con clic derecho en Variables › Import Variables (tipo CSV, delimitador coma)".into());
        if req.encoding == CsvEncoding::Unicode {
            notes.push("el CSV Unicode (UTF-16 con BOM) no se ha probado a importar; el OEM es el formato que exporta Vijeo".into());
        }
        Ok(VariableCsvResult { path: dest, variables: g.variables, folders: g.folders, encoding: req.encoding, language: g.language, warnings, notes })
    }

    fn convert_data(&self, req: &DataConvertRequest) -> VijeoResult<DataConvertResult> {
        self.require(Capability::DataConvert)?;
        if !req.input.is_absolute() || !req.input.exists() {
            return Err(VijeoError::invalid("input", format!("{} no es una ruta absoluta que exista", req.input.display())));
        }
        let output = validate::output_dir("output", &req.output, &self.protected)?;
        if let Some(rp) = &req.recipe_dir {
            if !rp.is_absolute() || !rp.is_dir() {
                return Err(VijeoError::invalid("recipe_dir", format!("{} no es una carpeta que exista", rp.display())));
            }
            if same_path(rp, &output) {
                return Err(VijeoError::invalid("recipe_dir", "tiene que ser distinta de output (DataConverter valida una contra otra)"));
            }
        }
        std::fs::create_dir_all(&output).map_err(|e| VijeoError::io(&output, e))?;
        let req = DataConvertRequest { output, ..req.clone() };
        dataconv::run(&self.inst.frame_dir.join(dataconv::EXE), &req, self.cfg.build_timeout)
    }

    fn copy_vdz(&self, src: &Path, dest: &Path, name: Option<&str>, overwrite: bool) -> VijeoResult<VdzFileResult> {
        self.require(Capability::VdzFiles)?;
        // El origen sólo se lee: vale cualquier .vdz (también los ejemplos de la instalación).
        check_vdz_input("path", src)?;
        let dest = self.vdz_target("dest", dest, overwrite, Some(src))?;
        if same_path(src, &dest) {
            return Err(VijeoError::invalid("dest", "es el mismo fichero que path"));
        }
        let old = swx::project_name(src)?;
        let (name, mut notes) = project_name_for(name, &dest, &old)?;
        write_vdz_copy(src, &dest, &name)?;
        self.swx_cache.invalidate(&dest);
        notes.extend(self.vijeo_list_note(&name));
        Ok(VdzFileResult { path: dest, name, from: Some(src.to_path_buf()), notes })
    }

    fn rename_vdz(&self, src: &Path, dest: Option<&Path>, name: Option<&str>, overwrite: bool) -> VijeoResult<VdzFileResult> {
        self.require(Capability::VdzFiles)?;
        check_vdz_input("path", src)?;
        let src = validate::vdz_path("path", src, &self.protected)?;
        if dest.is_none() && name.is_none() {
            return Err(VijeoError::invalid("dest", "indica dest (fichero nuevo), name (nombre de proyecto nuevo) o los dos"));
        }
        self.refuse_open("path", &src)?;
        let dest = match dest {
            Some(d) => self.vdz_target("dest", d, overwrite, Some(&src))?,
            None => src.clone(),
        };
        let old = swx::project_name(&src)?;
        let (new_name, mut notes) = match (name, dest != src) {
            (None, false) => (old.clone(), Vec::new()),
            _ => project_name_for(name, &dest, &old)?,
        };
        let moved = !same_path(&src, &dest);
        let case_only = moved && src.to_string_lossy().eq_ignore_ascii_case(&dest.to_string_lossy());
        if new_name == old && !moved && !case_only {
            return Err(VijeoError::invalid("name", format!("el proyecto ya se llama «{old}» y el fichero no cambia")));
        }
        if new_name != old {
            write_vdz_copy(&src, &dest, &new_name)?;
            if moved && !case_only {
                std::fs::remove_file(&src).map_err(|e| VijeoError::io(&src, format!("el nuevo .vdz quedó en {}, pero no se pudo borrar el original: {e}", dest.display())))?;
            }
        } else if std::fs::rename(&src, &dest).is_err() {
            // Otra unidad: copia, comprobación y borrado del original.
            write_vdz_copy(&src, &dest, &new_name)?;
            std::fs::remove_file(&src).map_err(|e| VijeoError::io(&src, format!("el .vdz se copió a {}, pero no se pudo borrar el original: {e}", dest.display())))?;
        }
        self.swx_cache.invalidate(&src);
        self.swx_cache.invalidate(&dest);
        if new_name != old {
            notes.push(format!("nombre de proyecto: «{old}» → «{new_name}»"));
        }
        notes.extend(self.vijeo_list_note(&new_name));
        Ok(VdzFileResult { path: dest, name: new_name, from: Some(src), notes })
    }

    fn delete_vdz(&self, path: &Path) -> VijeoResult<VdzFileResult> {
        self.require(Capability::VdzFiles)?;
        check_vdz_input("path", path)?;
        let path = validate::vdz_path("path", path, &self.protected)?;
        self.refuse_open("path", &path)?;
        let name = swx::project_name(&path)?;
        vijeo_ui::process::recycle(&path)?;
        self.swx_cache.invalidate(&path);
        Ok(VdzFileResult {
            path,
            name,
            from: None,
            notes: vec!["está en la Papelera de reciclaje: se recupera desde ahí (no se borró definitivamente)".into()],
        })
    }
}

/// Nombre de proyecto para una copia o un renombrado: el pedido o, si no, el del fichero destino si es un nombre válido
/// (si no, se deja el que tenía).
fn project_name_for(name: Option<&str>, dest: &Path, old: &str) -> VijeoResult<(String, Vec<String>)> {
    if let Some(n) = name.map(str::trim) {
        validate::name("name", n)?;
        return Ok((n.to_owned(), Vec::new()));
    }
    let stem = dest.file_stem().and_then(|s| s.to_str()).unwrap_or_default().trim().to_owned();
    if validate::name("name", &stem).is_ok() {
        Ok((stem, Vec::new()))
    } else {
        Ok((old.to_owned(), vec![format!("«{stem}» no vale como nombre de proyecto: se deja «{old}» (indica name para cambiarlo)")]))
    }
}

/// Escribe `src` con el proyecto `name` en `dest`: al lado, como temporal, y sólo lo pone en su sitio si se relee bien.
fn write_vdz_copy(src: &Path, dest: &Path, name: &str) -> VijeoResult<()> {
    let tmp = unique_tmp_path(dest);
    let r = (|| {
        vdz::copy_with_project_name(src, &tmp, name)?;
        swx::open_vdz(&tmp)?;
        let got = swx::project_name(&tmp)?;
        if got != name {
            return Err(VijeoError::Internal(format!("la copia quedó con el nombre «{got}» en vez de «{name}»")));
        }
        std::fs::rename(&tmp, dest).map_err(|e| VijeoError::io(dest, e))
    })();
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}
