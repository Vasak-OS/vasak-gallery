use crate::indexer::phash;
use std::path::{Path, PathBuf};
use std::process::Command;

const THUMBNAIL_SIZE: u32 = 200;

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

pub fn generate_image_thumbnail(image_path: &Path) -> Result<ImageFingerprint, String> {
    let thumbnails_dir = get_thumbnails_dir()?;
    std::fs::create_dir_all(&thumbnails_dir)
        .map_err(|e| format!("Error creating thumbnails dir: {}", e))?;

    let hash = format!(
        "{:x}",
        fxhash::hash64(image_path.to_string_lossy().as_ref())
    );
    let thumbnail_path = thumbnails_dir.join(format!("{}.jpg", hash));

    // Si la miniatura ya está en disco no se rehace (es lo caro), pero igual se
    // necesita el hash perceptual: se calcula desde la miniatura ya guardada,
    // que es chica y barata de abrir, en vez de volver a decodificar el
    // original. Así el hash sale siempre de la miniatura, de forma consistente.
    if thumbnail_path.exists() {
        let thumbnail = image::open(&thumbnail_path).map_err(|e| {
            format!(
                "Error reading thumbnail '{}': {}",
                thumbnail_path.display(),
                e
            )
        })?;
        return Ok(ImageFingerprint {
            phash: phash::dhash(&thumbnail),
            thumbnail_path,
        });
    }

    let img = image::open(image_path)
        .map_err(|e| format!("Error reading image '{}': {}", image_path.display(), e))?
        .to_rgb8();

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

    thumbnail
        .save_with_format(&thumbnail_path, image::ImageFormat::Jpeg)
        .map_err(|e| format!("Error saving thumbnail: {}", e))?;

    // El hash sale de la miniatura recién generada, la misma imagen que se
    // guardó, sin reabrir nada.
    let phash = phash::dhash(&image::DynamicImage::ImageRgb8(thumbnail));

    Ok(ImageFingerprint {
        thumbnail_path,
        phash,
    })
}

pub fn generate_video_thumbnail(video_path: &Path) -> Result<PathBuf, String> {
    let thumbnails_dir = get_thumbnails_dir()?;
    std::fs::create_dir_all(&thumbnails_dir)
        .map_err(|e| format!("Error creating thumbnails dir: {}", e))?;

    let hash = format!(
        "{:x}",
        fxhash::hash64(video_path.to_string_lossy().as_ref())
    );
    let thumbnail_path = thumbnails_dir.join(format!("{}.jpg", hash));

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

const IMAGE_EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "gif", "webp", "bmp", "tiff"];

pub fn is_image(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|ext| ext.to_str())
            .map(|s| s.to_lowercase()),
        Some(ext) if IMAGE_EXTENSIONS.contains(&ext.as_str())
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
