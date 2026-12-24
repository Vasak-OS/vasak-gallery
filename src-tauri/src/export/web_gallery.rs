//! La galería web autocontenida: una carpeta con `index.html`, las miniaturas,
//! los originales y un visor en JavaScript puro.
//!
//! [`render_index_html`] es **pura**: recibe el título y las entradas (ya con
//! las rutas relativas a los archivos copiados) y devuelve el HTML. [`write`]
//! hace el I/O: crea la carpeta, copia miniaturas y originales con nombres
//! seguros para URL y escribe el `index.html`.

use super::{escape_html, extension_or_default, safe_file_name, Resolved};
use std::path::{Path, PathBuf};

/// Una entrada de la galería, ya con las rutas **relativas** a los archivos que
/// la carpeta va a contener. Pura: no sabe de disco.
pub struct WebEntry {
    /// Ruta relativa de la miniatura, p. ej. `thumbs/0001.jpg`.
    pub thumb_src: String,
    /// Ruta relativa del original, p. ej. `originals/0001-foto.jpg`.
    pub full_href: String,
    /// El texto a mostrar bajo la miniatura (el nombre del archivo).
    pub caption: String,
    /// Si el original es un video (el visor usa `<video>` en vez de `<img>`).
    pub is_video: bool,
}

/// Arma el `index.html` de la galería a partir del título y las entradas. El
/// documento es autocontenido: los estilos y el visor (lightbox) van en línea,
/// sin ninguna dependencia externa, así la carpeta se abre sola desde el disco.
///
/// Cada miniatura es un `<a href>` al original: con JavaScript, el visor lo abre
/// en una capa encima; sin JavaScript, el enlace sigue abriendo el archivo. Las
/// fotos navegan con las flechas y se cierran con Escape o clic afuera.
pub fn render_index_html(title: &str, entries: &[WebEntry]) -> String {
    let safe_title = escape_html(title);
    let mut cells = String::new();
    for (index, entry) in entries.iter().enumerate() {
        let caption = escape_html(&entry.caption);
        cells.push_str(&format!(
            "      <a class=\"cell\" href=\"{href}\" data-index=\"{index}\" data-video=\"{video}\">\n\
             \x20       <img src=\"{thumb}\" alt=\"{caption}\" loading=\"lazy\">\n\
             \x20       <span class=\"cap\">{caption}</span>\n\
             \x20     </a>\n",
            href = escape_html(&entry.full_href),
            index = index,
            video = entry.is_video,
            thumb = escape_html(&entry.thumb_src),
            caption = caption,
        ));
    }

    format!(
        "<!doctype html>\n\
<html lang=\"es\">\n\
<head>\n\
  <meta charset=\"utf-8\">\n\
  <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
  <title>{title}</title>\n\
  <style>{css}</style>\n\
</head>\n\
<body>\n\
  <header><h1>{title}</h1><p class=\"count\">{count}</p></header>\n\
  <main class=\"grid\">\n{cells}  </main>\n\
  <div id=\"lightbox\" class=\"lightbox\" hidden>\n\
    <button class=\"lb-close\" type=\"button\" aria-label=\"Cerrar\">&times;</button>\n\
    <button class=\"lb-prev\" type=\"button\" aria-label=\"Anterior\">&#8249;</button>\n\
    <div class=\"lb-stage\"></div>\n\
    <button class=\"lb-next\" type=\"button\" aria-label=\"Siguiente\">&#8250;</button>\n\
  </div>\n\
  <script>{js}</script>\n\
</body>\n\
</html>\n",
        title = safe_title,
        count = entries.len(),
        cells = cells,
        css = GALLERY_CSS,
        js = GALLERY_JS,
    )
}

/// Los estilos de la galería. Neutros y sobrios a propósito: es una página
/// exportada que se abre fuera de VasakOS, no una pantalla de la aplicación, así
/// que no usa el esquema del sistema. Respeta el modo oscuro del navegador.
const GALLERY_CSS: &str = "\
*{box-sizing:border-box}\
body{margin:0;font-family:system-ui,-apple-system,Segoe UI,Roboto,sans-serif;background:#fafafa;color:#1a1a1a}\
@media(prefers-color-scheme:dark){body{background:#141414;color:#f0f0f0}.cap{color:#bbb}}\
header{padding:24px 24px 8px}h1{margin:0;font-size:1.5rem;font-weight:600}\
.count{margin:4px 0 0;color:#888;font-size:.85rem}\
.grid{display:grid;grid-template-columns:repeat(auto-fill,minmax(180px,1fr));gap:12px;padding:16px 24px 32px}\
.cell{display:block;text-decoration:none;color:inherit;border-radius:8px;overflow:hidden;background:#0001}\
.cell:focus-visible{outline:3px solid #4a90d9;outline-offset:2px}\
.cell img{display:block;width:100%;height:170px;object-fit:cover;background:#0002}\
.cap{display:block;padding:6px 8px;font-size:.78rem;color:#666;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}\
.lightbox{position:fixed;inset:0;background:#000d;display:flex;align-items:center;justify-content:center;z-index:10}\
.lightbox[hidden]{display:none}\
.lb-stage{max-width:92vw;max-height:88vh;display:flex;align-items:center;justify-content:center}\
.lb-stage img,.lb-stage video{max-width:92vw;max-height:88vh;object-fit:contain}\
.lightbox button{position:absolute;background:#fff2;color:#fff;border:0;font-size:2rem;line-height:1;cursor:pointer;border-radius:8px;padding:6px 14px}\
.lightbox button:hover{background:#fff4}\
.lb-close{top:16px;right:16px}.lb-prev{left:16px}.lb-next{right:16px}\
";

/// El visor: abre la foto en una capa, navega con flechas, cierra con Escape o
/// clic en el fondo. Sin dependencias; si está apagado el JavaScript, el `href`
/// de cada miniatura abre igual el original.
const GALLERY_JS: &str = "\
(function(){\
var cells=[].slice.call(document.querySelectorAll('.cell'));\
var lb=document.getElementById('lightbox');\
var stage=lb.querySelector('.lb-stage');\
var i=-1;\
function show(n){\
if(n<0||n>=cells.length)return;\
i=n;var c=cells[n];var src=c.getAttribute('href');var isVideo=c.getAttribute('data-video')==='true';\
stage.innerHTML='';\
var el=document.createElement(isVideo?'video':'img');\
el.src=src;if(isVideo){el.controls=true;el.autoplay=true;}else{el.alt=c.querySelector('.cap').textContent;}\
stage.appendChild(el);lb.hidden=false;}\
function close(){lb.hidden=true;stage.innerHTML='';}\
cells.forEach(function(c,n){c.addEventListener('click',function(e){e.preventDefault();show(n);});});\
lb.querySelector('.lb-close').addEventListener('click',close);\
lb.querySelector('.lb-prev').addEventListener('click',function(){show(i-1);});\
lb.querySelector('.lb-next').addEventListener('click',function(){show(i+1);});\
lb.addEventListener('click',function(e){if(e.target===lb)close();});\
document.addEventListener('keydown',function(e){\
if(lb.hidden)return;\
if(e.key==='Escape')close();else if(e.key==='ArrowLeft')show(i-1);else if(e.key==='ArrowRight')show(i+1);});\
})();\
";

/// El nombre de la subcarpeta de la galería dentro del destino, única por
/// instante para no pisar una exportación anterior: `galeria-web-AAAAMMDD-HHMMSS`.
pub fn gallery_dir_name(now: &str) -> String {
    format!("galeria-web-{now}")
}

/// Escribe la galería: crea la subcarpeta, copia miniaturas y originales con
/// nombres seguros para URL, arma el HTML con [`render_index_html`] y lo guarda.
/// Devuelve la ruta de la carpeta creada.
pub fn write(
    destination: &Path,
    title: Option<&str>,
    resolved: &[Resolved],
) -> Result<PathBuf, String> {
    let now = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let root = destination.join(gallery_dir_name(&now));
    let thumbs_dir = root.join("thumbs");
    let originals_dir = root.join("originals");
    std::fs::create_dir_all(&thumbs_dir)
        .map_err(|e| format!("No se pudo crear la carpeta de la galería: {e}"))?;
    std::fs::create_dir_all(&originals_dir)
        .map_err(|e| format!("No se pudo crear la carpeta de la galería: {e}"))?;

    let mut entries: Vec<WebEntry> = Vec::with_capacity(resolved.len());
    for (index, entry) in resolved.iter().enumerate() {
        // Prefijo numérico: garantiza nombres únicos aunque dos fotos se llamen
        // igual, y mantiene el orden de la selección.
        let stem = format!("{:04}", index + 1);
        let thumb_name = format!("{stem}.jpg");
        let original_ext = extension_or_default(&entry.item.original_path);
        let original_name = format!("{stem}-{}", safe_file_name(entry.file_name()));
        // `safe_file_name` ya deja la extensión si venía; si no, se agrega una.
        let original_name = if Path::new(&original_name)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case(&original_ext))
            .unwrap_or(false)
        {
            original_name
        } else {
            format!("{original_name}.{original_ext}")
        };

        std::fs::copy(&entry.thumbnail, thumbs_dir.join(&thumb_name))
            .map_err(|e| format!("No se pudo copiar la miniatura: {e}"))?;
        std::fs::copy(
            &entry.item.original_path,
            originals_dir.join(&original_name),
        )
        .map_err(|e| format!("No se pudo copiar el original: {e}"))?;

        entries.push(WebEntry {
            thumb_src: format!("thumbs/{thumb_name}"),
            full_href: format!("originals/{original_name}"),
            caption: entry.file_name().to_string(),
            is_video: entry.is_video(),
        });
    }

    let title = title
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .unwrap_or("Galería");
    let html = render_index_html(title, &entries);
    std::fs::write(root.join("index.html"), html)
        .map_err(|e| format!("No se pudo escribir index.html: {e}"))?;

    Ok(root)
}
