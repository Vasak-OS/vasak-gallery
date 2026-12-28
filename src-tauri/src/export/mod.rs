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
use crate::indexer::edits::EditSettings;
use crate::indexer::{thumbnail, xmp};
use image::DynamicImage;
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
    /// Los parámetros de edición no destructiva de la foto, leídos de su sidecar.
    /// Neutros (`EditSettings::default`) cuando no tiene ediciones. La exportación
    /// los aplica a los píxeles que produce; el archivo original nunca se toca.
    pub edits: EditSettings,
}

impl Resolved {
    /// El nombre del archivo original (el último tramo de la ruta), o la ruta
    /// entera si no tuviera uno.
    pub fn file_name(&self) -> &str {
        Path::new(&self.item.original_path)
            .file_name()
            .and_then(std::ffi::OsStr::to_str)
            .unwrap_or(&self.item.original_path)
    }

    pub fn is_video(&self) -> bool {
        self.item.media_type == "video"
    }

    /// ¿La foto tiene ediciones que cambian algo? Si no, la exportación copia o usa
    /// la imagen tal cual, sin el costo de decodificar y aplicar.
    pub fn has_edits(&self) -> bool {
        !self.edits.is_identity()
    }

    /// Aplica las ediciones a una imagen ya decodificada, o la devuelve igual si no
    /// hay ediciones (evita convertir a RGB una imagen que no cambia).
    pub fn apply_edits(&self, image: DynamicImage) -> DynamicImage {
        if self.has_edits() {
            self.edits.apply(&image)
        } else {
            image
        }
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

    // Las ediciones no destructivas viven en el sidecar; se leen acá para
    // aplicarlas a la salida. Un sidecar AUSENTE es «sin ediciones»; un error de
    // LECTURA se propaga, y la foto se saltea con su motivo (en vez de exportarse
    // sin las ediciones que sí tenía y darse por exportada bien). La pertenencia se
    // decide contra la fila (#112): el sidecar propio de la foto se aplica aunque la
    // haya editado in situ (su identidad de archivo cambió pero no su pertenencia); el
    // de OTRA foto que reusó la ruta se ignora, para no exportar con ediciones ajenas.
    // La pertenencia (fila) y el XML (disco) se leen bajo el MISMO candado por ruta que
    // usa la escritura: un guardado concurrente estampa el sidecar con la identidad nueva
    // y después actualiza la fila bajo ese candado, así que sin él se podría ver la
    // pertenencia vieja junto al XML nuevo y exportar la foto SIN sus ediciones propias.
    // Un error al leer la pertenencia se propaga, no se trata como «sin pertenencia».
    let edits = crate::indexer::path_locks::with_path_lock(
        Path::new(path),
        || -> Result<EditSettings, String> {
            let owned = db.owned_sidecar(path).map_err(|e| {
                format!("No se pudo leer la pertenencia del sidecar de '{path}': {e}")
            })?;
            match xmp::read_sidecar_owned(
                Path::new(path),
                xmp::comparison_identity(owned, Path::new(path)),
            )
            .map_err(|e| format!("No se pudo leer el sidecar de '{path}': {e}"))?
            {
                xmp::SidecarRead::Owned(meta) => Ok(meta.develop.unwrap_or_default()),
                xmp::SidecarRead::Absent | xmp::SidecarRead::Foreign(_) => {
                    Ok(EditSettings::default())
                }
            }
        },
    )?;

    Ok(Resolved {
        item,
        thumbnail,
        edits,
    })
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
        .and_then(std::ffi::OsStr::to_str)
        .map(str::to_lowercase)
        .filter(|e| !e.is_empty())
        .unwrap_or_else(|| "jpg".to_string())
}

/// Utilidades compartidas por las pruebas de los submódulos: carpeta temporal,
/// imágenes en memoria y filas del índice armadas a mano.
#[cfg(test)]
pub(crate) mod test_support {
    use super::{EditSettings, MediaItem, Resolved};
    use image::{DynamicImage, ImageBuffer, Rgb};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};

    static CONTADOR: AtomicUsize = AtomicUsize::new(0);

    /// Carpeta temporal única por prueba; se borra al soltarla.
    pub struct Temp(pub PathBuf);

    impl Temp {
        pub fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "vasak-gallery-export-{}-{}-{}",
                name,
                std::process::id(),
                CONTADOR.fetch_add(1, Ordering::SeqCst)
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Temp(dir)
        }

        pub fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Una imagen de un solo color.
    pub fn solida(w: u32, h: u32, color: [u8; 3]) -> DynamicImage {
        DynamicImage::ImageRgb8(ImageBuffer::from_pixel(w, h, Rgb(color)))
    }

    /// Guarda una imagen de color sólido en `dir/name` (el formato sale de la
    /// extensión) y devuelve la ruta.
    pub fn guardar_solida(dir: &Path, name: &str, w: u32, h: u32, color: [u8; 3]) -> PathBuf {
        let path = dir.join(name);
        solida(w, h, color).save(&path).unwrap();
        path
    }

    /// Inserta un segmento APP1/EXIF con `Orientation = orientacion` justo
    /// después del SOI de un JPEG (TIFF little-endian, un solo tag).
    pub fn jpeg_con_orientacion(jpeg: &[u8], orientacion: u16) -> Vec<u8> {
        let mut tiff: Vec<u8> = vec![b'I', b'I', 0x2A, 0, 8, 0, 0, 0];
        tiff.extend_from_slice(&1u16.to_le_bytes()); // una entrada
        tiff.extend_from_slice(&0x0112u16.to_le_bytes()); // Orientation
        tiff.extend_from_slice(&3u16.to_le_bytes()); // SHORT
        tiff.extend_from_slice(&1u32.to_le_bytes()); // cuenta
        tiff.extend_from_slice(&orientacion.to_le_bytes());
        tiff.extend_from_slice(&[0, 0]); // relleno del valor
        tiff.extend_from_slice(&0u32.to_le_bytes()); // sin IFD siguiente
        let mut payload = b"Exif\0\0".to_vec();
        payload.extend_from_slice(&tiff);
        let len = (payload.len() + 2) as u16;
        let mut out = vec![0xFF, 0xD8, 0xFF, 0xE1];
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(&payload);
        out.extend_from_slice(&jpeg[2..]);
        out
    }

    /// Una fila del índice mínima para `path`.
    pub fn item(path: &Path, media_type: &str, created_at: &str, rating: Option<u8>) -> MediaItem {
        MediaItem {
            id: 0,
            original_path: path.to_string_lossy().into_owned(),
            thumbnail_path: String::new(),
            media_type: media_type.to_string(),
            created_at: created_at.to_string(),
            file_size: 1,
            rating,
            tags: Vec::new(),
            description: None,
            date_precision: None,
        }
    }

    /// Una foto resuelta: su original y su miniatura ya existen en disco.
    pub fn resuelta(
        original: &Path,
        thumbnail: &Path,
        created_at: &str,
        rating: Option<u8>,
    ) -> Resolved {
        Resolved {
            item: item(original, "image", created_at, rating),
            thumbnail: thumbnail.to_path_buf(),
            edits: EditSettings::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::*;
    use super::*;
    use std::ffi::OsString;
    use std::sync::{Mutex, MutexGuard};

    // --- escape_html ---

    #[test]
    fn escape_html_escapa_los_cinco_caracteres_peligrosos() {
        assert_eq!(
            escape_html(r#"<a href="x" t='y'>&</a>"#),
            "&lt;a href=&quot;x&quot; t=&#39;y&#39;&gt;&amp;&lt;/a&gt;"
        );
    }

    #[test]
    fn escape_html_no_toca_el_texto_comun_ni_los_acentos() {
        assert_eq!(
            escape_html("Vacaciones ñandú 2024 / ok"),
            "Vacaciones ñandú 2024 / ok"
        );
        assert_eq!(escape_html(""), "");
    }

    #[test]
    fn escape_html_no_escapa_dos_veces_el_ampersand_de_una_entidad_generada() {
        // El & inicial se escapa una sola vez: "&lt;" de entrada pasa a "&amp;lt;".
        assert_eq!(escape_html("&lt;"), "&amp;lt;");
    }

    // --- safe_file_name ---

    #[test]
    fn safe_file_name_deja_los_caracteres_permitidos() {
        assert_eq!(safe_file_name("foto_1-final.v2.JPG"), "foto_1-final.v2.JPG");
    }

    #[test]
    fn safe_file_name_reemplaza_lo_raro_y_colapsa_los_guiones() {
        assert_eq!(safe_file_name("mi foto (1)?#.jpg"), "mi-foto-1-.jpg");
        assert_eq!(safe_file_name("a   b///c"), "a-b-c");
        assert_eq!(safe_file_name("ñandú.png"), "and-.png");
    }

    #[test]
    fn safe_file_name_recorta_los_guiones_de_los_bordes() {
        assert_eq!(safe_file_name("  foto  "), "foto");
        assert_eq!(safe_file_name("--x--"), "x");
    }

    #[test]
    fn safe_file_name_vacio_o_sin_nada_aprovechable_da_archivo() {
        assert_eq!(safe_file_name(""), "archivo");
        assert_eq!(safe_file_name("???"), "archivo");
        assert_eq!(safe_file_name("ñ"), "archivo");
    }

    // --- extension_or_default ---

    #[test]
    fn extension_or_default_devuelve_la_extension_en_minuscula() {
        assert_eq!(extension_or_default("/x/foto.JPG"), "jpg");
        assert_eq!(extension_or_default("/x/clip.Mp4"), "mp4");
        assert_eq!(extension_or_default("a.tar.gz"), "gz");
    }

    #[test]
    fn extension_or_default_sin_extension_cae_a_jpg() {
        assert_eq!(extension_or_default("/x/foto"), "jpg");
        assert_eq!(extension_or_default(""), "jpg");
        assert_eq!(extension_or_default("/x/termina_en_punto."), "jpg");
    }

    // --- Resolved ---

    #[test]
    fn resolved_expone_nombre_de_archivo_y_si_es_video() {
        let r = Resolved {
            item: item(Path::new("/a/b/clip.mp4"), "video", "2024-01-01", None),
            thumbnail: PathBuf::from("/t.jpg"),
            edits: EditSettings::default(),
        };
        assert_eq!(r.file_name(), "clip.mp4");
        assert!(r.is_video());

        let foto = Resolved {
            item: item(Path::new("/a/b/foto.jpg"), "image", "2024-01-01", None),
            thumbnail: PathBuf::from("/t.jpg"),
            edits: EditSettings::default(),
        };
        assert!(!foto.is_video());
    }

    // --- run_export ---

    /// `XDG_CACHE_HOME` es global al proceso: `run_export` ubica las miniaturas
    /// con ella, así que quien la toca toma este cerrojo hasta terminar. Evita
    /// además escribir miniaturas en la cache real de quien corre las pruebas.
    static CERROJO_CACHE: Mutex<()> = Mutex::new(());

    struct CacheAislada {
        previo: Option<OsString>,
        _cerrojo: MutexGuard<'static, ()>,
    }

    impl CacheAislada {
        fn fijar(carpeta: &Path) -> Self {
            let cerrojo = CERROJO_CACHE
                .lock()
                .unwrap_or_else(|envenenado| envenenado.into_inner());
            let previo = std::env::var_os("XDG_CACHE_HOME");
            std::env::set_var("XDG_CACHE_HOME", carpeta);
            Self {
                previo,
                _cerrojo: cerrojo,
            }
        }
    }

    impl Drop for CacheAislada {
        fn drop(&mut self) {
            match self.previo.take() {
                Some(v) => std::env::set_var("XDG_CACHE_HOME", v),
                None => std::env::remove_var("XDG_CACHE_HOME"),
            }
        }
    }

    fn pedido(paths: Vec<String>, mode: ExportMode, destination: &Path) -> ExportRequest {
        ExportRequest {
            paths,
            mode,
            destination: destination.to_string_lossy().into_owned(),
            title: None,
            columns: None,
        }
    }

    #[test]
    fn run_export_con_destino_inexistente_falla_sin_tocar_nada() {
        let tmp = Temp::new("destino-inexistente");
        let db = Database::in_memory().unwrap();
        let req = pedido(
            vec!["/x.jpg".into()],
            ExportMode::Collage,
            &tmp.path().join("no-existe"),
        );
        let err = run_export(&db, &req).unwrap_err();
        assert!(err.contains("no existe"), "mensaje inesperado: {err}");
    }

    #[test]
    fn run_export_con_destino_que_es_un_archivo_falla() {
        let tmp = Temp::new("destino-archivo");
        let archivo = tmp.path().join("archivo.txt");
        std::fs::write(&archivo, "x").unwrap();
        let db = Database::in_memory().unwrap();
        let req = pedido(vec![], ExportMode::Web, &archivo);
        assert!(run_export(&db, &req).unwrap_err().contains("no existe"));
    }

    #[test]
    fn run_export_con_seleccion_vacia_falla() {
        let tmp = Temp::new("seleccion-vacia");
        let cache = Temp::new("seleccion-vacia-cache");
        let _entorno = CacheAislada::fijar(cache.path());
        let db = Database::in_memory().unwrap();
        let req = pedido(vec![], ExportMode::ContactSheet, tmp.path());
        let err = run_export(&db, &req).unwrap_err();
        assert!(
            err.contains("nada para exportar"),
            "mensaje inesperado: {err}"
        );
    }

    #[test]
    fn run_export_con_rutas_fuera_del_indice_falla_y_no_escribe_nada() {
        let tmp = Temp::new("fuera-del-indice");
        let cache = Temp::new("fuera-del-indice-cache");
        let _entorno = CacheAislada::fijar(cache.path());
        let db = Database::in_memory().unwrap();
        let req = pedido(
            vec!["/no/esta/uno.jpg".into(), "/no/esta/dos.jpg".into()],
            ExportMode::Collage,
            tmp.path(),
        );
        assert!(run_export(&db, &req).is_err());
        assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 0);
    }

    #[test]
    fn run_export_saltea_las_rutas_fuera_del_indice_y_exporta_el_resto() {
        let fotos = Temp::new("mixto-fotos");
        let destino = Temp::new("mixto-destino");
        let cache = Temp::new("mixto-cache");
        let _entorno = CacheAislada::fijar(cache.path());

        let roja = guardar_solida(fotos.path(), "roja.png", 40, 30, [255, 0, 0]);
        let azul = guardar_solida(fotos.path(), "azul.png", 30, 40, [0, 0, 255]);
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&item(&roja, "image", "2024-05-01 10:00:00", None))
            .unwrap();
        db.insert_or_update_media(&item(&azul, "image", "2024-05-02 10:00:00", Some(3)))
            .unwrap();

        let fantasma = "/no/esta/en/el/indice.jpg".to_string();
        let req = pedido(
            vec![
                roja.to_string_lossy().into_owned(),
                fantasma.clone(),
                azul.to_string_lossy().into_owned(),
            ],
            ExportMode::ContactSheet,
            destino.path(),
        );

        let reporte = run_export(&db, &req).unwrap();
        assert_eq!(reporte.exported, 2);
        assert_eq!(reporte.skipped.len(), 1);
        assert_eq!(reporte.skipped[0].path, fantasma);
        assert!(reporte.skipped[0].reason.contains("índice"));

        let salida = PathBuf::from(&reporte.output_path);
        assert!(salida.is_file());
        assert_eq!(salida.parent().unwrap(), destino.path());
        let html = std::fs::read_to_string(&salida).unwrap();
        assert_eq!(html.matches("<figure").count(), 2);
    }

    #[test]
    fn run_export_despacha_cada_modo_a_su_salida() {
        let fotos = Temp::new("modos-fotos");
        let destino = Temp::new("modos-destino");
        let cache = Temp::new("modos-cache");
        let _entorno = CacheAislada::fijar(cache.path());

        let foto = guardar_solida(fotos.path(), "uno.png", 20, 20, [10, 200, 10]);
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&item(&foto, "image", "2024-05-01 10:00:00", None))
            .unwrap();
        let ruta = foto.to_string_lossy().into_owned();

        let web = run_export(
            &db,
            &pedido(vec![ruta.clone()], ExportMode::Web, destino.path()),
        )
        .unwrap();
        let web = PathBuf::from(web.output_path);
        assert!(web.is_dir());
        assert!(web.join("index.html").is_file());

        let collage = run_export(
            &db,
            &pedido(vec![ruta.clone()], ExportMode::Collage, destino.path()),
        )
        .unwrap();
        let collage = PathBuf::from(collage.output_path);
        assert_eq!(collage.extension().unwrap(), "jpg");
        assert!(image::open(&collage).is_ok());

        let hoja = run_export(
            &db,
            &pedido(vec![ruta], ExportMode::ContactSheet, destino.path()),
        )
        .unwrap();
        assert_eq!(PathBuf::from(hoja.output_path).extension().unwrap(), "html");
    }

    #[test]
    fn el_modo_de_exportacion_se_deserializa_en_camel_case() {
        let req: ExportRequest = serde_json::from_str(
            r#"{"paths":["/a.jpg"],"mode":"contactSheet","destination":"/tmp"}"#,
        )
        .unwrap();
        assert_eq!(req.mode, ExportMode::ContactSheet);
        assert!(req.title.is_none() && req.columns.is_none());

        let web: ExportRequest =
            serde_json::from_str(r#"{"paths":[],"mode":"web","destination":"/tmp","columns":3}"#)
                .unwrap();
        assert_eq!(web.mode, ExportMode::Web);
        assert_eq!(web.columns, Some(3));
    }

    // --- edición no destructiva en la exportación ---

    fn girada_90() -> EditSettings {
        EditSettings {
            rotation: 90,
            ..EditSettings::default()
        }
    }

    fn con_edits(edits: EditSettings) -> Resolved {
        Resolved {
            item: item(Path::new("/a/foto.jpg"), "image", "2024-01-01", None),
            thumbnail: PathBuf::from("/t.jpg"),
            edits,
        }
    }

    #[test]
    fn una_foto_sin_ediciones_no_las_tiene_y_apply_edits_devuelve_la_misma_imagen() {
        let r = con_edits(EditSettings::default());
        assert!(!r.has_edits());
        let img = solida(6, 4, [1, 2, 3]);
        let out = r.apply_edits(img.clone());
        assert_eq!(out.to_rgb8(), img.to_rgb8());
    }

    #[test]
    fn una_foto_con_ediciones_las_aplica() {
        let r = con_edits(girada_90());
        assert!(r.has_edits());
        let out = r.apply_edits(solida(6, 4, [1, 2, 3]));
        assert_eq!((out.width(), out.height()), (4, 6));
    }

    #[test]
    fn unas_ediciones_que_normalizan_a_neutro_no_cuentan_como_ediciones() {
        let r = con_edits(EditSettings {
            rotation: 360,
            ..EditSettings::default()
        });
        assert!(!r.has_edits());
    }

    /// Prepara una foto 40×30 indexada, con la edición dada en su sidecar.
    fn foto_indexada(fotos: &Temp, edits: Option<EditSettings>) -> (Database, String, PathBuf) {
        let foto = guardar_solida(fotos.path(), "roja.png", 40, 30, [255, 0, 0]);
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&item(&foto, "image", "2024-05-01 10:00:00", None))
            .unwrap();
        if let Some(e) = edits {
            let meta = xmp::XmpMetadata {
                develop: Some(e),
                ..xmp::XmpMetadata::default()
            };
            xmp::write_sidecar(&foto, &meta).unwrap();
        }
        let ruta = foto.to_string_lossy().into_owned();
        (db, ruta, foto)
    }

    /// Resuelve la foto con su miniatura ya generada en `cache`: así `resolve_entry`
    /// no consulta `XDG_CACHE_HOME` (que otros módulos fijan sin compartir cerrojo
    /// y que, tocada desde acá, hace flaquear las pruebas del escáner).
    fn resolver_sin_entorno(db: &Database, ruta: &str, foto: &Path, cache: &Path) -> Resolved {
        thumbnail::generate_image_thumbnail_in(foto, cache).unwrap();
        resolve_entry(db, ruta, cache).unwrap()
    }

    #[test]
    fn resolve_entry_lee_las_ediciones_del_sidecar() {
        let fotos = Temp::new("resolve-edits");
        let cache = Temp::new("resolve-edits-cache");
        let (db, ruta, foto) = foto_indexada(&fotos, Some(girada_90()));

        let r = resolver_sin_entorno(&db, &ruta, &foto, cache.path());

        assert_eq!(r.edits, girada_90());
        assert!(r.has_edits());
    }

    #[test]
    fn resolve_entry_sin_sidecar_no_tiene_ediciones() {
        let fotos = Temp::new("resolve-sin-edits");
        let cache = Temp::new("resolve-sin-edits-cache");
        let (db, ruta, foto) = foto_indexada(&fotos, None);

        let r = resolver_sin_entorno(&db, &ruta, &foto, cache.path());

        assert_eq!(r.edits, EditSettings::default());
    }

    #[test]
    fn resolve_entry_aplica_el_recorte_de_una_foto_editada_in_situ() {
        use crate::indexer::edits::CropRect;
        let fotos = Temp::new("resolve-insitu");
        let cache = Temp::new("resolve-insitu-cache");
        let (db, ruta, foto) = foto_indexada(&fotos, None);
        let recorte = EditSettings {
            crop: Some(CropRect {
                left: 0.0,
                top: 0.0,
                right: 0.5,
                bottom: 0.5,
            }),
            ..EditSettings::default()
        }
        .normalize();
        // La galería guardó el recorte: sidecar estampado con la identidad de entonces
        // y la fila reconociéndolo como propio.
        let guardada = xmp::FileIdentity::of(&foto).unwrap();
        xmp::write_sidecar(
            &foto,
            &xmp::XmpMetadata {
                develop: Some(recorte.clone()),
                identity: Some(guardada),
                ..xmp::XmpMetadata::default()
            },
        )
        .unwrap();
        db.set_owned_sidecar(&ruta, Some((guardada.mtime, guardada.size)))
            .unwrap();

        // Otra aplicación edita la foto in situ, sin pasar por la galería.
        guardar_solida(fotos.path(), "roja.png", 41, 31, [0, 0, 255]);
        assert_ne!(xmp::FileIdentity::of(&foto), Some(guardada));

        let r = resolver_sin_entorno(&db, &ruta, &foto, cache.path());

        // No se exporta el original sin recortar: el recorte guardado se aplica.
        assert_eq!(r.edits, recorte);
        assert!(r.has_edits());
    }

    #[test]
    fn resolve_entry_no_exporta_sin_recorte_durante_un_guardado_concurrente() {
        use crate::indexer::edits::CropRect;
        let fotos = Temp::new("resolve-carrera");
        let cache = Temp::new("resolve-carrera-cache");
        let (db, ruta, foto) = foto_indexada(&fotos, None);
        let recorte = EditSettings {
            crop: Some(CropRect {
                left: 0.0,
                top: 0.0,
                right: 0.5,
                bottom: 0.5,
            }),
            ..EditSettings::default()
        }
        .normalize();
        let guardada = xmp::FileIdentity::of(&foto).unwrap();
        db.set_owned_sidecar(&ruta, Some((guardada.mtime, guardada.size)))
            .unwrap();
        thumbnail::generate_image_thumbnail_in(&foto, cache.path()).unwrap();
        // Edición in situ, y un guardado en vuelo que ya estampó el sidecar con la
        // identidad nueva (B) pero todavía no actualizó la fila (que sigue en A).
        guardar_solida(fotos.path(), "roja.png", 41, 31, [0, 0, 255]);
        let nueva = xmp::FileIdentity::of(&foto).unwrap();
        assert_ne!(nueva, guardada);
        xmp::write_sidecar(
            &foto,
            &xmp::XmpMetadata {
                develop: Some(recorte.clone()),
                identity: Some(nueva),
                ..xmp::XmpMetadata::default()
            },
        )
        .unwrap();

        let r = crate::indexer::path_locks::leer_durante_un_guardado(
            &foto,
            || resolve_entry(&db, &ruta, cache.path()).unwrap(),
            || {
                db.set_owned_sidecar(&ruta, Some((nueva.mtime, nueva.size)))
                    .unwrap()
            },
        );

        assert_eq!(
            r.edits, recorte,
            "se exporta con el recorte, no sin ediciones"
        );
    }

    #[test]
    fn resolve_entry_ignora_el_sidecar_de_otra_foto_sin_pertenencia_en_la_fila() {
        let fotos = Temp::new("resolve-ajeno");
        let cache = Temp::new("resolve-ajeno-cache");
        let (db, ruta, foto) = foto_indexada(&fotos, None);
        // Un `.xmp` huérfano de una foto borrada; la fila nueva no tiene pertenencia.
        xmp::write_sidecar(
            &foto,
            &xmp::XmpMetadata {
                develop: Some(girada_90()),
                identity: Some(xmp::FileIdentity { mtime: 1, size: 1 }),
                ..xmp::XmpMetadata::default()
            },
        )
        .unwrap();
        assert_eq!(db.owned_sidecar(&ruta).unwrap(), None);

        let r = resolver_sin_entorno(&db, &ruta, &foto, cache.path());

        assert_eq!(r.edits, EditSettings::default());
    }

    #[test]
    fn resolve_entry_con_un_sidecar_ilegible_da_error_y_no_exporta_sin_ediciones() {
        let fotos = Temp::new("resolve-sidecar-ilegible");
        let cache = Temp::new("resolve-sidecar-ilegible-cache");
        let (db, ruta, foto) = foto_indexada(&fotos, None);
        // Un directorio en la ruta del sidecar: leerlo falla con un error que no
        // es «no existe».
        std::fs::create_dir(xmp::sidecar_path(&foto)).unwrap();
        thumbnail::generate_image_thumbnail_in(&foto, cache.path()).unwrap();

        let res = resolve_entry(&db, &ruta, cache.path());

        let err = res.err().expect("un sidecar ilegible saltea la foto");
        assert!(err.contains("No se pudo leer el sidecar"), "{err}");
    }

    #[test]
    fn la_galeria_web_exporta_el_original_editado_y_no_toca_el_archivo() {
        let fotos = Temp::new("web-edit-fotos");
        let destino = Temp::new("web-edit-destino");
        let cache = Temp::new("web-edit-cache");
        let (db, ruta, foto) = foto_indexada(&fotos, Some(girada_90()));
        let antes = std::fs::read(&foto).unwrap();
        let r = resolver_sin_entorno(&db, &ruta, &foto, cache.path());

        let raiz = web_gallery::write(destino.path(), None, &[r]).unwrap();

        let exportado = std::fs::read_dir(raiz.join("originals"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let img = image::open(&exportado).unwrap();
        // El original 40×30 salió rotado 90°.
        assert_eq!((img.width(), img.height()), (30, 40));
        // La miniatura también viene editada: la original es apaisada.
        let miniatura = image::open(raiz.join("thumbs/0001.jpg")).unwrap();
        assert!(miniatura.height() > miniatura.width());
        // El archivo de origen quedó intacto.
        assert_eq!(std::fs::read(&foto).unwrap(), antes);
    }

    #[test]
    fn la_galeria_web_sin_ediciones_copia_el_original_tal_cual() {
        let fotos = Temp::new("web-noedit-fotos");
        let destino = Temp::new("web-noedit-destino");
        let cache = Temp::new("web-noedit-cache");
        let (db, ruta, foto) = foto_indexada(&fotos, None);
        let r = resolver_sin_entorno(&db, &ruta, &foto, cache.path());

        let raiz = web_gallery::write(destino.path(), None, &[r]).unwrap();
        let exportado = std::fs::read_dir(raiz.join("originals"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert_eq!(
            std::fs::read(exportado).unwrap(),
            std::fs::read(foto).unwrap()
        );
    }

    #[test]
    fn el_collage_muestra_la_foto_editada() {
        let fotos = Temp::new("collage-edit-fotos");
        let destino = Temp::new("collage-edit-destino");
        let cache = Temp::new("collage-edit-cache");
        let negra = EditSettings {
            brightness: 0.0,
            ..EditSettings::default()
        };
        let (db, ruta, foto) = foto_indexada(&fotos, Some(negra));
        let r = resolver_sin_entorno(&db, &ruta, &foto, cache.path());

        let salida = collage::write(destino.path(), None, &[r]).unwrap();

        let img = image::open(&salida).unwrap().to_rgb8();
        let centro = img.get_pixel(img.width() / 2, img.height() / 2).0;
        // La foto es roja; con brillo 0 el centro de la celda queda (casi) negro.
        assert!(
            centro[0] < 20,
            "el collage no aplicó la edición: {centro:?}"
        );
    }

    #[test]
    fn la_hoja_de_contactos_embebe_la_miniatura_editada() {
        use base64::Engine;
        let fotos = Temp::new("hoja-edit-fotos");
        let destino = Temp::new("hoja-edit-destino");
        let cache = Temp::new("hoja-edit-cache");
        let (db, ruta, foto) = foto_indexada(&fotos, Some(girada_90()));
        let r = resolver_sin_entorno(&db, &ruta, &foto, cache.path());

        let salida = contact_sheet::write(destino.path(), None, None, &[r]).unwrap();

        let html = std::fs::read_to_string(&salida).unwrap();
        let b64 = html
            .split("data:image/jpeg;base64,")
            .nth(1)
            .and_then(|r| r.split('"').next())
            .expect("hay un data URI");
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .unwrap();
        let img = image::load_from_memory(&bytes).unwrap();
        assert!(img.height() > img.width(), "la miniatura no salió girada");
    }

    #[test]
    fn resolve_entry_ignora_las_ediciones_de_un_sidecar_de_otra_foto() {
        let fotos = Temp::new("resolve-ajeno");
        let cache = Temp::new("resolve-ajeno-cache");
        let (db, ruta, foto) = foto_indexada(&fotos, None);
        // El `.xmp` de la foto anterior que ocupó esta ruta: identidad distinta.
        let ajeno = xmp::XmpMetadata {
            develop: Some(girada_90()),
            identity: Some(xmp::FileIdentity { mtime: 1, size: 1 }),
            ..xmp::XmpMetadata::default()
        };
        xmp::write_sidecar(&foto, &ajeno).unwrap();

        let r = resolver_sin_entorno(&db, &ruta, &foto, cache.path());

        assert_eq!(r.edits, EditSettings::default());
        assert!(!r.has_edits());
    }

    #[test]
    fn resolve_entry_aplica_las_ediciones_de_un_sidecar_con_la_identidad_que_coincide() {
        let fotos = Temp::new("resolve-propio");
        let cache = Temp::new("resolve-propio-cache");
        let (db, ruta, foto) = foto_indexada(&fotos, None);
        let propio = xmp::XmpMetadata {
            develop: Some(girada_90()),
            identity: xmp::FileIdentity::of(&foto),
            ..xmp::XmpMetadata::default()
        };
        xmp::write_sidecar(&foto, &propio).unwrap();

        let r = resolver_sin_entorno(&db, &ruta, &foto, cache.path());

        assert_eq!(r.edits, girada_90());
    }
}
