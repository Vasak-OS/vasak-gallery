//! Exportar una selección hacia afuera, en tres formas:
//!
//! - **Galería web** (`ExportMode::Web`): una carpeta autocontenida con
//!   `index.html`, las miniaturas, los originales y un visor (lightbox) en
//!   JavaScript puro. Se puede copiar a un pendrive o subir a cualquier hosting
//!   estático y se abre sola.
//! - **Collage** (`ExportMode::Collage`): una sola imagen con las fotos
//!   compuestas en una grilla, para compartir de un vistazo.
//! - **Hoja de contacto** (`ExportMode::ContactSheet`): un único `.html`
//!   autocontenido (las miniaturas van embebidas como data URI) con una grilla
//!   de miniaturas y el nombre y los datos de cada foto, con estilos de
//!   impresión para «imprimir a PDF» desde el navegador.
//!
//! La **lógica de generación** —armar el HTML, calcular la grilla del collage y
//! componer la imagen— vive en funciones **puras** (`web_gallery`, `collage`,
//! `contact_sheet`), sin tocar el disco ni la base: reciben las entradas ya
//! resueltas y devuelven una cadena o una imagen. El **I/O** (resolver la
//! selección contra el índice, ubicar las miniaturas, copiar y escribir) vive
//! acá, en [`run_export`], que es lo único que depende de la base y del sistema
//! de archivos.
//!
//! Se **reúsa el indexador**: la miniatura de cada foto sale de la cache del
//! escaneo ([`thumbnail::thumbnail_path_for`]); sólo si falta se genera. No se
//! recalculan las miniaturas ya hechas.

pub mod collage;
pub mod contact_sheet;
pub mod web_gallery;

use crate::indexer::database::{Database, MediaItem};
use crate::indexer::thumbnail;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// El modo de exportación elegido en el frontend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ExportMode {
    Web,
    Collage,
    ContactSheet,
}

/// Lo que el frontend pide exportar: qué fotos (por ruta), en qué modo y a qué
/// carpeta, más opciones que sólo usan algunos modos.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportRequest {
    /// Las rutas de las fotos seleccionadas. Se resuelven contra el índice.
    pub paths: Vec<String>,
    pub mode: ExportMode,
    /// La carpeta de destino que eligió la persona (tiene que existir).
    pub destination: String,
    /// Título de la galería web o de la hoja de contacto. Vacío → uno por omisión.
    #[serde(default)]
    pub title: Option<String>,
    /// Columnas del collage o de la hoja de contacto. Vacío → se decide solo.
    #[serde(default)]
    pub columns: Option<u32>,
}

/// Una ruta que no se pudo exportar, con el motivo (no está en el índice, no se
/// pudo generar su miniatura, etc.). La exportación sigue con el resto.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportSkip {
    pub path: String,
    pub reason: String,
}

/// El resultado de una exportación: qué se produjo y qué quedó afuera.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportReport {
    /// El archivo o la carpeta que se generó, para abrirlo o mostrarlo.
    pub output_path: String,
    /// Cuántas fotos entraron de verdad a la salida.
    pub exported: usize,
    /// Las que se saltearon, con el motivo.
    pub skipped: Vec<ExportSkip>,
}

/// Una foto ya resuelta para exportar: su fila del índice y la miniatura que le
/// corresponde en disco (existente o recién generada).
pub struct Resolved {
    pub item: MediaItem,
    pub thumbnail: PathBuf,
}

impl Resolved {
    /// El nombre del archivo original (el último tramo de la ruta), o la ruta
    /// entera si no tuviera uno.
    pub fn file_name(&self) -> &str {
        Path::new(&self.item.original_path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&self.item.original_path)
    }

    pub fn is_video(&self) -> bool {
        self.item.media_type == "video"
    }
}

/// Resuelve una ruta a [`Resolved`]: la busca en el índice y ubica su miniatura.
/// Si la miniatura no está en cache se genera (una foto recién importada podría
/// no haber pasado por un escaneo todavía). Un error devuelve el motivo, que va
/// al reporte como salteada.
fn resolve_entry(db: &Database, path: &str, thumbnails_dir: &Path) -> Result<Resolved, String> {
    let item = db
        .get_by_path(path)
        .map_err(|e| format!("Error de base de datos: {e}"))?
        .ok_or_else(|| "No está en el índice".to_string())?;

    let cached = thumbnail::thumbnail_path_for(Path::new(path), thumbnails_dir);
    let thumbnail = if cached.exists() {
        cached
    } else if item.media_type == "video" {
        thumbnail::generate_video_thumbnail(Path::new(path))
            .map_err(|e| format!("No se pudo generar la miniatura: {e}"))?
    } else {
        thumbnail::generate_image_thumbnail(Path::new(path))
            .map(|fingerprint| fingerprint.thumbnail_path)
            .map_err(|e| format!("No se pudo generar la miniatura: {e}"))?
    };

    Ok(Resolved { item, thumbnail })
}

/// Exporta la selección. Resuelve cada ruta contra el índice (las que no están o
/// fallan se saltean con su motivo), valida el destino y despacha al modo
/// elegido. Devuelve el reporte con la salida y lo que quedó afuera.
///
/// Es el punto de I/O: toma la base y el sistema de archivos. La generación en
/// sí (HTML, grilla, composición) la hacen los submódulos con funciones puras,
/// para poder probarla sin disco.
pub fn run_export(db: &Database, request: &ExportRequest) -> Result<ExportReport, String> {
    let destination = Path::new(&request.destination);
    if !destination.is_dir() {
        return Err(format!(
            "La carpeta de destino no existe: {}",
            request.destination
        ));
    }

    let thumbnails_dir = thumbnail::get_thumbnails_dir()?;

    let mut resolved: Vec<Resolved> = Vec::new();
    let mut skipped: Vec<ExportSkip> = Vec::new();
    for path in &request.paths {
        match resolve_entry(db, path, &thumbnails_dir) {
            Ok(entry) => resolved.push(entry),
            Err(reason) => skipped.push(ExportSkip {
                path: path.clone(),
                reason,
            }),
        }
    }

    if resolved.is_empty() {
        return Err(
            "No hay nada para exportar: ninguna de las fotos está en el índice.".to_string(),
        );
    }

    let output_path = match request.mode {
        ExportMode::Web => web_gallery::write(destination, request.title.as_deref(), &resolved)?,
        ExportMode::Collage => collage::write(destination, request.columns, &resolved)?,
        ExportMode::ContactSheet => contact_sheet::write(
            destination,
            request.title.as_deref(),
            request.columns,
            &resolved,
        )?,
    };

    Ok(ExportReport {
        output_path: output_path.to_string_lossy().into_owned(),
        exported: resolved.len(),
        skipped,
    })
}

/// Escapa el texto para incrustarlo en el cuerpo de un HTML o en el valor de un
/// atributo entre comillas dobles. Cubre los cinco caracteres que pueden romper
/// el marcado o inyectar más (`& < > " '`), que es lo que hace falta para
/// nombres de archivo, títulos y etiquetas de la persona.
pub fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Un nombre de archivo seguro para una URL relativa: deja letras ASCII,
/// dígitos, punto, guion y guion bajo; cualquier otra cosa (espacios, acentos,
/// `/`, `?`, `#`…) pasa a `-`, y los `-` seguidos se colapsan. Así la galería
/// web referencia los archivos copiados sin tener que codificar la URL ni
/// arriesgar que un nombre raro rompa el `href`. Vacío → `archivo`.
pub fn safe_file_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut last_dash = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() || ch == '.' || ch == '_' || ch == '-' {
            out.push(ch);
            last_dash = false;
        } else if !last_dash {
            out.push('-');
            last_dash = true;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "archivo".to_string()
    } else {
        trimmed
    }
}

/// La extensión en minúsculas de una ruta, o `jpg` si no tuviera (para nombrar
/// la copia del original en la galería web).
pub fn extension_or_default(path: &str) -> String {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_lowercase())
        .filter(|e| !e.is_empty())
        .unwrap_or_else(|| "jpg".to_string())
}
