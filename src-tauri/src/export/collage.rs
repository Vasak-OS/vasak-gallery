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
/// guarda el JPEG. Devuelve la ruta del archivo.
///
/// Cada foto sale del **original decodificado con su orientación EXIF**, no de la
/// miniatura cacheada (200 px, en la orientación del sensor): así el collage usa
/// la región, la orientación y la resolución correctas, iguales a las del visor y
/// al original editado. La edición no destructiva se aplica sobre esa imagen
/// orientada. Un video no se edita y no lo decodifica `image`, así que cae a su
/// miniatura (póster) cacheada.
pub fn write(
    destination: &Path,
    columns: Option<u32>,
    resolved: &[Resolved],
) -> Result<PathBuf, String> {
    let mut images: Vec<DynamicImage> = Vec::with_capacity(resolved.len());
    for entry in resolved {
        let img = if entry.is_video() {
            image::open(&entry.thumbnail)
                .map_err(|e| format!("No se pudo abrir la miniatura: {e}"))?
        } else {
            crate::indexer::thumbnail::decode_image_oriented(Path::new(&entry.item.original_path))?
        };
        images.push(entry.apply_edits(img));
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

#[cfg(test)]
mod tests {
    use super::super::test_support::*;
    use super::*;

    const ROJO: [u8; 3] = [255, 0, 0];
    const AZUL: [u8; 3] = [0, 0, 255];

    fn params(columns: u32) -> CollageParams {
        CollageParams {
            columns,
            cell: 100,
            gap: 10,
            padding: 20,
        }
    }

    fn centro(layout: &Layout, i: usize) -> (u32, u32) {
        let c = layout.cells[i];
        (c.x + c.size / 2, c.y + c.size / 2)
    }

    // --- for_count ---

    #[test]
    fn sin_columnas_la_grilla_es_lo_mas_cuadrada_posible() {
        assert_eq!(CollageParams::for_count(1, None).columns, 1);
        assert_eq!(CollageParams::for_count(2, None).columns, 2);
        assert_eq!(CollageParams::for_count(4, None).columns, 2);
        assert_eq!(CollageParams::for_count(5, None).columns, 3);
        assert_eq!(CollageParams::for_count(9, None).columns, 3);
        assert_eq!(CollageParams::for_count(10, None).columns, 4);
    }

    #[test]
    fn sin_columnas_la_grilla_se_acota_a_ocho() {
        assert_eq!(CollageParams::for_count(64, None).columns, 8);
        assert_eq!(CollageParams::for_count(1000, None).columns, 8);
    }

    #[test]
    fn con_columnas_pedidas_se_usan_acotadas_de_uno_a_ocho() {
        assert_eq!(CollageParams::for_count(100, Some(3)).columns, 3);
        assert_eq!(CollageParams::for_count(100, Some(8)).columns, 8);
        assert_eq!(CollageParams::for_count(100, Some(50)).columns, 8);
        assert_eq!(CollageParams::for_count(100, Some(1)).columns, 1);
    }

    #[test]
    fn cero_columnas_se_ignora_y_se_decide_sola() {
        assert_eq!(CollageParams::for_count(9, Some(0)).columns, 3);
    }

    #[test]
    fn for_count_con_cero_fotos_deja_una_columna() {
        assert_eq!(CollageParams::for_count(0, None).columns, 1);
    }

    // --- plan_layout ---

    #[test]
    fn una_foto_ocupa_una_celda_con_margen() {
        let l = plan_layout(1, &params(2));
        assert_eq!(
            l.cells,
            vec![Cell {
                x: 20,
                y: 20,
                size: 100
            }]
        );
        assert_eq!((l.width, l.height), (140, 140));
    }

    #[test]
    fn tres_fotos_en_dos_columnas_dejan_la_ultima_fila_incompleta() {
        let l = plan_layout(3, &params(2));
        assert_eq!(l.cells.len(), 3);
        assert_eq!((l.cells[0].x, l.cells[0].y), (20, 20));
        assert_eq!((l.cells[1].x, l.cells[1].y), (130, 20));
        assert_eq!((l.cells[2].x, l.cells[2].y), (20, 130));
        // 2 columnas: 20*2 + 2*100 + 10 = 250; 2 filas: igual.
        assert_eq!((l.width, l.height), (250, 250));
    }

    #[test]
    fn cuatro_fotos_en_dos_columnas_llenan_la_grilla() {
        let l = plan_layout(4, &params(2));
        let pos: Vec<(u32, u32)> = l.cells.iter().map(|c| (c.x, c.y)).collect();
        assert_eq!(pos, vec![(20, 20), (130, 20), (20, 130), (130, 130)]);
        assert_eq!((l.width, l.height), (250, 250));
    }

    #[test]
    fn cinco_fotos_en_tres_columnas_usan_dos_filas() {
        let l = plan_layout(5, &params(3));
        let pos: Vec<(u32, u32)> = l.cells.iter().map(|c| (c.x, c.y)).collect();
        assert_eq!(
            pos,
            vec![(20, 20), (130, 20), (240, 20), (20, 130), (130, 130)]
        );
        // 3 columnas: 40 + 300 + 20 = 360; 2 filas: 40 + 200 + 10 = 250.
        assert_eq!((l.width, l.height), (360, 250));
    }

    #[test]
    fn el_ancho_usa_solo_las_columnas_realmente_ocupadas() {
        // 2 fotos con 4 columnas: ancho de 2 celdas, no de 4.
        let l = plan_layout(2, &params(4));
        assert_eq!(l.width, 20 * 2 + 2 * 100 + 10);
        assert_eq!(l.height, 20 * 2 + 100);
    }

    #[test]
    fn la_altura_sale_de_las_filas_con_techo() {
        let p = params(3);
        assert_eq!(plan_layout(3, &p).height, 140); // 1 fila
        assert_eq!(plan_layout(4, &p).height, 250); // 2 filas
        assert_eq!(plan_layout(7, &p).height, 360); // 3 filas
    }

    #[test]
    fn cero_fotos_no_tiene_celdas_y_el_lienzo_es_solo_margen() {
        let l = plan_layout(0, &params(3));
        assert!(l.cells.is_empty());
        assert_eq!((l.width, l.height), (40, 40));
    }

    #[test]
    fn plan_layout_tiene_una_celda_por_foto_y_ninguna_se_sale_del_lienzo() {
        for cols in 1..=8 {
            for count in 0..=30usize {
                let p = params(cols);
                let l = plan_layout(count, &p);
                assert_eq!(l.cells.len(), count, "count={count} cols={cols}");
                for c in &l.cells {
                    assert!(
                        c.x + c.size + p.padding <= l.width,
                        "x fuera: count={count} cols={cols}"
                    );
                    assert!(
                        c.y + c.size + p.padding <= l.height,
                        "y fuera: count={count} cols={cols}"
                    );
                }
            }
        }
    }

    #[test]
    fn plan_layout_con_cero_columnas_se_trata_como_una() {
        let l = plan_layout(3, &params(0));
        assert_eq!(l.cells.len(), 3);
        assert!(l.cells.iter().all(|c| c.x == 20));
    }

    // --- fit_cover ---

    #[test]
    fn fit_cover_devuelve_exactamente_el_cuadrado_pedido() {
        for (w, h) in [(200, 100), (100, 200), (50, 50), (10, 400), (7, 5)] {
            let out = fit_cover(&solida(w, h, ROJO), 64);
            assert_eq!(out.dimensions(), (64, 64), "origen {w}x{h}");
        }
    }

    #[test]
    fn fit_cover_recorta_centrado_sin_deformar() {
        // Apaisada: mitad izquierda roja, mitad derecha azul. El recorte
        // centrado a un cuadrado conserva ambas mitades.
        let img = DynamicImage::ImageRgb8(image::ImageBuffer::from_fn(200, 100, |x, _| {
            if x < 100 {
                Rgb(ROJO)
            } else {
                Rgb(AZUL)
            }
        }));
        let out = fit_cover(&img, 100);
        assert_eq!(out.get_pixel(5, 50).0, ROJO);
        assert_eq!(out.get_pixel(94, 50).0, AZUL);
    }

    #[test]
    fn fit_cover_amplia_una_imagen_mas_chica_que_la_celda() {
        let out = fit_cover(&solida(4, 4, AZUL), 32);
        assert_eq!(out.dimensions(), (32, 32));
        assert_eq!(out.get_pixel(16, 16).0, AZUL);
    }

    // --- compose ---

    #[test]
    fn compose_pinta_cada_foto_en_su_celda() {
        let imgs = [solida(80, 60, ROJO), solida(60, 80, AZUL)];
        let l = plan_layout(2, &params(2));
        let lienzo = compose(&imgs, &l);

        assert_eq!(lienzo.dimensions(), (l.width, l.height));
        let (x0, y0) = centro(&l, 0);
        let (x1, y1) = centro(&l, 1);
        assert_eq!(lienzo.get_pixel(x0, y0).0, ROJO);
        assert_eq!(lienzo.get_pixel(x1, y1).0, AZUL);
    }

    #[test]
    fn compose_deja_el_margen_y_la_separacion_en_blanco() {
        let imgs = [solida(80, 80, ROJO), solida(80, 80, AZUL)];
        let l = plan_layout(2, &params(2));
        let lienzo = compose(&imgs, &l);
        // Esquina (margen) y franja entre las dos celdas (separación de 10px).
        assert_eq!(lienzo.get_pixel(0, 0).0, [255, 255, 255]);
        assert_eq!(
            lienzo.get_pixel(l.width - 1, l.height - 1).0,
            [255, 255, 255]
        );
        assert_eq!(lienzo.get_pixel(125, 70).0, [255, 255, 255]);
    }

    #[test]
    fn compose_con_menos_imagenes_que_celdas_deja_el_fondo_blanco() {
        let imgs = [solida(50, 50, ROJO)];
        // El plan es de 4 celdas; sólo hay una imagen.
        let l = plan_layout(4, &params(2));
        let lienzo = compose(&imgs, &l);

        let (x0, y0) = centro(&l, 0);
        assert_eq!(lienzo.get_pixel(x0, y0).0, ROJO);
        for i in 1..4 {
            let (x, y) = centro(&l, i);
            assert_eq!(lienzo.get_pixel(x, y).0, [255, 255, 255], "celda {i}");
        }
    }

    #[test]
    fn compose_con_mas_imagenes_que_celdas_ignora_las_de_mas() {
        let imgs = [solida(50, 50, ROJO), solida(50, 50, AZUL)];
        let l = plan_layout(1, &params(1));
        let lienzo = compose(&imgs, &l);
        assert_eq!(lienzo.dimensions(), (140, 140));
        let (x, y) = centro(&l, 0);
        assert_eq!(lienzo.get_pixel(x, y).0, ROJO);
    }

    #[test]
    fn compose_sin_nada_devuelve_un_lienzo_valido() {
        let lienzo = compose(&[], &plan_layout(0, &params(2)));
        assert!(lienzo.width() >= 1 && lienzo.height() >= 1);
    }

    // --- encode_jpeg ---

    #[test]
    fn encode_jpeg_produce_bytes_que_se_vuelven_a_abrir_con_las_mismas_dimensiones() {
        let lienzo = RgbImage::from_pixel(120, 80, Rgb(ROJO));
        let bytes = encode_jpeg(&lienzo, 90).unwrap();
        assert_eq!(&bytes[..2], &[0xFF, 0xD8], "falta la firma JPEG");
        let vuelta = image::load_from_memory(&bytes).unwrap();
        assert_eq!((vuelta.width(), vuelta.height()), (120, 80));
    }

    // --- nombres y write ---

    #[test]
    fn el_archivo_del_collage_lleva_el_instante() {
        assert_eq!(
            collage_file_name("20240501-123000"),
            "collage-20240501-123000.jpg"
        );
    }

    #[test]
    fn write_guarda_un_jpeg_abrible_con_la_grilla_esperada() {
        let fotos = Temp::new("collage-fotos");
        let destino = Temp::new("collage-destino");
        let o1 = guardar_solida(fotos.path(), "1.jpg", 60, 40, ROJO);
        let o2 = guardar_solida(fotos.path(), "2.jpg", 40, 60, AZUL);
        let o3 = guardar_solida(fotos.path(), "3.jpg", 50, 50, ROJO);
        // La miniatura ya no se lee para una foto: sale del original.
        let t = Path::new("/no/existe/miniatura.jpg");
        let resueltas = vec![
            resuelta(&o1, t, "2024-05-01", None),
            resuelta(&o2, t, "2024-05-01", None),
            resuelta(&o3, t, "2024-05-01", None),
        ];

        let salida = write(destino.path(), Some(2), &resueltas).unwrap();
        assert_eq!(salida.parent().unwrap(), destino.path());
        assert!(salida
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("collage-"));

        let img = image::open(&salida).unwrap();
        let esperado = plan_layout(3, &CollageParams::for_count(3, Some(2)));
        assert_eq!(
            (img.width(), img.height()),
            (esperado.width, esperado.height)
        );
    }

    #[test]
    fn write_falla_con_mensaje_si_el_original_no_se_puede_abrir() {
        let destino = Temp::new("collage-falla");
        let r = resuelta(
            Path::new("/no/existe/original.jpg"),
            Path::new("/no/importa/miniatura.jpg"),
            "2024-05-01",
            None,
        );
        let err = write(destino.path(), None, &[r]).unwrap_err();
        assert!(
            err.contains("/no/existe/original.jpg"),
            "mensaje inesperado: {err}"
        );
    }

    #[test]
    fn write_de_un_video_sin_miniatura_falla_con_mensaje() {
        let destino = Temp::new("collage-video-falla");
        let mut r = resuelta(
            Path::new("/no/importa/clip.mp4"),
            Path::new("/no/existe/poster.jpg"),
            "2024-05-01",
            None,
        );
        r.item.media_type = "video".to_string();
        let err = write(destino.path(), None, &[r]).unwrap_err();
        assert!(err.contains("miniatura"), "mensaje inesperado: {err}");
    }

    #[test]
    fn write_de_un_video_usa_su_miniatura_cacheada() {
        let fotos = Temp::new("collage-video-fotos");
        let destino = Temp::new("collage-video-destino");
        let poster = guardar_solida(fotos.path(), "poster.jpg", 64, 36, ROJO);
        let mut r = resuelta(
            Path::new("/no/importa/clip.mp4"),
            &poster,
            "2024-05-01",
            None,
        );
        r.item.media_type = "video".to_string();

        let salida = write(destino.path(), None, &[r]).unwrap();
        let img = image::open(salida).unwrap().to_rgb8();
        let c = plan_layout(1, &CollageParams::for_count(1, None)).cells[0];
        let p = img.get_pixel(c.x + c.size / 2, c.y + c.size / 2).0;
        assert!(
            p[0] > 200 && p[1] < 60 && p[2] < 60,
            "no es el póster: {p:?}"
        );
    }

    #[test]
    fn el_collage_compone_el_original_orientado_y_no_la_miniatura_del_sensor() {
        let fotos = Temp::new("collage-orient-fotos");
        let destino = Temp::new("collage-orient-destino");
        let original = original_con_mitades_orientado(fotos.path(), "sensor.jpg");
        // Miniatura cacheada: orientación del sensor (apaisada), rojo a la izquierda.
        let thumb = fotos.path().join("t.jpg");
        DynamicImage::ImageRgb8(image::ImageBuffer::from_fn(40, 20, |x, _| {
            if x < 20 {
                Rgb(ROJO)
            } else {
                Rgb(AZUL)
            }
        }))
        .save(&thumb)
        .unwrap();
        let r = resuelta(&original, &thumb, "2024-05-01", None);

        let salida = write(destino.path(), None, &[r]).unwrap();
        let img = image::open(salida).unwrap().to_rgb8();
        let c = plan_layout(1, &CollageParams::for_count(1, None)).cells[0];

        // Orientado (retrato): rojo arriba, azul abajo, a la misma columna. Con la
        // miniatura del sensor sería rojo a la izquierda y azul a la derecha, y
        // abajo-izquierda sería rojo.
        let x = c.x + c.size / 4;
        let arriba = img.get_pixel(x, c.y + c.size / 8).0;
        let abajo = img.get_pixel(x, c.y + c.size * 7 / 8).0;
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
    fn el_collage_recorta_la_region_del_original_orientado() {
        use crate::indexer::edits::CropRect;
        let fotos = Temp::new("collage-crop-fotos");
        let destino = Temp::new("collage-crop-destino");
        let original = original_con_mitades_orientado(fotos.path(), "sensor.jpg");
        let thumb = guardar_solida(fotos.path(), "t.jpg", 40, 20, ROJO);
        let mut r = resuelta(&original, &thumb, "2024-05-01", None);
        // Mitad de abajo del retrato orientado: el azul. Sobre la miniatura del
        // sensor, "abajo" sería la mitad inferior de una apaisada (roja).
        r.edits.crop = Some(CropRect {
            left: 0.0,
            top: 0.5,
            right: 1.0,
            bottom: 1.0,
        });

        let salida = write(destino.path(), None, &[r]).unwrap();
        let img = image::open(salida).unwrap().to_rgb8();
        let c = plan_layout(1, &CollageParams::for_count(1, None)).cells[0];
        let p = img.get_pixel(c.x + c.size / 2, c.y + c.size / 2).0;
        assert!(p[2] > 200 && p[0] < 60, "el recorte no es azul: {p:?}");
    }
}
