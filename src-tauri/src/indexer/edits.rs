//! Edición no destructiva: recorte, rotación, enderezado y ajustes simples
//! (brillo, contraste, saturación) que **no tocan el archivo original**. Los
//! parámetros se guardan aparte, en el sidecar XMP (ver [`crate::indexer::xmp`]),
//! y se aplican al mostrar la foto (vista previa) y al exportarla.
//!
//! La lógica vive separada del I/O a propósito, igual que en `xmp.rs`: este
//! módulo sólo conoce [`EditSettings`] —el conjunto de parámetros— y cómo
//! aplicarlos a una imagen ya decodificada ([`EditSettings::apply`]). No lee ni
//! escribe archivos: eso lo hacen los comandos (persistir en el sidecar) y el
//! exportador (decodificar, aplicar, re-encodear).
//!
//! **El color se calcula con las mismas fórmulas que los filtros CSS**
//! (`brightness()`, `contrast()`, `saturate()`): así la vista previa del editor,
//! que las aplica por CSS sobre el `<img>`, y el render del exportador, que las
//! aplica acá sobre los píxeles, dan el mismo resultado. Si una se apartara de la
//! otra, la foto exportada no se parecería a la que la persona vio al editar.

use image::{DynamicImage, Rgb, RgbImage};
use serde::{Deserialize, Serialize};

/// Un recorte, en fracciones (0..1) del lienzo **ya rotado** (después de la
/// rotación de 90° y del enderezado, que no cambian estas fracciones porque el
/// enderezado conserva el tamaño del lienzo). `left < right` y `top < bottom`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CropRect {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl CropRect {
    /// El recorte que cubre todo el cuadro (no recorta nada).
    pub const FULL: CropRect = CropRect {
        left: 0.0,
        top: 0.0,
        right: 1.0,
        bottom: 1.0,
    };

    /// Deja el recorte en forma canónica: cada borde dentro de `[0, 1]`, ordenado
    /// (si vinieran cruzados se intercambian) y con un tamaño mínimo para no
    /// producir un recorte de ancho o alto cero.
    fn normalize(self) -> CropRect {
        // Un borde no finito (NaN/∞) cae a su valor neutro —0 para los bordes que
        // abren, 1 para los que cierran—, no al recorte de un píxel que daría
        // comparar contra NaN (toda comparación con NaN es falsa, así que ni el
        // orden ni el tamaño mínimo lo tocarían). Así un `cropRight="NaN"` en el
        // sidecar vuelve al cuadro completo y `is_full` lo descarta.
        let clamp01 = |v: f32, neutral: f32| {
            if v.is_finite() {
                v.clamp(0.0, 1.0)
            } else {
                neutral
            }
        };
        let mut left = clamp01(self.left, 0.0);
        let mut right = clamp01(self.right, 1.0);
        let mut top = clamp01(self.top, 0.0);
        let mut bottom = clamp01(self.bottom, 1.0);
        if left > right {
            std::mem::swap(&mut left, &mut right);
        }
        if top > bottom {
            std::mem::swap(&mut top, &mut bottom);
        }
        // Un recorte degenerado (borde con borde) se abre al mínimo hacia adentro
        // del cuadro, para que siempre quede al menos un píxel.
        if right - left < MIN_CROP {
            if left + MIN_CROP <= 1.0 {
                right = left + MIN_CROP;
            } else {
                left = right - MIN_CROP;
            }
        }
        if bottom - top < MIN_CROP {
            if top + MIN_CROP <= 1.0 {
                bottom = top + MIN_CROP;
            } else {
                top = bottom - MIN_CROP;
            }
        }
        CropRect {
            left,
            top,
            right,
            bottom,
        }
    }

    /// ¿Cubre (prácticamente) todo el cuadro? Un recorte así equivale a no
    /// recortar y se descarta al normalizar [`EditSettings`].
    fn is_full(self) -> bool {
        self.left <= EPS && self.top <= EPS && self.right >= 1.0 - EPS && self.bottom >= 1.0 - EPS
    }
}

/// El conjunto de parámetros de edición no destructiva de una imagen. Todos los
/// valores neutros (`EditSettings::default`) equivalen a «sin editar»: el
/// original se muestra tal cual.
///
/// `rotation` es un múltiplo de 90° en sentido horario; `straighten` es el ángulo
/// fino de enderezado en grados (horario positivo); `crop` es el recorte en
/// fracciones del lienzo ya rotado; `brightness`, `contrast` y `saturation` son
/// factores multiplicativos con `1.0` neutro, con la semántica de los filtros CSS
/// homónimos.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditSettings {
    pub rotation: u16,
    pub straighten: f32,
    pub crop: Option<CropRect>,
    pub brightness: f32,
    pub contrast: f32,
    pub saturation: f32,
}

impl Default for EditSettings {
    fn default() -> Self {
        EditSettings {
            rotation: 0,
            straighten: 0.0,
            crop: None,
            brightness: 1.0,
            contrast: 1.0,
            saturation: 1.0,
        }
    }
}

/// El tamaño mínimo de un recorte, en fracción del lado: evita un recorte de cero
/// píxeles.
const MIN_CROP: f32 = 0.01;
/// Tolerancia para comparar factores y fracciones contra sus valores neutros.
const EPS: f32 = 1e-4;
/// El ángulo de enderezado se limita a este rango (en grados).
const MAX_STRAIGHTEN: f32 = 45.0;
/// Los factores de color se limitan a `[0, FACTOR_MAX]`: cubre de a pie el rango
/// de los deslizadores del editor (−100..+100 → 0..2) sin permitir valores
/// absurdos.
const FACTOR_MAX: f32 = 2.0;

impl EditSettings {
    /// Deja los parámetros en forma canónica: la rotación al múltiplo de 90° más
    /// cercano dentro de `0..360`; el enderezado acotado; el recorte normalizado
    /// y descartado si cubre todo el cuadro; los factores de color acotados a un
    /// rango razonable. Comparar dos `EditSettings` normalizados es estable.
    pub fn normalize(self) -> EditSettings {
        let rotation = snap_rotation(self.rotation);
        let straighten = if self.straighten.is_finite() {
            self.straighten.clamp(-MAX_STRAIGHTEN, MAX_STRAIGHTEN)
        } else {
            0.0
        };
        let crop = self.crop.map(CropRect::normalize).filter(|c| !c.is_full());
        EditSettings {
            rotation,
            straighten,
            crop,
            brightness: clamp_factor(self.brightness),
            contrast: clamp_factor(self.contrast),
            saturation: clamp_factor(self.saturation),
        }
    }

    /// ¿Estos parámetros no cambian nada (una vez normalizados)? Si es así, la
    /// imagen se muestra y se exporta sin tocar y no hace falta guardar un sidecar
    /// de edición.
    pub fn is_identity(&self) -> bool {
        let n = self.normalize();
        n.rotation == 0
            && n.straighten.abs() <= EPS
            && n.crop.is_none()
            && (n.brightness - 1.0).abs() <= EPS
            && (n.contrast - 1.0).abs() <= EPS
            && (n.saturation - 1.0).abs() <= EPS
    }

    /// Aplica la edición a una imagen ya decodificada y devuelve el resultado en
    /// RGB de 8 bits. El canal alfa, si lo hubiera, se aplana sobre negro (igual
    /// que el relleno del enderezado): la galería trabaja con fotos, donde la
    /// transparencia es la excepción, y así el resultado se re-encodea a cualquier
    /// formato (JPEG incluido). No modifica la entrada.
    ///
    /// El orden del pipeline es el mismo que refleja la vista previa por CSS:
    /// rotación de 90° → enderezado → recorte → brillo → contraste → saturación.
    pub fn apply(&self, image: &DynamicImage) -> DynamicImage {
        let settings = self.normalize();
        let mut img: RgbImage = rgb8_over_black(image);

        img = match settings.rotation {
            90 => image::imageops::rotate90(&img),
            180 => image::imageops::rotate180(&img),
            270 => image::imageops::rotate270(&img),
            _ => img,
        };

        if settings.straighten.abs() > EPS {
            img = straighten(&img, settings.straighten);
        }

        if let Some(crop) = settings.crop {
            img = crop_rect(&img, crop);
        }

        if !color_is_neutral(&settings) {
            apply_color(
                &mut img,
                settings.brightness,
                settings.contrast,
                settings.saturation,
            );
        }

        DynamicImage::ImageRgb8(img)
    }
}

/// Convierte a RGB de 8 bits **aplanando el canal alfa sobre negro**: cada canal
/// se multiplica por `a/255`, así un píxel transparente queda negro, igual que el
/// relleno del enderezado. Descartar el alfa sin más (`to_rgb8`) dejaría el color
/// crudo de un píxel transparente —un rojo con alfa 0 saldría rojo opaco—, que es
/// lo que se vería en la vista previa y en la exportación aunque el editor lo
/// oculte. Una imagen sin alfa no paga nada: es la conversión directa.
fn rgb8_over_black(image: &DynamicImage) -> RgbImage {
    if !image.color().has_alpha() {
        return image.to_rgb8();
    }
    let rgba = image.to_rgba8();
    let mut out = RgbImage::new(rgba.width(), rgba.height());
    for (dst, src) in out.pixels_mut().zip(rgba.pixels()) {
        let a = src.0[3] as u32;
        dst.0 = [
            (src.0[0] as u32 * a / 255) as u8,
            (src.0[1] as u32 * a / 255) as u8,
            (src.0[2] as u32 * a / 255) as u8,
        ];
    }
    out
}

/// Lleva una rotación cualquiera al múltiplo de 90° más cercano dentro de
/// `0..360` (0, 90, 180 o 270). Un valor como 450 cae en 90; 360 en 0.
fn snap_rotation(deg: u16) -> u16 {
    let m = deg % 360;
    match (m + 45) / 90 % 4 {
        1 => 90,
        2 => 180,
        3 => 270,
        _ => 0,
    }
}

/// Acota un factor de color a `[0, FACTOR_MAX]`; un valor no finito cae al neutro.
fn clamp_factor(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, FACTOR_MAX)
    } else {
        1.0
    }
}

/// ¿Los tres factores de color están en su valor neutro? Si lo están, el paso de
/// color se saltea (no hace falta recorrer los píxeles).
fn color_is_neutral(s: &EditSettings) -> bool {
    (s.brightness - 1.0).abs() <= EPS
        && (s.contrast - 1.0).abs() <= EPS
        && (s.saturation - 1.0).abs() <= EPS
}

/// Recorta la imagen al rectángulo `crop` (en fracciones), devolviendo una copia.
fn crop_rect(img: &RgbImage, crop: CropRect) -> RgbImage {
    let w = img.width();
    let h = img.height();
    let x0 = ((crop.left * w as f32).round() as u32).min(w.saturating_sub(1));
    let y0 = ((crop.top * h as f32).round() as u32).min(h.saturating_sub(1));
    let x1 = ((crop.right * w as f32).round() as u32).clamp(x0 + 1, w);
    let y1 = ((crop.bottom * h as f32).round() as u32).clamp(y0 + 1, h);
    image::imageops::crop_imm(img, x0, y0, x1 - x0, y1 - y0).to_image()
}

/// Rota la imagen `angle` grados (horario) alrededor de su centro, conservando el
/// tamaño del lienzo. Muestrea de forma bilineal; los píxeles que caen fuera del
/// original quedan en negro (la persona recorta las cuñas con el recorte).
///
/// Es una rotación arbitraria hecha a mano a propósito: `image` sólo rota en
/// múltiplos de 90°, y agregar una dependencia para el enderezado fino sería
/// desproporcionado. Al ser por muestreo inverso, `angle == 0` devuelve la imagen
/// igual (se saltea antes de llegar acá, pero igual es la identidad).
fn straighten(img: &RgbImage, angle: f32) -> RgbImage {
    let w = img.width();
    let h = img.height();
    let cx = (w as f32 - 1.0) / 2.0;
    let cy = (h as f32 - 1.0) / 2.0;
    let rad = angle.to_radians();
    // Muestreo inverso: para el píxel de salida se rota por −angle para hallar su
    // origen. En coordenadas con `y` hacia abajo (como la pantalla), estas
    // fórmulas giran en sentido horario para `angle` positivo, igual que el
    // `transform: rotate()` de CSS que usa la vista previa.
    let (sin, cos) = rad.sin_cos();
    RgbImage::from_fn(w, h, |ox, oy| {
        let dx = ox as f32 - cx;
        let dy = oy as f32 - cy;
        let sx = cx + dx * cos + dy * sin;
        let sy = cy - dx * sin + dy * cos;
        sample_bilinear(img, sx, sy)
    })
}

/// Muestreo bilineal en `(x, y)` (coordenadas en píxeles, posiblemente
/// fraccionarias). Fuera del rango válido devuelve negro.
fn sample_bilinear(img: &RgbImage, x: f32, y: f32) -> Rgb<u8> {
    let w = img.width();
    let h = img.height();
    if x < 0.0 || y < 0.0 || x > (w - 1) as f32 || y > (h - 1) as f32 {
        return Rgb([0, 0, 0]);
    }
    let x0 = x.floor() as u32;
    let y0 = y.floor() as u32;
    let x1 = (x0 + 1).min(w - 1);
    let y1 = (y0 + 1).min(h - 1);
    let fx = x - x0 as f32;
    let fy = y - y0 as f32;

    let p00 = img.get_pixel(x0, y0).0;
    let p10 = img.get_pixel(x1, y0).0;
    let p01 = img.get_pixel(x0, y1).0;
    let p11 = img.get_pixel(x1, y1).0;

    let mut out = [0u8; 3];
    for c in 0..3 {
        let top = p00[c] as f32 * (1.0 - fx) + p10[c] as f32 * fx;
        let bot = p01[c] as f32 * (1.0 - fx) + p11[c] as f32 * fx;
        out[c] = (top * (1.0 - fy) + bot * fy).round().clamp(0.0, 255.0) as u8;
    }
    Rgb(out)
}

// ── Color: las mismas fórmulas que los filtros CSS ──────────────────────────────
//
// Los coeficientes de luminancia de `saturate` son los de la especificación de
// `feColorMatrix type="saturate"` de SVG (0.213 / 0.715 / 0.072), que es la que
// implementan los navegadores para el filtro `saturate()` de CSS. Usarlos tal
// cual es lo que hace que la vista previa y el render coincidan.
const LUMA_R: f32 = 0.213;
const LUMA_G: f32 = 0.715;
const LUMA_B: f32 = 0.072;

/// Aplica brillo, contraste y saturación a cada píxel, en ese orden (el de un
/// `filter: brightness() contrast() saturate()` de CSS), con recorte a `[0, 1]`
/// tras cada paso, como hacen los navegadores.
fn apply_color(img: &mut RgbImage, brightness: f32, contrast: f32, saturation: f32) {
    // La matriz de saturación se arma una vez.
    let sat = saturation;
    let m = [
        [
            LUMA_R + (1.0 - LUMA_R) * sat,
            LUMA_G - LUMA_G * sat,
            LUMA_B - LUMA_B * sat,
        ],
        [
            LUMA_R - LUMA_R * sat,
            LUMA_G + (1.0 - LUMA_G) * sat,
            LUMA_B - LUMA_B * sat,
        ],
        [
            LUMA_R - LUMA_R * sat,
            LUMA_G - LUMA_G * sat,
            LUMA_B + (1.0 - LUMA_B) * sat,
        ],
    ];

    for pixel in img.pixels_mut() {
        let mut rgb = [
            pixel.0[0] as f32 / 255.0,
            pixel.0[1] as f32 / 255.0,
            pixel.0[2] as f32 / 255.0,
        ];

        // brightness(b): v' = v · b
        for v in &mut rgb {
            *v = (*v * brightness).clamp(0.0, 1.0);
        }
        // contrast(c): v' = (v − 0.5) · c + 0.5
        for v in &mut rgb {
            *v = ((*v - 0.5) * contrast + 0.5).clamp(0.0, 1.0);
        }
        // saturate(s): matriz de luminancia (feColorMatrix)
        let r = rgb[0];
        let g = rgb[1];
        let b = rgb[2];
        let out = [
            (m[0][0] * r + m[0][1] * g + m[0][2] * b).clamp(0.0, 1.0),
            (m[1][0] * r + m[1][1] * g + m[1][2] * b).clamp(0.0, 1.0),
            (m[2][0] * r + m[2][1] * g + m[2][2] * b).clamp(0.0, 1.0),
        ];

        pixel.0 = [
            (out[0] * 255.0).round() as u8,
            (out[1] * 255.0).round() as u8,
            (out[2] * 255.0).round() as u8,
        ];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Una imagen `w`×`h` donde cada píxel se puede reconocer: R = x, G = y, B fijo.
    fn rejilla(w: u32, h: u32) -> DynamicImage {
        DynamicImage::ImageRgb8(RgbImage::from_fn(w, h, |x, y| Rgb([x as u8, y as u8, 7])))
    }

    /// Una imagen de un solo color.
    fn lisa(w: u32, h: u32, rgb: [u8; 3]) -> DynamicImage {
        DynamicImage::ImageRgb8(RgbImage::from_pixel(w, h, Rgb(rgb)))
    }

    fn pixel(img: &DynamicImage, x: u32, y: u32) -> [u8; 3] {
        img.to_rgb8().get_pixel(x, y).0
    }

    fn con(f: impl FnOnce(&mut EditSettings)) -> EditSettings {
        let mut s = EditSettings::default();
        f(&mut s);
        s
    }

    fn recorte(left: f32, top: f32, right: f32, bottom: f32) -> CropRect {
        CropRect {
            left,
            top,
            right,
            bottom,
        }
    }

    // ── CropRect ──────────────────────────────────────────────────────────────

    #[test]
    fn el_recorte_completo_cubre_todo_el_cuadro() {
        assert!(CropRect::FULL.is_full());
        assert!(recorte(0.00001, 0.0, 1.0, 0.99999).is_full());
        assert!(!recorte(0.1, 0.0, 1.0, 1.0).is_full());
        assert!(!recorte(0.0, 0.0, 1.0, 0.9).is_full());
    }

    #[test]
    fn normalizar_un_recorte_acota_cada_borde_a_cero_uno() {
        let c = recorte(-0.5, -1.0, 2.0, 3.0).normalize();
        assert_eq!(c, CropRect::FULL);
    }

    #[test]
    fn normalizar_un_recorte_ordena_los_bordes_cruzados() {
        let c = recorte(0.8, 0.7, 0.2, 0.1).normalize();
        assert_eq!(c, recorte(0.2, 0.1, 0.8, 0.7));
    }

    #[test]
    fn un_recorte_degenerado_se_abre_al_tamano_minimo() {
        let c = recorte(0.5, 0.5, 0.5, 0.5).normalize();
        assert!((c.right - c.left - MIN_CROP).abs() < 1e-6);
        assert!((c.bottom - c.top - MIN_CROP).abs() < 1e-6);
        assert_eq!((c.left, c.top), (0.5, 0.5));
    }

    #[test]
    fn un_recorte_degenerado_pegado_al_borde_se_abre_hacia_adentro() {
        let c = recorte(1.0, 1.0, 1.0, 1.0).normalize();
        assert_eq!((c.right, c.bottom), (1.0, 1.0));
        assert!((c.left - (1.0 - MIN_CROP)).abs() < 1e-6);
        assert!((c.top - (1.0 - MIN_CROP)).abs() < 1e-6);
    }

    // ── EditSettings: valores por omisión, normalizar, identidad ──────────────

    #[test]
    fn por_omision_no_se_edita_nada() {
        let s = EditSettings::default();
        assert_eq!(s.rotation, 0);
        assert_eq!(s.straighten, 0.0);
        assert!(s.crop.is_none());
        assert_eq!((s.brightness, s.contrast, s.saturation), (1.0, 1.0, 1.0));
        assert!(s.is_identity());
    }

    #[test]
    fn normalizar_lleva_la_rotacion_a_un_multiplo_de_90() {
        assert_eq!(con(|s| s.rotation = 450).normalize().rotation, 90);
        assert_eq!(con(|s| s.rotation = 360).normalize().rotation, 0);
        assert_eq!(con(|s| s.rotation = 100).normalize().rotation, 90);
        assert_eq!(con(|s| s.rotation = 200).normalize().rotation, 180);
    }

    #[test]
    fn normalizar_acota_los_factores_de_color_a_cero_dos() {
        let n = con(|s| {
            s.brightness = 9.0;
            s.contrast = -3.0;
            s.saturation = 1.25;
        })
        .normalize();
        assert_eq!((n.brightness, n.contrast, n.saturation), (2.0, 0.0, 1.25));
    }

    #[test]
    fn un_factor_no_finito_cae_al_neutro() {
        let n = con(|s| {
            s.brightness = f32::NAN;
            s.contrast = f32::INFINITY;
            s.saturation = f32::NEG_INFINITY;
        })
        .normalize();
        assert_eq!((n.brightness, n.contrast, n.saturation), (1.0, 1.0, 1.0));
    }

    #[test]
    fn normalizar_acota_el_enderezado_a_mas_menos_45() {
        assert_eq!(con(|s| s.straighten = 90.0).normalize().straighten, 45.0);
        assert_eq!(con(|s| s.straighten = -90.0).normalize().straighten, -45.0);
        assert_eq!(con(|s| s.straighten = 12.5).normalize().straighten, 12.5);
        assert_eq!(con(|s| s.straighten = f32::NAN).normalize().straighten, 0.0);
    }

    #[test]
    fn un_recorte_que_cubre_todo_se_descarta_al_normalizar() {
        assert!(con(|s| s.crop = Some(CropRect::FULL))
            .normalize()
            .crop
            .is_none());
        let real = con(|s| s.crop = Some(recorte(0.1, 0.1, 0.9, 0.9))).normalize();
        assert_eq!(real.crop, Some(recorte(0.1, 0.1, 0.9, 0.9)));
    }

    #[test]
    fn normalizar_es_idempotente() {
        let s = con(|s| {
            s.rotation = 450;
            s.straighten = 99.0;
            s.crop = Some(recorte(0.9, 0.9, 0.1, 0.1));
            s.brightness = 5.0;
        });
        assert_eq!(s.normalize(), s.normalize().normalize());
    }

    #[test]
    fn cada_cambio_real_deja_de_ser_identidad() {
        assert!(!con(|s| s.rotation = 90).is_identity());
        assert!(!con(|s| s.straighten = 2.0).is_identity());
        assert!(!con(|s| s.crop = Some(recorte(0.1, 0.0, 1.0, 1.0))).is_identity());
        assert!(!con(|s| s.brightness = 1.1).is_identity());
        assert!(!con(|s| s.contrast = 0.9).is_identity());
        assert!(!con(|s| s.saturation = 0.0).is_identity());
    }

    #[test]
    fn lo_que_normaliza_a_neutro_es_identidad() {
        assert!(con(|s| s.rotation = 360).is_identity());
        assert!(con(|s| s.crop = Some(CropRect::FULL)).is_identity());
        assert!(con(|s| s.brightness = f32::NAN).is_identity());
    }

    #[test]
    fn los_parametros_viajan_en_camel_case() {
        let s = con(|s| {
            s.rotation = 90;
            s.crop = Some(recorte(0.1, 0.2, 0.9, 0.8));
        });
        let json = serde_json::to_string(&s).unwrap();
        assert!(json.contains("\"rotation\":90"), "{json}");
        assert!(json.contains("\"left\":"), "{json}");
        let vuelta: EditSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(vuelta, s);
    }

    // ── snap_rotation / clamp_factor ──────────────────────────────────────────

    #[test]
    fn snap_rotation_redondea_al_cuarto_de_vuelta_mas_cercano() {
        assert_eq!(snap_rotation(0), 0);
        assert_eq!(snap_rotation(44), 0);
        assert_eq!(snap_rotation(45), 90);
        assert_eq!(snap_rotation(134), 90);
        assert_eq!(snap_rotation(135), 180);
        assert_eq!(snap_rotation(270), 270);
        assert_eq!(snap_rotation(315), 0);
        assert_eq!(snap_rotation(360), 0);
        assert_eq!(snap_rotation(450), 90);
    }

    #[test]
    fn clamp_factor_deja_pasar_lo_valido_y_acota_lo_demas() {
        assert_eq!(clamp_factor(0.0), 0.0);
        assert_eq!(clamp_factor(1.0), 1.0);
        assert_eq!(clamp_factor(2.0), 2.0);
        assert_eq!(clamp_factor(-0.1), 0.0);
        assert_eq!(clamp_factor(2.1), 2.0);
        assert_eq!(clamp_factor(f32::NAN), 1.0);
    }

    // ── apply: geometría ──────────────────────────────────────────────────────

    #[test]
    fn aplicar_la_identidad_deja_los_pixeles_igual() {
        let img = rejilla(5, 4);
        let out = EditSettings::default().apply(&img);
        assert_eq!(out.to_rgb8(), img.to_rgb8());
    }

    #[test]
    fn apply_no_modifica_la_entrada() {
        let img = rejilla(5, 4);
        let copia = img.to_rgb8();
        let _ = con(|s| {
            s.rotation = 90;
            s.brightness = 1.5;
        })
        .apply(&img);
        assert_eq!(img.to_rgb8(), copia);
    }

    #[test]
    fn rotar_90_grados_cambia_las_dimensiones_y_mueve_los_pixeles_en_sentido_horario() {
        let img = rejilla(4, 2); // el píxel (0,0) tiene R=0,G=0
        let out = con(|s| s.rotation = 90).apply(&img);
        assert_eq!((out.width(), out.height()), (2, 4));
        // Horario: la esquina superior izquierda va a la superior derecha.
        assert_eq!(pixel(&out, 1, 0), [0, 0, 7]);
        // La superior derecha original (3,0) pasa a la inferior derecha.
        assert_eq!(pixel(&out, 1, 3), [3, 0, 7]);
        // La inferior izquierda original (0,1) pasa a la superior izquierda.
        assert_eq!(pixel(&out, 0, 0), [0, 1, 7]);
    }

    #[test]
    fn rotar_180_da_vuelta_la_imagen() {
        let img = rejilla(4, 2);
        let out = con(|s| s.rotation = 180).apply(&img);
        assert_eq!((out.width(), out.height()), (4, 2));
        assert_eq!(pixel(&out, 0, 0), [3, 1, 7]);
        assert_eq!(pixel(&out, 3, 1), [0, 0, 7]);
    }

    #[test]
    fn rotar_270_grados_es_antihorario() {
        let img = rejilla(4, 2);
        let out = con(|s| s.rotation = 270).apply(&img);
        assert_eq!((out.width(), out.height()), (2, 4));
        // La esquina superior izquierda va a la inferior izquierda.
        assert_eq!(pixel(&out, 0, 3), [0, 0, 7]);
        assert_eq!(pixel(&out, 0, 0), [3, 0, 7]);
    }

    #[test]
    fn recortar_se_queda_con_la_zona_pedida() {
        let img = rejilla(4, 4);
        let out = con(|s| s.crop = Some(recorte(0.25, 0.5, 0.75, 1.0))).apply(&img);
        assert_eq!((out.width(), out.height()), (2, 2));
        // Empieza en (1, 2) de la original.
        assert_eq!(pixel(&out, 0, 0), [1, 2, 7]);
        assert_eq!(pixel(&out, 1, 1), [2, 3, 7]);
    }

    #[test]
    fn el_recorte_siempre_deja_al_menos_un_pixel() {
        let img = rejilla(4, 4);
        let out = con(|s| s.crop = Some(recorte(1.0, 1.0, 1.0, 1.0))).apply(&img);
        assert!(out.width() >= 1 && out.height() >= 1);
    }

    #[test]
    fn el_canal_alfa_se_aplana_a_rgb() {
        let img = DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            2,
            2,
            image::Rgba([10, 20, 30, 255]),
        ));
        let out = EditSettings::default().apply(&img);
        assert!(matches!(out, DynamicImage::ImageRgb8(_)));
        assert_eq!(pixel(&out, 0, 0), [10, 20, 30]);
    }

    // ── apply: enderezado ─────────────────────────────────────────────────────

    #[test]
    fn enderezar_conserva_el_tamano_del_lienzo_y_rellena_las_cunas_de_negro() {
        let img = lisa(21, 21, [255, 255, 255]);
        let out = con(|s| s.straighten = 45.0).apply(&img);
        assert_eq!((out.width(), out.height()), (21, 21));
        assert_eq!(pixel(&out, 10, 10), [255, 255, 255]);
        assert_eq!(pixel(&out, 0, 0), [0, 0, 0]);
    }

    #[test]
    fn un_enderezado_positivo_gira_en_sentido_horario() {
        // Un punto brillante a la derecha del centro tiene que pasar hacia abajo.
        let mut base = RgbImage::new(21, 21);
        base.put_pixel(15, 10, Rgb([255, 255, 255]));
        let out = con(|s| s.straighten = 45.0).apply(&DynamicImage::ImageRgb8(base));
        assert!(pixel(&out, 14, 14)[0] > 50, "no se movió hacia abajo");
        assert_eq!(pixel(&out, 14, 6), [0, 0, 0]);
    }

    #[test]
    fn un_enderezado_negativo_gira_en_sentido_antihorario() {
        let mut base = RgbImage::new(21, 21);
        base.put_pixel(15, 10, Rgb([255, 255, 255]));
        let out = con(|s| s.straighten = -45.0).apply(&DynamicImage::ImageRgb8(base));
        assert!(pixel(&out, 14, 6)[0] > 50, "no se movió hacia arriba");
        assert_eq!(pixel(&out, 14, 14), [0, 0, 0]);
    }

    #[test]
    fn el_muestreo_bilineal_interpola_entre_vecinos() {
        let mut base = RgbImage::new(2, 1);
        base.put_pixel(0, 0, Rgb([0, 0, 0]));
        base.put_pixel(1, 0, Rgb([200, 100, 50]));
        assert_eq!(sample_bilinear(&base, 0.5, 0.0), Rgb([100, 50, 25]));
        assert_eq!(sample_bilinear(&base, 1.0, 0.0), Rgb([200, 100, 50]));
        // Fuera del rango válido: negro.
        assert_eq!(sample_bilinear(&base, -0.1, 0.0), Rgb([0, 0, 0]));
        assert_eq!(sample_bilinear(&base, 0.0, 2.0), Rgb([0, 0, 0]));
        assert_eq!(sample_bilinear(&base, 1.5, 0.0), Rgb([0, 0, 0]));
    }

    // ── apply: color (las fórmulas de los filtros CSS) ────────────────────────

    #[test]
    fn el_brillo_multiplica_cada_canal() {
        // brightness(1.5): 100 → 150.
        let out = con(|s| s.brightness = 1.5).apply(&lisa(1, 1, [100, 100, 100]));
        assert_eq!(pixel(&out, 0, 0), [150, 150, 150]);
        // brightness(0.5): 100 → 50 (49.99… redondea a 50).
        let out = con(|s| s.brightness = 0.5).apply(&lisa(1, 1, [100, 100, 100]));
        assert_eq!(pixel(&out, 0, 0), [50, 50, 50]);
    }

    #[test]
    fn el_brillo_acota_a_blanco_y_negro() {
        let out = con(|s| s.brightness = 2.0).apply(&lisa(1, 1, [200, 10, 0]));
        assert_eq!(pixel(&out, 0, 0), [255, 20, 0]);
        let out = con(|s| s.brightness = 0.0).apply(&lisa(1, 1, [200, 10, 255]));
        assert_eq!(pixel(&out, 0, 0), [0, 0, 0]);
    }

    #[test]
    fn el_contraste_estira_alrededor_del_gris_medio() {
        // contrast(0.5): v' = (v − 0.5)·0.5 + 0.5. 200 → 164, 0 → 64 (63.75).
        let out = con(|s| s.contrast = 0.5).apply(&lisa(1, 1, [200, 0, 255]));
        assert_eq!(pixel(&out, 0, 0), [164, 64, 191]);
    }

    #[test]
    fn el_contraste_alto_acota_a_blanco_y_negro() {
        let out = con(|s| s.contrast = 2.0).apply(&lisa(1, 1, [200, 50, 128]));
        // 200 → 1.07 (255); 50 → −0.11 (0); 128 → 0.504·... ≈ 129.
        let p = pixel(&out, 0, 0);
        assert_eq!(p[0], 255);
        assert_eq!(p[1], 0);
        assert!((p[2] as i32 - 129).abs() <= 1, "{p:?}");
    }

    #[test]
    fn contraste_cero_deja_todo_en_gris_medio() {
        let out = con(|s| s.contrast = 0.0).apply(&lisa(1, 1, [10, 200, 90]));
        assert_eq!(pixel(&out, 0, 0), [128, 128, 128]);
    }

    #[test]
    fn saturacion_cero_deja_la_luminancia_de_la_matriz_svg() {
        // 0.213 / 0.715 / 0.072 sobre 255.
        let rojo = con(|s| s.saturation = 0.0).apply(&lisa(1, 1, [255, 0, 0]));
        assert_eq!(pixel(&rojo, 0, 0), [54, 54, 54]);
        let verde = con(|s| s.saturation = 0.0).apply(&lisa(1, 1, [0, 255, 0]));
        assert_eq!(pixel(&verde, 0, 0), [182, 182, 182]);
        let azul = con(|s| s.saturation = 0.0).apply(&lisa(1, 1, [0, 0, 255]));
        assert_eq!(pixel(&azul, 0, 0), [18, 18, 18]);
    }

    #[test]
    fn saturar_de_mas_acentua_el_color_y_acota() {
        // saturate(2) sobre (200, 100, 50): R' = 0.213·... se calcula con la matriz.
        let (r, g, b) = (200.0_f32 / 255.0, 100.0_f32 / 255.0, 50.0_f32 / 255.0);
        let s = 2.0_f32;
        let esperado = [
            ((0.213 + 0.787 * s) * r + (0.715 - 0.715 * s) * g + (0.072 - 0.072 * s) * b),
            ((0.213 - 0.213 * s) * r + (0.715 + 0.285 * s) * g + (0.072 - 0.072 * s) * b),
            ((0.213 - 0.213 * s) * r + (0.715 - 0.715 * s) * g + (0.072 + 0.928 * s) * b),
        ];
        let out = con(|s| s.saturation = 2.0).apply(&lisa(1, 1, [200, 100, 50]));
        let p = pixel(&out, 0, 0);
        for c in 0..3 {
            let e = (esperado[c].clamp(0.0, 1.0) * 255.0).round() as i32;
            assert!((p[c] as i32 - e).abs() <= 1, "canal {c}: {p:?} vs {e}");
        }
        // Rojo más rojo, azul y verde al piso.
        assert!(p[0] > 200 && p[2] < 50);
    }

    #[test]
    fn saturacion_neutra_no_toca_los_colores() {
        let out = con(|s| s.saturation = 1.0).apply(&lisa(1, 1, [12, 34, 56]));
        assert_eq!(pixel(&out, 0, 0), [12, 34, 56]);
    }

    #[test]
    fn el_color_se_aplica_en_orden_brillo_contraste_saturacion() {
        // 100 → brillo 2 → 200 → contraste 0.5 → 164 (la saturación neutra no
        // cambia un gris). Si el orden fuera otro, el resultado sería distinto.
        let out = con(|s| {
            s.brightness = 2.0;
            s.contrast = 0.5;
        })
        .apply(&lisa(1, 1, [100, 100, 100]));
        assert_eq!(pixel(&out, 0, 0), [164, 164, 164]);
    }

    #[test]
    fn el_color_se_aplica_despues_del_recorte() {
        let out = con(|s| {
            s.crop = Some(recorte(0.5, 0.0, 1.0, 1.0));
            s.brightness = 0.0;
        })
        .apply(&rejilla(4, 4));
        assert_eq!((out.width(), out.height()), (2, 4));
        assert_eq!(pixel(&out, 0, 0), [0, 0, 0]);
    }

    // ── Tanda 2: bordes no finitos y alfa ───────────────────────────────────

    #[test]
    fn un_borde_no_finito_cae_al_cuadro_completo_y_se_descarta() {
        for c in [
            recorte(0.0, 0.0, f32::NAN, 1.0),
            recorte(f32::NAN, 0.0, 1.0, 1.0),
            recorte(0.0, f32::NAN, 1.0, 1.0),
            recorte(0.0, 0.0, 1.0, f32::NAN),
            recorte(f32::NAN, f32::NAN, f32::NAN, f32::NAN),
            recorte(
                f32::NEG_INFINITY,
                f32::NEG_INFINITY,
                f32::INFINITY,
                f32::INFINITY,
            ),
        ] {
            let s = con(|s| s.crop = Some(c)).normalize();
            assert!(s.crop.is_none(), "{c:?} debía descartarse");
            assert!(s.is_identity());
        }
    }

    #[test]
    fn un_borde_no_finito_toma_su_valor_neutro_sin_perder_los_demas() {
        let c = recorte(0.2, 0.3, f32::NAN, 0.8).normalize();
        assert_eq!(c, recorte(0.2, 0.3, 1.0, 0.8));
        let c = recorte(f32::NAN, 0.3, 0.7, f32::INFINITY).normalize();
        assert_eq!(c, recorte(0.0, 0.3, 0.7, 1.0));
    }

    #[test]
    fn un_recorte_valido_conserva_sus_valores() {
        let s = con(|s| s.crop = Some(recorte(0.1, 0.1, 0.9, 0.9))).normalize();
        assert_eq!(s.crop, Some(recorte(0.1, 0.1, 0.9, 0.9)));
    }

    fn con_alfa(rgba: [u8; 4]) -> DynamicImage {
        DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(1, 1, image::Rgba(rgba)))
    }

    #[test]
    fn un_pixel_transparente_sale_negro_al_aplicar() {
        let out = EditSettings::default().apply(&con_alfa([255, 0, 0, 0]));
        assert_eq!(pixel(&out, 0, 0), [0, 0, 0]);
    }

    #[test]
    fn un_pixel_opaco_conserva_su_color() {
        let out = EditSettings::default().apply(&con_alfa([200, 100, 50, 255]));
        assert_eq!(pixel(&out, 0, 0), [200, 100, 50]);
    }

    #[test]
    fn un_alfa_intermedio_multiplica_el_color_por_a_sobre_255() {
        let out = EditSettings::default().apply(&con_alfa([200, 100, 50, 128]));
        let p = pixel(&out, 0, 0);
        for (got, c) in p.iter().zip([200u32, 100, 50]) {
            let want = (c * 128 / 255) as i32;
            assert!((*got as i32 - want).abs() <= 1, "{p:?}");
        }
    }

    #[test]
    fn una_imagen_sin_alfa_no_cambia_al_aplanar() {
        let out = EditSettings::default().apply(&rejilla(3, 3));
        assert_eq!(pixel(&out, 2, 1), [2, 1, 7]);
    }
}
