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
        // Una foto editada se re-encodea a JPEG (formato que escribe cualquier
        // origen, HEIF/RAW incluidos); una sin editar conserva su extensión y se
        // copia tal cual. Los videos no se editan.
        let edit = entry.has_edits() && !entry.is_video();
        let original_ext = if edit {
            "jpg".to_string()
        } else {
            extension_or_default(&entry.item.original_path)
        };
        let original_name = format!("{stem}-{}", safe_file_name(entry.file_name()));
        // `safe_file_name` ya deja la extensión si venía; si no, se agrega una.
        let original_name = if Path::new(&original_name)
            .extension()
            .and_then(std::ffi::OsStr::to_str)
            .map(|e| e.eq_ignore_ascii_case(&original_ext))
            .unwrap_or(false)
        {
            original_name
        } else {
            format!("{original_name}.{original_ext}")
        };

        if edit {
            // El original se decodifica con su orientación EXIF aplicada y se le
            // aplican las ediciones **una sola vez**: de esa imagen editada salen
            // tanto el original como la miniatura, así ambas comparten el mismo
            // recorte y la misma orientación. La miniatura cacheada está en la
            // orientación del sensor (no se la orienta al generarla), así que
            // editarla por separado la desincronizaría con el original para una foto
            // con `Orientation≠1`. Al re-rasterizar se pierde la metadata EXIF, por
            // eso hay que orientar acá (antes, al copiarse sin editar, el visor la
            // orientaba por la metadata). El archivo de origen nunca se toca: la
            // edición es no destructiva.
            let original = crate::indexer::thumbnail::decode_image_oriented(Path::new(
                &entry.item.original_path,
            ))?;
            let edited = entry.apply_edits(original);
            edited
                .save(originals_dir.join(&original_name))
                .map_err(|e| format!("No se pudo guardar el original editado: {e}"))?;
            // La miniatura (siempre JPEG) es la misma imagen editada reducida al
            // tamaño de miniatura de la galería.
            let size = crate::indexer::thumbnail::THUMBNAIL_SIZE;
            edited
                .thumbnail(size, size)
                .save(thumbs_dir.join(&thumb_name))
                .map_err(|e| format!("No se pudo guardar la miniatura editada: {e}"))?;
        } else {
            std::fs::copy(&entry.thumbnail, thumbs_dir.join(&thumb_name))
                .map_err(|e| format!("No se pudo copiar la miniatura: {e}"))?;
            std::fs::copy(
                &entry.item.original_path,
                originals_dir.join(&original_name),
            )
            .map_err(|e| format!("No se pudo copiar el original: {e}"))?;
        }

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

#[cfg(test)]
mod tests {
    use super::super::test_support::*;
    use super::*;

    fn entrada(thumb: &str, full: &str, caption: &str, is_video: bool) -> WebEntry {
        WebEntry {
            thumb_src: thumb.to_string(),
            full_href: full.to_string(),
            caption: caption.to_string(),
            is_video,
        }
    }

    #[test]
    fn el_nombre_de_la_carpeta_lleva_el_instante() {
        assert_eq!(
            gallery_dir_name("20240501-123000"),
            "galeria-web-20240501-123000"
        );
    }

    #[test]
    fn el_html_escapa_el_titulo_y_nunca_lo_deja_crudo() {
        let html = render_index_html(r#"<script>alert("x")</script> & 'co'"#, &[]);
        assert!(
            html.contains("&lt;script&gt;alert(&quot;x&quot;)&lt;/script&gt; &amp; &#39;co&#39;")
        );
        assert!(!html.contains("<script>alert"));
        // El título aparece en <title> y en el <h1>.
        assert_eq!(html.matches("&lt;script&gt;alert").count(), 2);
    }

    #[test]
    fn el_html_escapa_las_captions_y_los_atributos() {
        let entries = [entrada(
            "thumbs/0001.jpg",
            "originals/0001-x.jpg",
            r#"a"><img src=x onerror=1> & b"#,
            false,
        )];
        let html = render_index_html("t", &entries);
        assert!(html.contains("a&quot;&gt;&lt;img src=x onerror=1&gt; &amp; b"));
        assert!(!html.contains("onerror=1>"));
        assert!(!html.contains(r#"alt="a">"#));
    }

    #[test]
    fn el_html_escapa_tambien_las_rutas_de_las_entradas() {
        let entries = [entrada(r#"t"x.jpg"#, r#"o"y.jpg"#, "c", false)];
        let html = render_index_html("t", &entries);
        assert!(html.contains(r#"src="t&quot;x.jpg""#));
        assert!(html.contains(r#"href="o&quot;y.jpg""#));
    }

    #[test]
    fn cada_entrada_produce_un_enlace_al_original_con_su_miniatura() {
        let entries = [
            entrada("thumbs/0001.jpg", "originals/0001-a.jpg", "a.jpg", false),
            entrada("thumbs/0002.jpg", "originals/0002-b.mp4", "b.mp4", true),
        ];
        let html = render_index_html("Mi galería", &entries);

        assert!(html.contains(r#"href="originals/0001-a.jpg""#));
        assert!(html.contains(r#"<img src="thumbs/0001.jpg""#));
        assert!(html.contains(r#"href="originals/0002-b.mp4""#));
        assert!(html.contains(r#"<img src="thumbs/0002.jpg""#));
        assert_eq!(html.matches(r#"class="cell""#).count(), 2);
        assert!(html.contains(r#"data-index="0""#));
        assert!(html.contains(r#"data-index="1""#));
    }

    #[test]
    fn data_video_refleja_si_la_entrada_es_video() {
        let entries = [
            entrada("t1", "o1", "foto", false),
            entrada("t2", "o2", "clip", true),
        ];
        let html = render_index_html("t", &entries);
        let foto = html.split("data-index=\"0\"").nth(1).unwrap();
        let clip = html.split("data-index=\"1\"").nth(1).unwrap();
        assert!(foto.starts_with(r#" data-video="false""#));
        assert!(clip.starts_with(r#" data-video="true""#));
    }

    #[test]
    fn el_html_informa_la_cantidad_de_entradas() {
        let tres: Vec<WebEntry> = (0..3)
            .map(|i| entrada(&format!("t{i}"), &format!("o{i}"), "c", false))
            .collect();
        assert!(render_index_html("t", &tres).contains(r#"<p class="count">3</p>"#));
        assert!(render_index_html("t", &[]).contains(r#"<p class="count">0</p>"#));
    }

    #[test]
    fn el_html_es_autocontenido() {
        let html = render_index_html("t", &[entrada("t", "o", "c", false)]);
        assert!(html.starts_with("<!doctype html>"));
        assert!(html.contains("<style>") && html.contains("<script>"));
        assert!(!html.contains("http://") && !html.contains("https://"));
        assert!(!html.contains("<script src"));
        assert!(!html.contains("<link "));
    }

    #[test]
    fn write_crea_la_galeria_con_miniaturas_originales_e_index() {
        let fotos = Temp::new("web-fotos");
        let destino = Temp::new("web-destino");

        let orig_a = guardar_solida(fotos.path(), "Mi Foto (1).PNG", 30, 20, [200, 0, 0]);
        let orig_b = guardar_solida(fotos.path(), "mi foto (1).png", 20, 30, [0, 0, 200]);
        let thumb_a = guardar_solida(fotos.path(), "ta.jpg", 10, 10, [200, 0, 0]);
        let thumb_b = guardar_solida(fotos.path(), "tb.jpg", 10, 10, [0, 0, 200]);

        let resueltas = vec![
            resuelta(&orig_a, &thumb_a, "2024-05-01 10:00:00", None),
            resuelta(&orig_b, &thumb_b, "2024-05-02 10:00:00", None),
        ];
        let raiz = write(destino.path(), Some("  Verano <2024>  "), &resueltas).unwrap();

        assert_eq!(raiz.parent().unwrap(), destino.path());
        assert!(raiz
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("galeria-web-"));

        // Miniaturas y originales copiados con nombres seguros y únicos, aunque
        // los dos originales se llamen casi igual.
        assert!(raiz.join("thumbs/0001.jpg").is_file());
        assert!(raiz.join("thumbs/0002.jpg").is_file());
        assert!(raiz.join("originals/0001-Mi-Foto-1-.PNG").is_file());
        assert!(raiz.join("originals/0002-mi-foto-1-.png").is_file());
        assert_eq!(
            std::fs::read(raiz.join("originals/0001-Mi-Foto-1-.PNG")).unwrap(),
            std::fs::read(&orig_a).unwrap()
        );

        let html = std::fs::read_to_string(raiz.join("index.html")).unwrap();
        assert!(html.contains(r#"href="originals/0001-Mi-Foto-1-.PNG""#));
        assert!(html.contains(r#"href="originals/0002-mi-foto-1-.png""#));
        assert!(html.contains(r#"<img src="thumbs/0001.jpg""#));
        assert!(html.contains(r#"<img src="thumbs/0002.jpg""#));
        // El título se recorta y se escapa; la caption es el nombre original.
        assert!(html.contains("<title>Verano &lt;2024&gt;</title>"));
        assert!(html.contains("Mi Foto (1).PNG"));
    }

    #[test]
    fn write_sin_titulo_usa_el_de_omision() {
        let fotos = Temp::new("web-sin-titulo-fotos");
        let destino = Temp::new("web-sin-titulo-destino");
        let orig = guardar_solida(fotos.path(), "a.png", 8, 8, [1, 2, 3]);
        let thumb = guardar_solida(fotos.path(), "t.jpg", 4, 4, [1, 2, 3]);
        let resueltas = vec![resuelta(&orig, &thumb, "2024-05-01", None)];

        for titulo in [None, Some("   ")] {
            let raiz = write(destino.path(), titulo, &resueltas).unwrap();
            let html = std::fs::read_to_string(raiz.join("index.html")).unwrap();
            assert!(html.contains("<title>Galería</title>"));
            std::fs::remove_dir_all(raiz).unwrap();
        }
    }

    #[test]
    fn write_agrega_la_extension_cuando_el_original_no_la_tiene() {
        let fotos = Temp::new("web-sin-ext-fotos");
        let destino = Temp::new("web-sin-ext-destino");
        let orig = fotos.path().join("sinextension");
        std::fs::write(&orig, b"bytes").unwrap();
        let thumb = guardar_solida(fotos.path(), "t.jpg", 4, 4, [1, 2, 3]);
        let resueltas = vec![resuelta(&orig, &thumb, "2024-05-01", None)];

        let raiz = write(destino.path(), None, &resueltas).unwrap();
        assert!(raiz.join("originals/0001-sinextension.jpg").is_file());
    }

    #[test]
    fn write_marca_los_videos_en_el_html() {
        let fotos = Temp::new("web-video-fotos");
        let destino = Temp::new("web-video-destino");
        let orig = fotos.path().join("clip.mp4");
        std::fs::write(&orig, b"no-es-un-video-de-verdad").unwrap();
        let thumb = guardar_solida(fotos.path(), "t.jpg", 4, 4, [1, 2, 3]);
        let mut r = resuelta(&orig, &thumb, "2024-05-01", None);
        r.item.media_type = "video".to_string();

        let raiz = write(destino.path(), None, &[r]).unwrap();
        let html = std::fs::read_to_string(raiz.join("index.html")).unwrap();
        assert!(html.contains(r#"data-video="true""#));
    }

    #[test]
    fn write_falla_con_mensaje_si_falta_el_original() {
        let fotos = Temp::new("web-falta-fotos");
        let destino = Temp::new("web-falta-destino");
        let thumb = guardar_solida(fotos.path(), "t.jpg", 4, 4, [1, 2, 3]);
        let resueltas = vec![resuelta(
            &fotos.path().join("borrada.png"),
            &thumb,
            "2024-05-01",
            None,
        )];
        let err = write(destino.path(), None, &resueltas).unwrap_err();
        assert!(err.contains("original"), "mensaje inesperado: {err}");
    }

    #[test]
    fn la_galeria_web_orienta_igual_la_miniatura_y_el_original_editados() {
        use crate::indexer::edits::CropRect;
        let fotos = Temp::new("web-orient-fotos");
        let destino = Temp::new("web-orient-destino");

        // Original JPEG de 40×20 en el sensor con Orientation=6: al orientarlo es
        // un retrato de 20×40.
        let jpg = fotos.path().join("sensor.jpg");
        solida(40, 20, [10, 120, 200]).save(&jpg).unwrap();
        std::fs::write(&jpg, jpeg_con_orientacion(&std::fs::read(&jpg).unwrap(), 6)).unwrap();
        // Miniatura cacheada: en la orientación del sensor (apaisada), sin EXIF.
        let thumb = guardar_solida(fotos.path(), "t.jpg", 40, 20, [10, 120, 200]);

        let mut r = resuelta(&jpg, &thumb, "2024-05-01", None);
        r.edits.crop = Some(CropRect {
            left: 0.0,
            top: 0.0,
            right: 1.0,
            bottom: 0.75,
        });
        assert!(r.has_edits());

        let raiz = write(destino.path(), None, &[r]).unwrap();
        let original = std::fs::read_dir(raiz.join("originals"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let original = image::open(original).unwrap();
        let miniatura = image::open(raiz.join("thumbs/0001.jpg")).unwrap();

        // Los dos salen en retrato: la miniatura no se recorta en otra orientación.
        assert!(original.height() > original.width(), "original no retrato");
        assert!(
            miniatura.height() > miniatura.width(),
            "miniatura apaisada: {}x{}",
            miniatura.width(),
            miniatura.height()
        );
        // Y con la misma relación de aspecto (20×30 → 2:3), salvo redondeo.
        let a = original.width() as f32 / original.height() as f32;
        let b = miniatura.width() as f32 / miniatura.height() as f32;
        assert!((a - b).abs() < 0.05, "aspectos distintos: {a} vs {b}");
    }
}
