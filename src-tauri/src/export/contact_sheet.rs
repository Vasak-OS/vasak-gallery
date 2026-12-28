//! La hoja de contacto: un único `.html` autocontenido con una grilla de
//! miniaturas y, bajo cada una, el nombre y los datos de la foto. Las miniaturas
//! van **embebidas** como data URI, así el archivo es uno solo y se puede
//! compartir o imprimir tal cual. Trae estilos de impresión (`@media print`)
//! para «imprimir a PDF» desde el navegador, que es el camino a PDF de esta
//! primera versión (el PDF embebido es un follow-up).
//!
//! [`render_html`] es **pura**: recibe el título, las columnas y las entradas
//! (con la fuente de la imagen ya resuelta, sea data URI o ruta) y devuelve el
//! HTML. [`write`] hace el I/O: arma la imagen de cada foto (el original orientado
//! y editado, reducido a miniatura), la codifica en base64 y arma el documento.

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
    // `get(..10)` en vez de `&trimmed[..10]`: el segundo corta por byte y entra
    // en pánico si el byte 10 cae dentro de un carácter multibyte (un
    // `created_at` no ASCII), y un pánico acá rompería toda la exportación. Con
    // los primeros 10 bytes ya aislados, indexar `as_bytes()` en 4 y 7 es seguro.
    if let Some(head) = trimmed.get(..10) {
        let bytes = head.as_bytes();
        if bytes[4] == b'-' && bytes[7] == b'-' {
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

/// Escribe la hoja: arma la imagen embebida de cada foto como data URI, junta los
/// datos y guarda el `.html`. Devuelve la ruta del archivo.
///
/// Para una foto (no video) la imagen sale del **original decodificado con su
/// orientación EXIF** y con las ediciones aplicadas, reducido al tamaño de
/// miniatura: así la hoja usa la región y la orientación correctas, iguales a las
/// del visor, en vez de la miniatura cacheada (200 px, en la orientación del
/// sensor). Un video no se edita y no lo decodifica `image`, así que se embebe su
/// miniatura (póster) cacheada tal cual.
pub fn write(
    destination: &Path,
    title: Option<&str>,
    columns: Option<u32>,
    resolved: &[Resolved],
) -> Result<PathBuf, String> {
    let mut entries: Vec<SheetEntry> = Vec::with_capacity(resolved.len());
    for entry in resolved {
        let bytes = if entry.is_video() {
            std::fs::read(&entry.thumbnail)
                .map_err(|e| format!("No se pudo leer la miniatura: {e}"))?
        } else {
            let original = crate::indexer::thumbnail::decode_image_oriented(Path::new(
                &entry.item.original_path,
            ))?;
            // La misma imagen orientada y editada, reducida al tamaño de miniatura
            // para no inflar el `.html` con un original a resolución completa.
            let size = crate::indexer::thumbnail::THUMBNAIL_SIZE;
            let small = entry.apply_edits(original).thumbnail(size, size).to_rgb8();
            let mut buf: Vec<u8> = Vec::new();
            image::DynamicImage::ImageRgb8(small)
                .write_to(
                    &mut std::io::Cursor::new(&mut buf),
                    image::ImageFormat::Jpeg,
                )
                .map_err(|e| format!("No se pudo encodear la miniatura: {e}"))?;
            buf
        };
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

#[cfg(test)]
mod tests {
    use super::super::test_support::*;
    use super::*;

    fn celda(src: &str, name: &str, meta: &[&str]) -> SheetEntry {
        SheetEntry {
            img_src: src.to_string(),
            name: name.to_string(),
            meta: meta.iter().map(|m| m.to_string()).collect(),
        }
    }

    // --- resolve_columns ---

    #[test]
    fn sin_columnas_la_hoja_usa_cuatro() {
        assert_eq!(resolve_columns(None), 4);
    }

    #[test]
    fn cero_columnas_se_ignora_y_usa_cuatro() {
        assert_eq!(resolve_columns(Some(0)), 4);
    }

    #[test]
    fn las_columnas_pedidas_se_acotan_de_uno_a_diez() {
        assert_eq!(resolve_columns(Some(1)), 1);
        assert_eq!(resolve_columns(Some(6)), 6);
        assert_eq!(resolve_columns(Some(10)), 10);
        assert_eq!(resolve_columns(Some(11)), 10);
        assert_eq!(resolve_columns(Some(999)), 10);
    }

    // --- short_date ---

    #[test]
    fn short_date_recorta_la_hora() {
        assert_eq!(short_date("2024-05-01 12:30:00"), "2024-05-01");
        assert_eq!(short_date("2024-05-01T12:30:00Z"), "2024-05-01");
        assert_eq!(short_date("2024-05-01"), "2024-05-01");
    }

    #[test]
    fn short_date_con_algo_que_no_parece_fecha_lo_devuelve_recortado() {
        assert_eq!(short_date("  ayer a la tarde  "), "ayer a la tarde");
        assert_eq!(short_date("corto"), "corto");
        assert_eq!(short_date(""), "");
        assert_eq!(short_date("   "), "");
    }

    #[test]
    fn short_date_con_texto_no_ascii_no_entra_en_panico() {
        // El byte 10 cae dentro de una "é" (bytes 9..11): cortar por byte paniquea.
        assert_eq!(short_date("aééééééééé"), "aééééééééé");
        assert_eq!(short_date("  ñandú ñandú ñandú  "), "ñandú ñandú ñandú");
    }

    #[test]
    fn short_date_con_fecha_real_y_sufijo_multibyte_recorta_la_fecha() {
        assert_eq!(short_date("2024-05-01 ñandú"), "2024-05-01");
        assert_eq!(short_date("2024-05-01é"), "2024-05-01");
    }

    // --- meta_lines ---

    #[test]
    fn meta_lines_incluye_la_fecha() {
        assert_eq!(meta_lines("2024-05-01 12:30:00", None), vec!["2024-05-01"]);
    }

    #[test]
    fn meta_lines_agrega_estrellas_con_puntaje() {
        assert_eq!(
            meta_lines("2024-05-01 12:30:00", Some(3)),
            vec!["2024-05-01".to_string(), "★★★".to_string()]
        );
    }

    #[test]
    fn meta_lines_sin_puntaje_o_con_cero_no_agrega_estrellas() {
        assert_eq!(meta_lines("2024-05-01", None).len(), 1);
        assert_eq!(meta_lines("2024-05-01", Some(0)).len(), 1);
    }

    #[test]
    fn meta_lines_acota_las_estrellas_a_cinco() {
        let lines = meta_lines("2024-05-01", Some(9));
        assert_eq!(lines[1], "★★★★★");
    }

    #[test]
    fn meta_lines_con_fecha_no_ascii_no_entra_en_panico() {
        assert_eq!(
            meta_lines("aééééééééé", Some(2)),
            vec!["aééééééééé".to_string(), "★★".to_string()]
        );
    }

    #[test]
    fn meta_lines_con_fecha_vacia_omite_la_linea_de_fecha() {
        assert_eq!(meta_lines("", Some(2)), vec!["★★".to_string()]);
        assert!(meta_lines("", None).is_empty());
    }

    // --- render_html ---

    #[test]
    fn el_html_de_la_hoja_escapa_titulo_nombre_y_datos() {
        let entries = [celda(
            "data:x",
            r#"<b>"foto"</b> & co"#,
            &["<i>2024</i>", "a&b"],
        )];
        let html = render_html(r#"<h1>Título "raro" & 'más'</h1>"#, 3, &entries);

        assert!(html.contains("&lt;h1&gt;Título &quot;raro&quot; &amp; &#39;más&#39;&lt;/h1&gt;"));
        assert!(html.contains("&lt;b&gt;&quot;foto&quot;&lt;/b&gt; &amp; co"));
        assert!(html.contains("&lt;i&gt;2024&lt;/i&gt;"));
        assert!(html.contains("a&amp;b"));
        assert!(!html.contains("<b>"));
        assert!(!html.contains("<i>2024"));
        assert!(!html.contains("<h1>Título"));
    }

    #[test]
    fn el_html_de_la_hoja_refleja_las_columnas() {
        let html = render_html("t", 6, &[]);
        assert!(html.contains("grid-template-columns:repeat(6,1fr)"));
    }

    #[test]
    fn el_html_de_la_hoja_nunca_pide_menos_de_una_columna() {
        let html = render_html("t", 0, &[]);
        assert!(html.contains("grid-template-columns:repeat(1,1fr)"));
    }

    #[test]
    fn el_html_de_la_hoja_tiene_una_imagen_por_entrada_y_sus_datos() {
        let entries = [
            celda(
                "data:image/jpeg;base64,AAAA",
                "uno.jpg",
                &["2024-05-01", "★★"],
            ),
            celda("data:image/jpeg;base64,BBBB", "dos.jpg", &["2024-05-02"]),
        ];
        let html = render_html("Hoja", 2, &entries);

        assert_eq!(html.matches("<img src=").count(), 2);
        assert_eq!(html.matches("<figure").count(), 2);
        assert!(html.contains(r#"<img src="data:image/jpeg;base64,AAAA" alt="uno.jpg">"#));
        assert!(html.contains(r#"<img src="data:image/jpeg;base64,BBBB" alt="dos.jpg">"#));
        assert!(html.contains(r#"<span class="name">uno.jpg</span>"#));
        assert_eq!(html.matches(r#"class="meta""#).count(), 3);
        assert!(html.contains(r#"<span class="meta">★★</span>"#));
        assert!(html.contains(r#"<p class="count">2</p>"#));
    }

    #[test]
    fn el_html_de_la_hoja_es_autocontenido_y_trae_estilos_de_impresion() {
        let html = render_html("t", 4, &[celda("data:x", "n", &[])]);
        assert!(html.starts_with("<!doctype html>"));
        assert!(html.contains("@media print"));
        assert!(!html.contains("<script"));
        assert!(!html.contains("<link "));
    }

    // --- nombres y write ---

    #[test]
    fn el_archivo_de_la_hoja_lleva_el_instante() {
        assert_eq!(
            sheet_file_name("20240501-123000"),
            "hoja-de-contacto-20240501-123000.html"
        );
    }

    /// Extrae y decodifica el primer data URI JPEG de un HTML de la hoja.
    fn primera_imagen_embebida(html: &str) -> image::RgbImage {
        let prefijo = "data:image/jpeg;base64,";
        let ini = html.find(prefijo).expect("falta el data URI") + prefijo.len();
        let fin = ini + html[ini..].find('"').expect("data URI sin cerrar");
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(&html[ini..fin])
            .expect("base64 inválido");
        image::load_from_memory(&bytes).unwrap().to_rgb8()
    }

    #[test]
    fn write_embebe_las_fotos_como_data_uri_y_arma_los_datos() {
        let fotos = Temp::new("hoja-fotos");
        let destino = Temp::new("hoja-destino");
        let orig = guardar_solida(fotos.path(), "Mi <foto>.jpg", 30, 20, [10, 20, 30]);
        // La miniatura ya no se lee para una foto: sale del original.
        let thumb = Path::new("/no/existe/t.jpg");

        let resueltas = vec![resuelta(&orig, thumb, "2024-05-01 12:30:00", Some(4))];
        let salida = write(destino.path(), Some(" Viaje "), Some(3), &resueltas).unwrap();

        assert_eq!(salida.parent().unwrap(), destino.path());
        assert_eq!(salida.extension().unwrap(), "html");
        let html = std::fs::read_to_string(&salida).unwrap();

        let embebida = primera_imagen_embebida(&html);
        // Apaisada 3:2 reducida al tamaño de miniatura.
        assert!(embebida.width() > embebida.height());
        assert_eq!(
            embebida.width().max(embebida.height()),
            crate::indexer::thumbnail::THUMBNAIL_SIZE
        );
        assert!(html.contains("<title>Viaje</title>"));
        assert!(html.contains("grid-template-columns:repeat(3,1fr)"));
        assert!(html.contains("Mi &lt;foto&gt;.jpg"));
        assert!(!html.contains("Mi <foto>"));
        assert!(html.contains("2024-05-01"));
        assert!(!html.contains("12:30:00"));
        assert!(html.contains("★★★★"));
    }

    #[test]
    fn write_sin_titulo_ni_columnas_usa_los_valores_de_omision() {
        let fotos = Temp::new("hoja-omision-fotos");
        let destino = Temp::new("hoja-omision-destino");
        let orig = guardar_solida(fotos.path(), "a.jpg", 8, 8, [1, 1, 1]);
        let thumb = Path::new("/no/existe/t.jpg");
        let resueltas = vec![resuelta(&orig, thumb, "2024-05-01", None)];

        let salida = write(destino.path(), Some("  "), None, &resueltas).unwrap();
        let html = std::fs::read_to_string(salida).unwrap();
        assert!(html.contains("<title>Hoja de contacto</title>"));
        assert!(html.contains("grid-template-columns:repeat(4,1fr)"));
    }

    #[test]
    fn write_falla_con_mensaje_si_no_se_puede_leer_el_original() {
        let destino = Temp::new("hoja-falla");
        let r = resuelta(
            Path::new("/no/existe/original.jpg"),
            Path::new("/no/importa/t.jpg"),
            "2024-05-01",
            None,
        );
        let err = write(destino.path(), None, None, &[r]).unwrap_err();
        assert!(
            err.contains("/no/existe/original.jpg"),
            "mensaje inesperado: {err}"
        );
    }

    #[test]
    fn write_de_un_video_sin_miniatura_falla_con_mensaje() {
        let destino = Temp::new("hoja-video-falla");
        let mut r = resuelta(
            Path::new("/no/importa/clip.mp4"),
            Path::new("/no/existe/poster.jpg"),
            "2024-05-01",
            None,
        );
        r.item.media_type = "video".to_string();
        let err = write(destino.path(), None, None, &[r]).unwrap_err();
        assert!(err.contains("miniatura"), "mensaje inesperado: {err}");
    }

    #[test]
    fn write_de_un_video_embebe_su_miniatura_cacheada_tal_cual() {
        let fotos = Temp::new("hoja-video-fotos");
        let destino = Temp::new("hoja-video-destino");
        let poster = guardar_solida(fotos.path(), "poster.jpg", 8, 8, [10, 20, 30]);
        let esperado =
            base64::engine::general_purpose::STANDARD.encode(std::fs::read(&poster).unwrap());
        let mut r = resuelta(
            Path::new("/no/importa/clip.mp4"),
            &poster,
            "2024-05-01",
            None,
        );
        r.item.media_type = "video".to_string();

        let salida = write(destino.path(), None, None, &[r]).unwrap();
        let html = std::fs::read_to_string(salida).unwrap();
        assert!(html.contains(&format!("data:image/jpeg;base64,{esperado}")));
    }

    #[test]
    fn la_hoja_embebe_el_original_orientado_y_no_la_miniatura_del_sensor() {
        let fotos = Temp::new("hoja-orient-fotos");
        let destino = Temp::new("hoja-orient-destino");
        let original = original_con_mitades_orientado(fotos.path(), "sensor.jpg");
        // Miniatura cacheada: orientación del sensor (apaisada, sin EXIF).
        let thumb = guardar_solida(fotos.path(), "t.jpg", 40, 20, [255, 0, 0]);
        let r = resuelta(&original, &thumb, "2024-05-01", None);

        let salida = write(destino.path(), None, None, &[r]).unwrap();
        let html = std::fs::read_to_string(salida).unwrap();
        let img = primera_imagen_embebida(&html);

        assert!(
            img.height() > img.width(),
            "la imagen embebida es apaisada: {}x{}",
            img.width(),
            img.height()
        );
        let (w, h) = img.dimensions();
        let arriba = img.get_pixel(w / 2, h / 8).0;
        let abajo = img.get_pixel(w / 2, h * 7 / 8).0;
        assert!(
            arriba[0] > 200 && arriba[2] < 60,
            "arriba no es rojo: {arriba:?}"
        );
        assert!(
            abajo[2] > 200 && abajo[0] < 60,
            "abajo no es azul: {abajo:?}"
        );
    }

    #[test]
    fn la_hoja_recorta_la_region_del_original_orientado() {
        use crate::indexer::edits::CropRect;
        let fotos = Temp::new("hoja-crop-fotos");
        let destino = Temp::new("hoja-crop-destino");
        let original = original_con_mitades_orientado(fotos.path(), "sensor.jpg");
        let thumb = guardar_solida(fotos.path(), "t.jpg", 40, 20, [255, 0, 0]);
        let mut r = resuelta(&original, &thumb, "2024-05-01", None);
        // Mitad de abajo del retrato orientado: todo azul.
        r.edits.crop = Some(CropRect {
            left: 0.0,
            top: 0.5,
            right: 1.0,
            bottom: 1.0,
        });

        let salida = write(destino.path(), None, None, &[r]).unwrap();
        let img = primera_imagen_embebida(&std::fs::read_to_string(salida).unwrap());
        let p = img.get_pixel(img.width() / 2, img.height() / 2).0;
        assert!(p[2] > 200 && p[0] < 60, "el recorte no es azul: {p:?}");
    }
}
