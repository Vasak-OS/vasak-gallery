//! La hoja de contacto: un único `.html` autocontenido con una grilla de
//! miniaturas y, bajo cada una, el nombre y los datos de la foto. Las miniaturas
//! van **embebidas** como data URI, así el archivo es uno solo y se puede
//! compartir o imprimir tal cual. Trae estilos de impresión (`@media print`)
//! para «imprimir a PDF» desde el navegador, que es el camino a PDF de esta
//! primera versión (el PDF embebido es un follow-up).
//!
//! [`render_html`] es **pura**: recibe el título, las columnas y las entradas
//! (con la fuente de la imagen ya resuelta, sea data URI o ruta) y devuelve el
//! HTML. [`write`] hace el I/O: lee cada miniatura, la codifica en base64 y arma
//! el documento.

use super::{escape_html, Resolved};
use base64::Engine;
use std::path::{Path, PathBuf};

/// Una celda de la hoja: la imagen (como `src` ya resuelto), el nombre y las
/// líneas de datos a mostrar debajo.
pub struct SheetEntry {
    pub img_src: String,
    pub name: String,
    pub meta: Vec<String>,
}

/// Columnas por omisión de la hoja de contacto cuando no se piden.
const DEFAULT_COLUMNS: u32 = 4;

/// Acota las columnas pedidas a un rango razonable para una hoja impresa.
pub fn resolve_columns(columns: Option<u32>) -> u32 {
    columns
        .filter(|&c| c > 0)
        .unwrap_or(DEFAULT_COLUMNS)
        .clamp(1, 10)
}

/// Arma la hoja de contacto. El documento es autocontenido (estilos en línea, y
/// las imágenes embebidas por quien llama en `img_src`). La grilla usa el número
/// de columnas dado y agrega bajo cada miniatura el nombre y los datos.
pub fn render_html(title: &str, columns: u32, entries: &[SheetEntry]) -> String {
    let columns = columns.max(1);
    let safe_title = escape_html(title);

    let mut cells = String::new();
    for entry in entries {
        let mut meta_html = String::new();
        for line in &entry.meta {
            meta_html.push_str(&format!(
                "        <span class=\"meta\">{}</span>\n",
                escape_html(line)
            ));
        }
        cells.push_str(&format!(
            "      <figure class=\"cell\">\n\
             \x20       <img src=\"{src}\" alt=\"{name}\">\n\
             \x20       <figcaption>\n\
             \x20         <span class=\"name\">{name}</span>\n{meta}        </figcaption>\n\
             \x20     </figure>\n",
            src = escape_html(&entry.img_src),
            name = escape_html(&entry.name),
            meta = meta_html,
        ));
    }

    format!(
        "<!doctype html>\n\
<html lang=\"es\">\n\
<head>\n\
  <meta charset=\"utf-8\">\n\
  <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
  <title>{title}</title>\n\
  <style>{css}\n  .grid{{grid-template-columns:repeat({cols},1fr)}}</style>\n\
</head>\n\
<body>\n\
  <header><h1>{title}</h1><p class=\"count\">{count}</p></header>\n\
  <main class=\"grid\">\n{cells}  </main>\n\
</body>\n\
</html>\n",
        title = safe_title,
        css = SHEET_CSS,
        cols = columns,
        count = entries.len(),
        cells = cells,
    )
}

/// Estilos de la hoja: sobrios y pensados para imprimir. En pantalla es una
/// grilla; al imprimir se quita el fondo y se evita cortar una celda entre dos
/// páginas. Neutro a propósito (página exportada, no pantalla de la aplicación).
const SHEET_CSS: &str = "\
*{box-sizing:border-box}\
body{margin:0;font-family:system-ui,-apple-system,Segoe UI,Roboto,sans-serif;background:#fff;color:#1a1a1a}\
header{padding:20px 20px 4px}h1{margin:0;font-size:1.3rem;font-weight:600}\
.count{margin:2px 0 0;color:#888;font-size:.8rem}\
.grid{display:grid;gap:12px;padding:16px 20px 28px}\
.cell{margin:0;display:flex;flex-direction:column;gap:4px;break-inside:avoid}\
.cell img{width:100%;height:150px;object-fit:contain;background:#f0f0f0;border:1px solid #ddd;border-radius:4px}\
figcaption{display:flex;flex-direction:column;line-height:1.3}\
.name{font-size:.78rem;font-weight:600;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}\
.meta{font-size:.72rem;color:#666}\
@media print{body{background:#fff}.cell img{border-color:#ccc}}\
";

/// La fecha corta (`YYYY-MM-DD`) de una marca de tiempo del índice, que suele
/// venir como `YYYY-MM-DD HH:MM:SS`. Si no empieza por una fecha reconocible, se
/// devuelve tal cual (recortada), para no inventar nada.
pub fn short_date(created_at: &str) -> String {
    let trimmed = created_at.trim();
    if trimmed.len() >= 10 {
        let head = &trimmed[..10];
        let looks_like_date = head.as_bytes()[4] == b'-' && head.as_bytes()[7] == b'-';
        if looks_like_date {
            return head.to_string();
        }
    }
    trimmed.to_string()
}

/// Las líneas de datos de una foto para la hoja: la fecha y, si tiene, el
/// puntaje en estrellas. Pura, para probar la composición de los datos.
pub fn meta_lines(created_at: &str, rating: Option<u8>) -> Vec<String> {
    let mut lines = Vec::new();
    let date = short_date(created_at);
    if !date.is_empty() {
        lines.push(date);
    }
    if let Some(stars) = rating.filter(|&r| r > 0) {
        let stars = stars.min(5) as usize;
        lines.push("★".repeat(stars));
    }
    lines
}

/// El nombre del archivo de la hoja dentro del destino, único por instante.
pub fn sheet_file_name(now: &str) -> String {
    format!("hoja-de-contacto-{now}.html")
}

/// Escribe la hoja: lee la miniatura de cada foto, la embebe como data URI,
/// arma los datos y guarda el `.html`. Devuelve la ruta del archivo.
pub fn write(
    destination: &Path,
    title: Option<&str>,
    columns: Option<u32>,
    resolved: &[Resolved],
) -> Result<PathBuf, String> {
    let mut entries: Vec<SheetEntry> = Vec::with_capacity(resolved.len());
    for entry in resolved {
        let bytes = std::fs::read(&entry.thumbnail)
            .map_err(|e| format!("No se pudo leer la miniatura: {e}"))?;
        let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
        entries.push(SheetEntry {
            img_src: format!("data:image/jpeg;base64,{encoded}"),
            name: entry.file_name().to_string(),
            meta: meta_lines(&entry.item.created_at, entry.item.rating),
        });
    }

    let title = title
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .unwrap_or("Hoja de contacto");
    let html = render_html(title, resolve_columns(columns), &entries);

    let now = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let output = destination.join(sheet_file_name(&now));
    std::fs::write(&output, html)
        .map_err(|e| format!("No se pudo escribir la hoja de contacto: {e}"))?;
    Ok(output)
}
