use crate::indexer::phash;
use image::{DynamicImage, ImageDecoder};
use libheif_rs::{ColorSpace, HeifContext, LibHeif, RgbChroma};
use rawler::decoders::{RawDecodeParams, RawLoader};
use rawler::rawsource::RawSource;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

pub(crate) const THUMBNAIL_SIZE: u32 = 200;

/// Contador para que el temporal del guardado atómico sea único por invocación.
/// Si la misma ruta cae dos veces en un escaneo —por ejemplo, Imágenes dentro
/// de Descargas— el escáner paralelo la procesa dos veces, y con un nombre de
/// temporal igual una de las dos pisaría a la otra o fallaría el `rename`.
static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Lo que deja indexar una imagen: la ruta de su miniatura y su hash
/// perceptual, el que agrupa duplicados. El hash se calcula de la misma
/// decodificación que la miniatura, no se abre la imagen dos veces.
pub struct ImageFingerprint {
    pub thumbnail_path: PathBuf,
    pub phash: u64,
}

pub fn get_thumbnails_dir() -> Result<PathBuf, String> {
    dirs::cache_dir()
        .ok_or_else(|| "Cannot determine cache directory".to_string())
        .map(|cache_dir| cache_dir.join("vasak-gallery").join("thumbnails"))
}

/// El nombre de la miniatura de un archivo: un hash de su **ruta** (no de su
/// contenido). Imágenes y videos usan la misma fórmula; centralizarla evita que
/// las dos se desincronicen.
fn path_hash(media_path: &Path) -> String {
    format!(
        "{:x}",
        fxhash::hash64(media_path.to_string_lossy().as_ref())
    )
}

/// La ruta de la miniatura que le corresponde a un archivo dentro de
/// `thumbnails_dir`, derivada de su ruta. Como la miniatura se cachea por ruta y
/// no por contenido, una foto editada in situ conserva este nombre: el reindexado
/// la regenera siempre desde el original ([`regenerate_image_thumbnail_in`]) para
/// reflejar el contenido nuevo, en vez de reusar la cacheada.
pub fn thumbnail_path_for(media_path: &Path, thumbnails_dir: &Path) -> PathBuf {
    thumbnails_dir.join(format!("{}.jpg", path_hash(media_path)))
}

pub fn generate_image_thumbnail(image_path: &Path) -> Result<ImageFingerprint, String> {
    let thumbnails_dir = get_thumbnails_dir()?;
    generate_image_thumbnail_in(image_path, &thumbnails_dir)
}

/// Como `generate_image_thumbnail`, pero resolviendo la carpeta de cache contra
/// el sistema y **regenerando siempre** desde el original (`regenerate_image_thumbnail_in`),
/// sin reusar la miniatura cacheada. Es el camino sin carpeta explícita para
/// reprocesar un candidato editado in situ: una cacheada por ruta puede ser de
/// una edición anterior o huérfana de un alta fallida, y reusarla guardaría una
/// firma nueva junto a una miniatura y un hash viejos.
pub fn regenerate_image_thumbnail(image_path: &Path) -> Result<ImageFingerprint, String> {
    let thumbnails_dir = get_thumbnails_dir()?;
    regenerate_image_thumbnail_in(image_path, &thumbnails_dir)
}

/// Genera la miniatura de una imagen dentro de `thumbnails_dir` y devuelve su
/// ruta y su hash perceptual. La carpeta se recibe como parámetro —en vez de
/// resolverla contra la cache del sistema— para poder probar todo el camino
/// (redimensionado, guardado, hash y el reuso de una miniatura ya hecha) sobre
/// una carpeta temporal, sin tocar la cache real.
pub fn generate_image_thumbnail_in(
    image_path: &Path,
    thumbnails_dir: &Path,
) -> Result<ImageFingerprint, String> {
    std::fs::create_dir_all(thumbnails_dir)
        .map_err(|e| format!("Error creating thumbnails dir: {}", e))?;

    let hash = path_hash(image_path);
    let thumbnail_path = thumbnails_dir.join(format!("{}.jpg", hash));

    // Si la miniatura ya está en disco no se rehace (es lo caro), pero igual se
    // necesita el hash perceptual: se calcula desde la miniatura ya guardada,
    // que es chica y barata de abrir, en vez de volver a decodificar el
    // original. Si la miniatura en cache está corrupta —un `.jpg` truncado por
    // un corte o por un escaneo anterior cortado— no se propaga el error: se
    // cae al camino normal y se regenera desde el original.
    if thumbnail_path.exists() {
        if let Ok(thumbnail) = image::open(&thumbnail_path) {
            return Ok(ImageFingerprint {
                phash: phash::dhash(&thumbnail),
                thumbnail_path,
            });
        }
    }

    render_image_thumbnail(image_path, thumbnails_dir, &hash, thumbnail_path)
}

/// Regenera la miniatura SIEMPRE desde el original, sin reusar la que haya en
/// cache. Es lo que usa el escaneo al procesar un candidato (una ruta nueva o
/// editada in situ): esas rutas siempre necesitan la miniatura fresca. Reusar la
/// cacheada devolvería el contenido viejo de una foto editada, o la miniatura
/// huérfana que dejó un intento anterior que generó la miniatura pero falló
/// después (al leer el EXIF o al insertar la fila). Al no borrar nada antes y
/// guardar de forma atómica (temporal + `rename`), si la regeneración falla la
/// miniatura anterior queda intacta y la foto se reintenta en el próximo
/// escaneo; si tiene éxito, reemplaza a la vieja en una sola operación, sin una
/// ventana en la que la foto se quede sin miniatura.
pub fn regenerate_image_thumbnail_in(
    image_path: &Path,
    thumbnails_dir: &Path,
) -> Result<ImageFingerprint, String> {
    std::fs::create_dir_all(thumbnails_dir)
        .map_err(|e| format!("Error creating thumbnails dir: {}", e))?;

    let hash = path_hash(image_path);
    let thumbnail_path = thumbnails_dir.join(format!("{}.jpg", hash));

    render_image_thumbnail(image_path, thumbnails_dir, &hash, thumbnail_path)
}

/// La extensión del archivo en minúsculas, si la tiene y es UTF-8.
fn ext_lower(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|s| s.to_lowercase())
}

/// Decodifica el original a un `DynamicImage`, elija el decodificador según la
/// extensión. El resto del camino de miniatura (redimensionar, guardar, hash)
/// trabaja sobre ese `DynamicImage` sin saber de dónde salió: las fotos de
/// celular (HEIF/HEIC/AVIF) y de cámara (RAW) terminan en la misma tubería que
/// un JPEG. Los formatos que `image` abre nativo (jpg, png, gif, webp, bmp,
/// tiff) siguen por `image::open`.
pub(crate) fn decode_image(path: &Path) -> Result<DynamicImage, String> {
    match ext_lower(path).as_deref() {
        Some(ext) if HEIF_EXTENSIONS.contains(&ext) => decode_heif(path),
        Some(ext) if RAW_EXTENSIONS.contains(&ext) => decode_raw_preview(path),
        _ => image::open(path)
            .map_err(|e| format!("Error reading image '{}': {}", path.display(), e)),
    }
}

/// Como [`decode_image`], pero **aplicando la orientación EXIF** al decodificar un
/// formato estándar (JPEG, TIFF, WebP…): deja los píxeles en la orientación en la
/// que se ven, no en la del sensor. Es la que hay que usar antes de aplicar una
/// edición y re-rasterizar (vista previa editada, original editado de la galería
/// web): el navegador respeta la orientación EXIF al mostrar el original, así que
/// si el render la ignorara una foto con `Orientation=6` saldría de costado con
/// sólo tocarle el brillo, y el recorte elegiría otra región que la del editor.
/// HEIF y RAW ya vienen orientados de su decodificador, así que caen a
/// [`decode_image`] sin cambio.
pub(crate) fn decode_image_oriented(path: &Path) -> Result<DynamicImage, String> {
    match ext_lower(path).as_deref() {
        Some(ext) if HEIF_EXTENSIONS.contains(&ext) => decode_heif(path),
        Some(ext) if RAW_EXTENSIONS.contains(&ext) => decode_raw_preview(path),
        _ => decode_standard_oriented(path),
    }
}

/// Decodifica un formato que `image` abre nativo y le aplica la orientación EXIF.
/// Los formatos sin esa metadata (PNG, GIF, BMP) usan la implementación neutra por
/// omisión del decodificador, así que para ellos es la decodificación directa.
fn decode_standard_oriented(path: &Path) -> Result<DynamicImage, String> {
    // El mismo tope que usa `ImageReader` por omisión (512 MiB).
    let max_alloc = image::Limits::default().max_alloc.unwrap_or(u64::MAX);
    decode_standard_oriented_capped(path, max_alloc)
}

/// Igual que [`decode_standard_oriented`], con el tope de asignación explícito para
/// poder probarlo. `into_decoder` **no** reserva el buffer de salida contra el
/// límite de asignación como sí hace `ImageReader::decode`: sin esta cota, una
/// imagen que declara dimensiones enormes haría que `DynamicImage::from_decoder`
/// intente asignar el buffer entero (hasta `isize::MAX`) antes de decodificar.
fn decode_standard_oriented_capped(path: &Path, max_alloc: u64) -> Result<DynamicImage, String> {
    let mut decoder = image::ImageReader::open(path)
        .map_err(|e| format!("Error reading image '{}': {}", path.display(), e))?
        .with_guessed_format()
        .map_err(|e| format!("Error reading image '{}': {}", path.display(), e))?
        .into_decoder()
        .map_err(|e| format!("Error reading image '{}': {}", path.display(), e))?;
    let orientation = decoder
        .orientation()
        .map_err(|e| format!("Error reading image '{}': {}", path.display(), e))?;
    if decoder.total_bytes() > max_alloc {
        return Err(format!(
            "Error reading image '{}': el buffer decodificado ({} bytes) supera el límite de {} bytes",
            path.display(),
            decoder.total_bytes(),
            max_alloc
        ));
    }
    // Como `ImageReader::decode`: además de cortar por el buffer de salida, se le
    // pasa al decodificador el presupuesto restante (tope menos ese buffer) para
    // acotar también sus asignaciones internas (p.ej. las del decodificador TIFF).
    // `into_decoder` por sí solo no reserva ese presupuesto.
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(max_alloc);
    limits
        .reserve(decoder.total_bytes())
        .map_err(|e| format!("Error reading image '{}': {}", path.display(), e))?;
    decoder
        .set_limits(limits)
        .map_err(|e| format!("Error reading image '{}': {}", path.display(), e))?;
    let mut img = DynamicImage::from_decoder(decoder)
        .map_err(|e| format!("Error reading image '{}': {}", path.display(), e))?;
    img.apply_orientation(orientation);
    Ok(img)
}

/// Decodifica un HEIF/HEIC/AVIF con libheif a RGB de 8 bits. libheif decodifica
/// las tres (AVIF es el mismo contenedor con códec AV1), así que una sola ruta
/// las cubre. El plano entrelazado puede venir con relleno al final de cada fila
/// (`stride` ≥ `width*3`), por eso se copia fila por fila hasta `width*3` en vez
/// de tomar el buffer entero.
fn decode_heif(path: &Path) -> Result<DynamicImage, String> {
    let path_str = path
        .to_str()
        .ok_or_else(|| format!("Ruta no UTF-8: '{}'", path.display()))?;
    let lib_heif = LibHeif::new();
    let ctx = HeifContext::read_from_file(path_str)
        .map_err(|e| format!("Error reading HEIF '{}': {}", path.display(), e))?;
    let handle = ctx
        .primary_image_handle()
        .map_err(|e| format!("Error reading HEIF '{}': {}", path.display(), e))?;
    let decoded = lib_heif
        .decode(&handle, ColorSpace::Rgb(RgbChroma::Rgb), None)
        .map_err(|e| format!("Error decoding HEIF '{}': {}", path.display(), e))?;
    let planes = decoded.planes();
    let plane = planes
        .interleaved
        .ok_or_else(|| format!("HEIF sin plano RGB entrelazado: '{}'", path.display()))?;

    let width = plane.width as usize;
    let height = plane.height as usize;
    let stride = plane.stride;
    let row_bytes = width * 3;
    if stride < row_bytes {
        return Err(format!(
            "HEIF con stride inválido ({} < {}): '{}'",
            stride,
            row_bytes,
            path.display()
        ));
    }

    let mut buf = Vec::with_capacity(row_bytes * height);
    for row in 0..height {
        let start = row * stride;
        buf.extend_from_slice(&plane.data[start..start + row_bytes]);
    }

    image::RgbImage::from_raw(plane.width, plane.height, buf)
        .map(DynamicImage::ImageRgb8)
        .ok_or_else(|| format!("HEIF con buffer mal dimensionado: '{}'", path.display()))
}

/// Saca la imagen embebida de un RAW de cámara (DNG/CR2/NEF/ARW) con rawler. No
/// se desmosaica el sensor: los RAW traen una imagen JPEG/RGB lista para mostrar,
/// que es justo lo que necesita la miniatura y evita el trabajo (y las
/// decisiones de revelado) de reconstruir la imagen desde los datos crudos.
///
/// Se prueba primero el preview (el más grande, el que rawler saca de los
/// SubIFD) y, si no hay, la miniatura reducida embebida (`thumbnail_image`, que
/// para un DNG sale del IFD raíz): algunos RAW traen sólo una de las dos. Recién
/// si no hay ninguna imagen embebida se da error y la foto se saltea, como
/// cualquier archivo que no se puede decodificar.
fn decode_raw_preview(path: &Path) -> Result<DynamicImage, String> {
    let loader = RawLoader::new();
    let source = RawSource::new(path)
        .map_err(|e| format!("Error reading RAW '{}': {}", path.display(), e))?;
    let decoder = loader
        .get_decoder(&source)
        .map_err(|e| format!("Error reading RAW '{}': {}", path.display(), e))?;
    let params = RawDecodeParams::default();
    if let Some(preview) = decoder
        .preview_image(&source, &params)
        .map_err(|e| format!("Error decoding RAW '{}': {}", path.display(), e))?
    {
        return Ok(preview);
    }
    decoder
        .thumbnail_image(&source, &params)
        .map_err(|e| format!("Error decoding RAW '{}': {}", path.display(), e))?
        .ok_or_else(|| format!("RAW sin imagen embebida: '{}'", path.display()))
}

/// Decodifica el original, lo redimensiona, lo guarda de forma atómica y
/// devuelve la huella. No mira la cache: siempre (re)genera. `hash` y
/// `thumbnail_path` los calcula quien llama (los dos caminos públicos de arriba).
fn render_image_thumbnail(
    image_path: &Path,
    thumbnails_dir: &Path,
    hash: &str,
    thumbnail_path: PathBuf,
) -> Result<ImageFingerprint, String> {
    let img = decode_image(image_path)?.to_rgb8();

    let width = img.width();
    let height = img.height();
    let ratio = (width as f32 / height as f32).max(height as f32 / width as f32);

    let (new_width, new_height) = if width >= height {
        (THUMBNAIL_SIZE, (THUMBNAIL_SIZE as f32 / ratio) as u32)
    } else {
        ((THUMBNAIL_SIZE as f32 / ratio) as u32, THUMBNAIL_SIZE)
    };

    let thumbnail = image::imageops::resize(
        &img,
        new_width,
        new_height,
        image::imageops::FilterType::Lanczos3,
    );

    let thumbnail = image::DynamicImage::ImageRgb8(thumbnail);

    // Guardado atómico: se escribe en un temporal y se renombra. El escáner
    // corre en paralelo (rayon), y un `rename` dentro del mismo directorio es
    // atómico: nunca queda una miniatura a medio escribir que otra pasada lea
    // como corrupta. El temporal se crea con `create_new` —falla si ya existe—
    // y, si el nombre está tomado, se prueba el siguiente: así ni dos hilos
    // comparten el archivo, ni se reusa un `.tmp` que dejó una corrida anterior
    // (por ejemplo, con el PID reciclado). El nombre une el pid y un contador.
    let mut tmp_path;
    let file = loop {
        tmp_path = thumbnails_dir.join(format!(
            "{}.{}.{}.tmp",
            hash,
            std::process::id(),
            TMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)
        {
            Ok(file) => break file,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("Error saving thumbnail: {}", e)),
        }
    };
    // El writer se cierra al terminar el bloque, antes del `rename`.
    {
        let mut writer = std::io::BufWriter::new(file);
        thumbnail
            .write_to(&mut writer, image::ImageFormat::Jpeg)
            .map_err(|e| format!("Error saving thumbnail: {}", e))?;
        writer
            .flush()
            .map_err(|e| format!("Error saving thumbnail: {}", e))?;
    }
    if let Err(e) = std::fs::rename(&tmp_path, &thumbnail_path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(format!("Error saving thumbnail: {}", e));
    }

    // El hash sale del buffer recién redimensionado, sin reabrir nada. En una
    // pasada posterior saldrá del JPEG ya en cache (camino de arriba): la
    // compresión cambia uno o dos bits, muy por debajo del umbral, así que la
    // imagen se sigue agrupando igual.
    let phash = phash::dhash(&thumbnail);

    Ok(ImageFingerprint {
        thumbnail_path,
        phash,
    })
}

pub fn generate_video_thumbnail(video_path: &Path) -> Result<PathBuf, String> {
    let thumbnails_dir = get_thumbnails_dir()?;
    std::fs::create_dir_all(&thumbnails_dir)
        .map_err(|e| format!("Error creating thumbnails dir: {}", e))?;

    let thumbnail_path = thumbnail_path_for(video_path, &thumbnails_dir);

    if thumbnail_path.exists() {
        return Ok(thumbnail_path);
    }

    let output = Command::new("ffmpeg")
        .arg("-hide_banner")
        .arg("-loglevel")
        .arg("error")
        .arg("-ss")
        .arg("00:00:00.500")
        .arg("-i")
        .arg(video_path.to_string_lossy().as_ref())
        .arg("-vf")
        .arg(format!(
            "scale={}:{}:force_original_aspect_ratio=decrease",
            THUMBNAIL_SIZE, THUMBNAIL_SIZE
        ))
        .arg("-vframes")
        .arg("1")
        .arg("-q:v")
        .arg("5")
        .arg(thumbnail_path.to_string_lossy().to_string())
        .output()
        .map_err(|e| format!("Error executing ffmpeg: {}", e))?;

    if !output.status.success() {
        let error_msg = String::from_utf8_lossy(&output.stderr);
        return Err(format!("FFmpeg error: {}", error_msg));
    }

    Ok(thumbnail_path)
}

/// Formatos que `image` decodifica nativo.
const IMAGE_EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "gif", "webp", "bmp", "tiff"];

/// Fotos de celular: contenedor HEIF (HEIC) y su variante AV1 (AVIF). Las
/// decodifica libheif en [`decode_heif`].
const HEIF_EXTENSIONS: &[&str] = &["heic", "heif", "avif"];

/// RAW de cámara cuyo preview embebido saca rawler en [`decode_raw_preview`].
const RAW_EXTENSIONS: &[&str] = &["dng", "cr2", "nef", "arw"];

pub fn is_image(path: &Path) -> bool {
    matches!(
        ext_lower(path),
        Some(ext) if IMAGE_EXTENSIONS.contains(&ext.as_str())
            || HEIF_EXTENSIONS.contains(&ext.as_str())
            || RAW_EXTENSIONS.contains(&ext.as_str())
    )
}

pub fn is_video(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|ext| ext.to_str())
            .map(|s| s.to_lowercase()),
        Some(ext) if matches!(ext.as_str(), "mp4" | "mkv" | "webm" | "avi" | "mov" | "flv" | "wmv" | "m4v" | "3gp" | "ogv")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export::test_support::jpeg_con_orientacion;
    use image::{DynamicImage, ImageBuffer, Rgb};

    /// Carpeta temporal única por prueba; se borra al soltarla.
    struct Temp(PathBuf);

    impl Temp {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "vasak-gallery-thumb-{}-{}-{}",
                name,
                std::process::id(),
                fxhash::hash64(name)
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Temp(dir)
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Guarda un PNG con un gradiente horizontal que oscurece hacia la derecha
    /// (`invertido` lo da vuelta: aclara hacia la derecha).
    fn guardar(dir: &Path, name: &str, w: u32, h: u32, invertido: bool) -> PathBuf {
        let img = ImageBuffer::from_fn(w, h, |x, y| {
            let fx = if invertido { x } else { w - 1 - x } as f32 / w as f32;
            let v = (30.0 + 190.0 * fx + (y % 7) as f32) as u8;
            Rgb([v, v, v])
        });
        let path = dir.join(name);
        DynamicImage::ImageRgb8(img).save(&path).unwrap();
        path
    }

    #[test]
    fn genera_la_miniatura_en_disco_y_un_hash_no_nulo() {
        let tmp = Temp::new("genera");
        let original = guardar(&tmp.0, "a.png", 400, 300, false);
        let thumbs = tmp.0.join("cache").join("thumbnails");

        let huella = generate_image_thumbnail_in(&original, &thumbs).unwrap();

        assert!(huella.thumbnail_path.exists());
        assert!(huella.thumbnail_path.starts_with(&thumbs));
        assert_ne!(huella.phash, 0);
        let miniatura = image::open(&huella.thumbnail_path).unwrap();
        assert_eq!(miniatura.width(), THUMBNAIL_SIZE);
        assert_eq!(miniatura.height(), 150);
    }

    #[test]
    fn una_imagen_vertical_se_achica_por_el_lado_largo() {
        let tmp = Temp::new("vertical");
        let original = guardar(&tmp.0, "v.png", 300, 600, false);

        let huella = generate_image_thumbnail_in(&original, &tmp.0.join("t")).unwrap();

        let miniatura = image::open(&huella.thumbnail_path).unwrap();
        assert_eq!(miniatura.height(), THUMBNAIL_SIZE);
        assert_eq!(miniatura.width(), 100);
    }

    #[test]
    fn con_la_miniatura_ya_hecha_se_reusa_y_da_el_mismo_hash() {
        let tmp = Temp::new("reuso");
        let original = guardar(&tmp.0, "a.png", 400, 300, false);
        let thumbs = tmp.0.join("t");

        let primera = generate_image_thumbnail_in(&original, &thumbs).unwrap();
        // Si se reusa la miniatura, el original ya no hace falta.
        std::fs::remove_file(&original).unwrap();
        let segunda = generate_image_thumbnail_in(&original, &thumbs).unwrap();

        assert_eq!(primera.thumbnail_path, segunda.thumbnail_path);
        assert_eq!(primera.phash, segunda.phash);
    }

    #[test]
    fn imagenes_distintas_dan_miniaturas_y_hashes_distintos() {
        let tmp = Temp::new("distintas");
        let a = guardar(&tmp.0, "a.png", 400, 300, false);
        let b = guardar(&tmp.0, "b.png", 400, 300, true);
        let thumbs = tmp.0.join("t");

        let ha = generate_image_thumbnail_in(&a, &thumbs).unwrap();
        let hb = generate_image_thumbnail_in(&b, &thumbs).unwrap();

        assert_ne!(ha.thumbnail_path, hb.thumbnail_path);
        assert_ne!(ha.phash, hb.phash);
    }

    #[test]
    fn una_imagen_ilegible_da_error_y_no_deja_miniatura() {
        let tmp = Temp::new("ilegible");
        let rota = tmp.0.join("rota.png");
        std::fs::write(&rota, b"no soy una imagen").unwrap();
        let thumbs = tmp.0.join("t");

        assert!(generate_image_thumbnail_in(&rota, &thumbs).is_err());
        assert!(generate_image_thumbnail_in(&tmp.0.join("falta.png"), &thumbs).is_err());
        assert_eq!(std::fs::read_dir(&thumbs).unwrap().count(), 0);
    }

    #[test]
    fn una_miniatura_corrupta_en_cache_se_regenera_desde_el_original() {
        let tmp = Temp::new("corrupta");
        let original = guardar(&tmp.0, "a.png", 100, 100, false);
        let thumbs = tmp.0.join("t");
        let buena = generate_image_thumbnail_in(&original, &thumbs).unwrap();
        std::fs::write(&buena.thumbnail_path, b"basura").unwrap();

        let huella = generate_image_thumbnail_in(&original, &thumbs).unwrap();

        assert_eq!(huella.thumbnail_path, buena.thumbnail_path);
        assert_ne!(huella.phash, 0);
        assert_eq!(huella.phash, buena.phash);
        // Y la miniatura en disco volvió a ser una imagen legible.
        assert!(image::open(&huella.thumbnail_path).is_ok());
    }

    #[test]
    fn miniatura_corrupta_y_original_ausente_da_error() {
        let tmp = Temp::new("corrupta-sin-original");
        let original = guardar(&tmp.0, "a.png", 100, 100, false);
        let thumbs = tmp.0.join("t");
        let huella = generate_image_thumbnail_in(&original, &thumbs).unwrap();
        std::fs::write(&huella.thumbnail_path, b"basura").unwrap();
        std::fs::remove_file(&original).unwrap();

        assert!(generate_image_thumbnail_in(&original, &thumbs).is_err());
    }

    #[test]
    fn el_guardado_no_deja_temporales_en_la_carpeta() {
        let tmp = Temp::new("atomico");
        let original = guardar(&tmp.0, "a.png", 100, 100, false);
        let thumbs = tmp.0.join("t");
        let huella = generate_image_thumbnail_in(&original, &thumbs).unwrap();

        let nombres: Vec<_> = std::fs::read_dir(&thumbs)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        assert_eq!(nombres, vec![huella.thumbnail_path]);
    }

    #[test]
    fn reconoce_imagenes_y_videos_por_extension() {
        assert!(is_image(Path::new("/x/a.JPG")));
        assert!(!is_image(Path::new("/x/a.mp4")));
        assert!(is_video(Path::new("/x/a.MKV")));
        assert!(!is_video(Path::new("/x/a.png")));
    }

    #[test]
    fn reconoce_los_formatos_de_celular_y_de_camara() {
        for ext in ["heic", "heif", "avif", "dng", "cr2", "nef", "arw"] {
            assert!(is_image(Path::new(&format!("/x/a.{ext}"))), "{ext}");
            assert!(
                is_image(Path::new(&format!("/x/a.{}", ext.to_uppercase()))),
                "{ext} en mayúsculas"
            );
        }
        assert!(!is_image(Path::new("/x/a.txt")));
        assert!(!is_image(Path::new("/x/a.mp4")));
        assert!(!is_video(Path::new("/x/a.heic")));
    }

    fn fixture(name: &str) -> PathBuf {
        PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures")).join(name)
    }

    /// Las fotos de celular y de cámara llegan a la misma tubería que un JPEG:
    /// miniatura de 200 px por el lado largo y el hash perceptual de la imagen
    /// realmente decodificada. Los fixtures son seis bloques de colores con luma
    /// asimétrica en las dos direcciones, así que el hash tiene bits de los dos
    /// signos y un intercambio de canales (R y B) lo mueve: un hash que no
    /// coincide delata una decodificación equivocada, no sólo una que falla.
    fn comprueba_miniatura_de_fixture(name: &str, test: &str, phash: u64) {
        let tmp = Temp::new(test);
        let thumbs = tmp.0.join("t");

        let huella = generate_image_thumbnail_in(&fixture(name), &thumbs)
            .unwrap_or_else(|e| panic!("{name} no se pudo decodificar: {e}"));

        assert!(huella.thumbnail_path.exists());
        assert_eq!(huella.phash, phash, "{name}: phash {:#x}", huella.phash);
        let miniatura = image::open(&huella.thumbnail_path).unwrap();
        assert_eq!(
            (miniatura.width(), miniatura.height()),
            (THUMBNAIL_SIZE, 150),
            "{name}"
        );
    }

    /// Escribe `bytes` en `nombre` dentro de un temporal y comprueba que generar
    /// la miniatura da error y no deja nada en la carpeta de miniaturas.
    fn error_sin_miniatura(test: &str, nombre: &str, bytes: &[u8]) -> String {
        let tmp = Temp::new(test);
        let original = tmp.0.join(nombre);
        std::fs::write(&original, bytes).unwrap();
        let thumbs = tmp.0.join("t");

        let error = generate_image_thumbnail_in(&original, &thumbs)
            .err()
            .expect("tenía que fallar");

        assert_eq!(std::fs::read_dir(&thumbs).unwrap().count(), 0);
        error
    }

    #[test]
    fn un_heic_con_bytes_basura_da_error_y_no_deja_miniatura() {
        let error = error_sin_miniatura("heic-basura", "rota.heic", b"no soy un heic");
        assert!(error.contains("HEIF"), "{error}");
    }

    #[test]
    fn un_dng_con_bytes_basura_da_error_y_no_deja_miniatura() {
        let error = error_sin_miniatura("dng-basura", "rota.dng", b"no soy un dng");
        assert!(error.contains("RAW"), "{error}");
    }

    #[test]
    fn un_dng_con_solo_la_miniatura_en_el_ifd_raiz_genera_su_miniatura() {
        comprueba_miniatura_de_fixture(
            "sample-thumb-only.dng",
            "dng-solo-miniatura",
            0x7e7e_7e7e_7070_7070,
        );
    }

    #[test]
    fn un_dng_valido_sin_preview_embebido_da_error() {
        let tmp = Temp::new("dng-sin-preview");
        let thumbs = tmp.0.join("t");

        let error = generate_image_thumbnail_in(&fixture("sample-no-preview.dng"), &thumbs)
            .err()
            .expect("tenía que fallar");

        assert!(error.contains("RAW sin imagen embebida"), "{error}");
        assert_eq!(std::fs::read_dir(&thumbs).unwrap().count(), 0);
    }

    #[test]
    fn una_foto_heic_genera_su_miniatura() {
        comprueba_miniatura_de_fixture("sample.heic", "heic", 0x7e7e_7e7e_7070_7070);
    }

    #[test]
    fn una_imagen_avif_genera_su_miniatura() {
        comprueba_miniatura_de_fixture("sample.avif", "avif", 0x7e7e_7e7e_7070_7070);
    }

    #[test]
    fn un_raw_dng_genera_su_miniatura_desde_el_preview_embebido() {
        comprueba_miniatura_de_fixture("sample.dng", "dng", 0x7e7e_7e7e_7070_7070);
    }

    /// Un patrón de bloques con estructura en las dos direcciones, hecho con
    /// enteros para que sea idéntico en cualquier máquina. A diferencia del
    /// degradé de `guardar`, da un hash con bits de los dos signos: un cambio
    /// de píxeles en la miniatura mueve el hash.
    fn patron(w: u32, h: u32) -> DynamicImage {
        DynamicImage::ImageRgb8(ImageBuffer::from_fn(w, h, |x, y| {
            let bloque = ((x / 37) * 53 + (y / 29) * 97) % 211;
            let r = (bloque + x / 5) as u8;
            let g = (bloque * 2 + y / 3) as u8;
            let b = ((x * y) / 400) as u8;
            Rgb([r, g, b])
        }))
    }

    /// Guarda del salto de `image` 0.24 a 0.25: la miniatura de cada formato
    /// ya soportado tiene que seguir saliendo igual. Si un cambio de la
    /// biblioteca altera tamaño o píxeles, el hash dorado lo delata.
    #[test]
    fn las_miniaturas_de_los_formatos_ya_soportados_no_cambian() {
        let dorados: [(&str, u64); 6] = [
            ("jpg", 0xcc32_4929_2929_2964),
            ("png", 0xcc32_4929_2929_2964),
            ("webp", 0xcc32_4929_2929_2964),
            ("gif", 0xcc32_4929_2929_2964),
            ("bmp", 0xcc32_4929_2929_2964),
            ("tiff", 0xcc32_4929_2929_2964),
        ];
        let tmp = Temp::new("dorados");
        let thumbs = tmp.0.join("t");
        for (ext, esperado) in dorados {
            let original = tmp.0.join(format!("a.{ext}"));
            patron(400, 300).save(&original).unwrap();
            let huella = generate_image_thumbnail_in(&original, &thumbs)
                .unwrap_or_else(|e| panic!("{ext}: {e}"));
            let miniatura = image::open(&huella.thumbnail_path).unwrap();
            assert_eq!(
                (miniatura.width(), miniatura.height()),
                (THUMBNAIL_SIZE, 150),
                "{ext}"
            );
            assert_eq!(huella.phash, esperado, "{ext}: phash {:#x}", huella.phash);
        }
    }

    #[test]
    fn la_miniatura_se_nombra_por_la_ruta_y_no_por_el_contenido() {
        let dir = Path::new("/cache/thumbs");
        let a = thumbnail_path_for(Path::new("/fotos/a.jpg"), dir);
        // Misma ruta, mismo nombre (aunque el contenido cambie).
        assert_eq!(a, thumbnail_path_for(Path::new("/fotos/a.jpg"), dir));
        // Otra ruta, otro nombre.
        assert_ne!(a, thumbnail_path_for(Path::new("/fotos/b.jpg"), dir));
        assert_eq!(a.parent(), Some(dir));
        assert_eq!(a.extension().and_then(|e| e.to_str()), Some("jpg"));
    }

    #[test]
    fn regenerar_refleja_la_edicion_in_situ_y_generar_reusa_la_miniatura_vieja() {
        // La causa raíz del bug: la miniatura se cachea por ruta, así que
        // `generate_*` devuelve la vieja tras una edición in situ; sólo el camino
        // forzado la refleja.
        let tmp = Temp::new("regenerar");
        let foto = guardar(&tmp.0, "a.png", 200, 150, false);
        let thumbs = tmp.0.join("thumbs");
        let vieja = generate_image_thumbnail_in(&foto, &thumbs).unwrap();

        // Edición in situ: mismo path, contenido invertido.
        guardar(&tmp.0, "a.png", 200, 150, true);
        let reusada = generate_image_thumbnail_in(&foto, &thumbs).unwrap();
        assert_eq!(reusada.phash, vieja.phash, "generate reusa la cacheada");

        let nueva = regenerate_image_thumbnail_in(&foto, &thumbs).unwrap();
        assert_eq!(nueva.thumbnail_path, vieja.thumbnail_path);
        assert_ne!(
            nueva.phash, vieja.phash,
            "regenerate rehace desde el original"
        );
        // Y lo cacheado ahora es lo nuevo.
        let tras = generate_image_thumbnail_in(&foto, &thumbs).unwrap();
        assert_eq!(tras.phash, nueva.phash);
    }

    #[test]
    fn una_regeneracion_fallida_conserva_la_miniatura_previa() {
        let tmp = Temp::new("regenerar-falla");
        let foto = guardar(&tmp.0, "a.png", 200, 150, false);
        let thumbs = tmp.0.join("thumbs");
        let previa = generate_image_thumbnail_in(&foto, &thumbs).unwrap();
        let bytes = std::fs::read(&previa.thumbnail_path).unwrap();

        // El original se vuelve ilegible.
        std::fs::write(&foto, b"ya no es una imagen").unwrap();

        assert!(regenerate_image_thumbnail_in(&foto, &thumbs).is_err());
        assert_eq!(std::fs::read(&previa.thumbnail_path).unwrap(), bytes);
    }

    #[test]
    fn decodificar_orientado_sin_exif_da_la_misma_imagen_que_decodificar() {
        let tmp = Temp::new("orientado-png");
        let foto = guardar(&tmp.0, "a.png", 40, 20, false);

        let plana = decode_image(&foto).unwrap();
        let orientada = decode_image_oriented(&foto).unwrap();

        assert_eq!(
            (orientada.width(), orientada.height()),
            (plana.width(), plana.height())
        );
        assert_eq!(orientada.to_rgb8().as_raw(), plana.to_rgb8().as_raw());
    }

    #[test]
    fn decodificar_orientado_aplica_la_orientacion_exif_de_un_jpeg() {
        let tmp = Temp::new("orientado-jpeg");
        let base = guardar(&tmp.0, "base.png", 40, 20, false);
        let jpg = tmp.0.join("o.jpg");
        DynamicImage::ImageRgb8(image::open(&base).unwrap().to_rgb8())
            .save(&jpg)
            .unwrap();
        let con_exif = jpeg_con_orientacion(&std::fs::read(&jpg).unwrap(), 6);
        std::fs::write(&jpg, con_exif).unwrap();

        let plana = decode_image(&jpg).unwrap();
        let orientada = decode_image_oriented(&jpg).unwrap();

        assert_eq!((plana.width(), plana.height()), (40, 20));
        assert_eq!((orientada.width(), orientada.height()), (20, 40));
    }

    #[test]
    fn el_tope_de_asignacion_rechaza_una_imagen_cuyo_buffer_lo_supera() {
        let tmp = Temp::new("tope-asignacion");
        let foto = guardar(&tmp.0, "chica.png", 4, 4, false);

        // El buffer decodificado de 4×4 RGB ocupa 48 bytes: un tope de 10 lo rechaza.
        let err = decode_standard_oriented_capped(&foto, 10).unwrap_err();
        assert!(
            err.contains("supera el límite"),
            "mensaje inesperado: {err}"
        );

        // Con un tope generoso, la misma imagen se decodifica bien.
        let img = decode_standard_oriented_capped(&foto, 512 * 1024 * 1024).unwrap();
        assert_eq!((img.width(), img.height()), (4, 4));
    }
}
