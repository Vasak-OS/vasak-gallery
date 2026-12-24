//! El collage: las fotos compuestas en una grilla, en una sola imagen.
//!
//! [`plan_layout`] es **pura** y es sólo aritmética: dado el número de fotos y
//! los parámetros (columnas, tamaño de celda, separación, margen), devuelve el
//! tamaño del lienzo y el rectángulo de cada celda. [`compose`] también es pura:
//! toma las imágenes ya decodificadas y el plan, y devuelve el lienzo con cada
//! foto recortada para llenar su celda (recorte centrado, sin deformar).
//! [`write`] hace el I/O: abre las miniaturas, compone y guarda el JPEG.

use super::Resolved;
use image::{DynamicImage, Rgb, RgbImage};
use std::path::{Path, PathBuf};

/// El fondo del collage: blanco. Las celdas lo tapan; se ve sólo en el margen y
/// la separación.
const BACKGROUND: Rgb<u8> = Rgb([255, 255, 255]);

/// Parámetros de armado del collage. Todos en píxeles salvo `columns`.
#[derive(Debug, Clone, Copy)]
pub struct CollageParams {
    pub columns: u32,
    pub cell: u32,
    pub gap: u32,
    pub padding: u32,
}

impl CollageParams {
    /// Parámetros por omisión para `count` fotos: si no se pidieron columnas, se
    /// toma una grilla lo más cuadrada posible (`ceil(sqrt(n))`), acotada a
    /// 1..=8. Celda, separación y margen fijos y razonables para compartir.
    pub fn for_count(count: usize, columns: Option<u32>) -> Self {
        let columns = columns
            .filter(|&c| c > 0)
            .unwrap_or_else(|| (count as f64).sqrt().ceil() as u32)
            .clamp(1, 8);
        CollageParams {
            columns,
            cell: 320,
            gap: 8,
            padding: 16,
        }
    }
}

/// El rectángulo de una celda en el lienzo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cell {
    pub x: u32,
    pub y: u32,
    pub size: u32,
}

/// El plan del collage: tamaño del lienzo y la celda de cada foto, en orden.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    pub width: u32,
    pub height: u32,
    pub cells: Vec<Cell>,
}

/// Calcula el plan para `count` fotos con `params`. Las celdas se llenan de
/// izquierda a derecha y de arriba abajo; la última fila puede quedar incompleta
/// (el lienzo igual reserva su alto, para que el margen inferior sea parejo).
pub fn plan_layout(count: usize, params: &CollageParams) -> Layout {
    let cols = params.columns.max(1);
    let rows = if count == 0 {
        0
    } else {
        (count as u32).div_ceil(cols)
    };

    let span = |n: u32| {
        // n celdas con (n-1) separaciones entre ellas, más los dos márgenes.
        if n == 0 {
            params.padding * 2
        } else {
            params.padding * 2 + n * params.cell + (n - 1) * params.gap
        }
    };

    // El ancho usa las columnas realmente ocupadas: con menos fotos que una fila,
    // no se deja ancho de más a la derecha.
    let used_cols = (count as u32).min(cols).max(if count == 0 { 0 } else { 1 });
    let width = span(used_cols);
    let height = span(rows);

    let mut cells = Vec::with_capacity(count);
    for i in 0..count as u32 {
        let row = i / cols;
        let col = i % cols;
        cells.push(Cell {
            x: params.padding + col * (params.cell + params.gap),
            y: params.padding + row * (params.cell + params.gap),
            size: params.cell,
        });
    }

    Layout {
        width,
        height,
        cells,
    }
}

/// Recorta y escala `img` para llenar un cuadrado de `size` px sin deformar:
/// escala por el lado más corto y recorta el excedente centrado (cover). Una
/// imagen más chica que la celda se amplía: el collage privilegia una grilla
/// pareja sobre la nitidez (ver el follow-up de alta resolución).
pub fn fit_cover(img: &DynamicImage, size: u32) -> RgbImage {
    let size = size.max(1);
    let (w, h) = (img.width().max(1), img.height().max(1));
    let scale = (size as f32 / w as f32).max(size as f32 / h as f32);
    let new_w = ((w as f32 * scale).round() as u32).max(size);
    let new_h = ((h as f32 * scale).round() as u32).max(size);

    let resized = image::imageops::resize(
        &img.to_rgb8(),
        new_w,
        new_h,
        image::imageops::FilterType::Lanczos3,
    );
    let off_x = (new_w - size) / 2;
    let off_y = (new_h - size) / 2;
    image::imageops::crop_imm(&resized, off_x, off_y, size, size).to_image()
}

/// Compone el collage: pinta el fondo y superpone cada imagen recortada a su
/// celda. Si llegan más imágenes que celdas, las de más se ignoran; si llegan
/// menos, las celdas sobrantes quedan con el fondo.
pub fn compose(images: &[DynamicImage], layout: &Layout) -> RgbImage {
    let mut canvas = RgbImage::from_pixel(layout.width.max(1), layout.height.max(1), BACKGROUND);
    for (img, cell) in images.iter().zip(layout.cells.iter()) {
        let tile = fit_cover(img, cell.size);
        image::imageops::overlay(&mut canvas, &tile, cell.x as i64, cell.y as i64);
    }
    canvas
}

/// Codifica una imagen RGB como JPEG con la calidad dada.
pub fn encode_jpeg(img: &RgbImage, quality: u8) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, quality);
    encoder
        .encode(
            img.as_raw(),
            img.width(),
            img.height(),
            image::ExtendedColorType::Rgb8,
        )
        .map_err(|e| format!("No se pudo codificar el collage: {e}"))?;
    Ok(bytes)
}

/// El nombre del archivo del collage dentro del destino, único por instante.
pub fn collage_file_name(now: &str) -> String {
    format!("collage-{now}.jpg")
}

/// Escribe el collage: abre la miniatura de cada foto, compone sobre la grilla y
/// guarda el JPEG. Devuelve la ruta del archivo. Usa las **miniaturas** (no los
/// originales) para no recalcular nada; la alta resolución desde el original es
/// un follow-up.
pub fn write(
    destination: &Path,
    columns: Option<u32>,
    resolved: &[Resolved],
) -> Result<PathBuf, String> {
    let mut images: Vec<DynamicImage> = Vec::with_capacity(resolved.len());
    for entry in resolved {
        let img = image::open(&entry.thumbnail)
            .map_err(|e| format!("No se pudo abrir la miniatura: {e}"))?;
        images.push(img);
    }

    let params = CollageParams::for_count(images.len(), columns);
    let layout = plan_layout(images.len(), &params);
    let canvas = compose(&images, &layout);
    let bytes = encode_jpeg(&canvas, 90)?;

    let now = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let output = destination.join(collage_file_name(&now));
    std::fs::write(&output, bytes).map_err(|e| format!("No se pudo guardar el collage: {e}"))?;
    Ok(output)
}
