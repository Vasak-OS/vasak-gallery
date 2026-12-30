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
///
/// `auto_exposure`, `auto_color` y `white_balance` son ajustes **automáticos**:
/// no guardan un número, sólo un interruptor. La corrección concreta (una
/// ganancia, unos niveles, unos factores por canal) se calcula al aplicar, a
/// partir de las estadísticas de la propia imagen ya recortada (ver
/// [`EditSettings::apply`]). Por eso no se pueden reproducir con los filtros CSS
/// del editor como el color manual: se ven en el visor y en la exportación, que
/// pasan por el render del backend. Se combinan como una base, antes del color
/// manual, en el orden balance de blancos → exposición → color.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditSettings {
    pub rotation: u16,
    pub straighten: f32,
    pub crop: Option<CropRect>,
    pub brightness: f32,
    pub contrast: f32,
    pub saturation: f32,
    /// Auto-exposición: lleva la luminancia media a un punto razonable (con
    /// protección de altas luces). Un interruptor; `false` es neutro.
    #[serde(default)]
    pub auto_exposure: bool,
    /// Auto-color: estira el contraste a partir de los percentiles de la
    /// luminancia (niveles automáticos). Un interruptor; `false` es neutro.
    #[serde(default)]
    pub auto_color: bool,
    /// Balance de blancos automático (mundo-gris): neutraliza el tinte llevando el
    /// promedio de los tres canales al gris. Un interruptor; `false` es neutro.
    #[serde(default)]
    pub white_balance: bool,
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
            auto_exposure: false,
            auto_color: false,
            white_balance: false,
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
            auto_exposure: self.auto_exposure,
            auto_color: self.auto_color,
            white_balance: self.white_balance,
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
            && !n.auto_exposure
            && !n.auto_color
            && !n.white_balance
    }

    /// Aplica la edición a una imagen ya decodificada y devuelve el resultado en
    /// RGB de 8 bits. El canal alfa, si lo hubiera, se aplana sobre negro (igual
    /// que el relleno del enderezado): la galería trabaja con fotos, donde la
    /// transparencia es la excepción, y así el resultado se re-encodea a cualquier
    /// formato (JPEG incluido). No modifica la entrada.
    ///
    /// El orden del pipeline es: rotación de 90° → enderezado → recorte →
    /// ajustes automáticos (balance de blancos → exposición → color) → brillo →
    /// contraste → saturación. La parte geométrica y el color manual los refleja
    /// la vista previa por CSS del editor; los ajustes automáticos, no (dependen de
    /// las estadísticas de la imagen), y por eso van como base antes del color
    /// manual, que la persona usa para afinar encima.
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

        // Los ajustes automáticos se calculan sobre la imagen ya recortada —así
        // las estadísticas reflejan sólo la región visible— y antes del color
        // manual, que afina encima.
        apply_auto(&mut img, &settings);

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

// ── Ajustes automáticos: exposición, color y balance de blancos ─────────────────
//
// Cada ajuste automático es un criterio **simple y documentado** (nada de IA):
// se mira una estadística de la imagen y se deriva una corrección acotada. El
// núcleo —de la estadística al parámetro— vive en funciones **puras**
// ([`auto_exposure_gain`], [`gray_world_gains`], [`auto_contrast_levels`]), que se
// prueban con histogramas y promedios sintéticos, sin imágenes grandes. La
// extracción de la estadística ([`luma_histogram`], [`channel_means`]) y la
// aplicación al buffer ([`apply_channel_gains`], [`apply_levels`]) son el pegamento.
//
// Los tres son **conservadores a propósito**: una imagen ya correcta (bien
// expuesta, de contraste pleno, neutra) sale casi igual, y cada corrección está
// acotada para no desbordar una imagen plana o un caso de borde. El objetivo es
// una base decente de un clic, no un motor de color completo.

/// El límite inferior y superior de cualquier ganancia automática (por canal o
/// global): una corrección automática nunca aclara ni oscurece más que esto, para
/// no inventar detalle ni quemar una imagen por una estadística extrema.
const AUTO_GAIN_MIN: f32 = 0.5;
const AUTO_GAIN_MAX: f32 = 2.0;
/// La luminancia media a la que apunta la auto-exposición (en `[0, 1]`): un
/// mediotono razonable. Una imagen cuya media ya está acá no se toca.
const AUTO_EXPOSURE_TARGET: f32 = 0.5;
/// El techo al que puede llegar el percentil alto tras la auto-exposición: protege
/// las altas luces de quemarse (no se aclara tanto como para pasar de acá).
const AUTO_EXPOSURE_HIGHLIGHT: f32 = 0.95;
/// El percentil alto que se usa como referencia de altas luces, en diezmilésimos
/// (99.00 % = 9900). Se expresa como entero a propósito: ver [`percentile`].
const AUTO_HIGH_PERMYRIAD: u32 = 9900;
/// Los percentiles bajo y alto que fijan los niveles del auto-color, en
/// diezmilésimos (0.50 % y 99.50 %).
const AUTO_LEVELS_LOW_PERMYRIAD: u32 = 50;
const AUTO_LEVELS_HIGH_PERMYRIAD: u32 = 9950;
/// El rango mínimo (blanco − negro, en `[0, 1]`) para que el auto-color estire: por
/// debajo de esto la imagen es casi plana y estirarla sólo amplificaría ruido, así
/// que se deja igual.
const AUTO_LEVELS_MIN_RANGE: f32 = 0.05;
/// Un promedio de canal por debajo de esto se trata como cero (evita dividir por
/// casi-cero al derivar ganancias).
const AUTO_MIN_MEAN: f32 = 1.0 / 255.0;

/// Aplica, en orden, los ajustes automáticos activos sobre la imagen ya recortada:
/// balance de blancos (mundo-gris) → exposición → color (niveles). Cada paso mide
/// la imagen **tal como la dejó el anterior**, así se combinan sin interferirse.
/// Si no hay ninguno activo no recorre los píxeles.
///
/// Limitación conocida (acotada): si se endereza **sin recortar**, las cuñas negras
/// que rellena el enderezado entran en las estadísticas; el flujo normal recorta esas
/// cuñas (se enderaza para nivelar y después se recorta), así que las medidas salen
/// del contenido real. Excluir el relleno exige arrastrar una máscara de cobertura
/// por el enderezado y el recorte hasta las estadísticas —desproporcionado para el
/// alcance básico de este ajuste—; queda como follow-up.
fn apply_auto(img: &mut RgbImage, settings: &EditSettings) {
    if settings.white_balance {
        let gains = gray_world_gains(channel_means(img));
        apply_channel_gains(img, gains);
    }
    if settings.auto_exposure {
        let gain = auto_exposure_gain(&luma_histogram(img));
        apply_channel_gains(img, [gain, gain, gain]);
    }
    if settings.auto_color {
        let (black, white) = auto_contrast_levels(&luma_histogram(img));
        apply_levels(img, black, white);
    }
}

/// El histograma de luminancia de la imagen: `[u32; 256]`, un cubo por nivel. La
/// luminancia usa los mismos coeficientes que la saturación (los de
/// `feColorMatrix`), para ser consistente con el resto del módulo.
fn luma_histogram(img: &RgbImage) -> [u32; 256] {
    let mut hist = [0u32; 256];
    for p in img.pixels() {
        let luma = LUMA_R * p.0[0] as f32 + LUMA_G * p.0[1] as f32 + LUMA_B * p.0[2] as f32;
        let bucket = (luma.round() as i32).clamp(0, 255) as usize;
        hist[bucket] += 1;
    }
    hist
}

/// El promedio de cada canal (R, G, B) de la imagen, en `[0, 1]`. Una imagen vacía
/// —sin píxeles— da gris medio neutro, que deriva ganancias de identidad.
fn channel_means(img: &RgbImage) -> [f32; 3] {
    let mut sum = [0u64; 3];
    for p in img.pixels() {
        sum[0] += p.0[0] as u64;
        sum[1] += p.0[1] as u64;
        sum[2] += p.0[2] as u64;
    }
    let count = (img.width() as u64 * img.height() as u64).max(1);
    [
        sum[0] as f32 / count as f32 / 255.0,
        sum[1] as f32 / count as f32 / 255.0,
        sum[2] as f32 / count as f32 / 255.0,
    ]
}

/// El nivel (0..255, normalizado a `[0, 1]`) por debajo del cual queda la fracción
/// `permyriad`/10000 de los píxeles del histograma. Función pura sobre el histograma.
///
/// La fracción se pasa como un entero en diezmilésimos (p. ej. 9900 = 99 %) y el
/// rango se calcula con **división entera con techo** (`⌈total·permyriad/10000⌉`),
/// sin flotantes: pasar un percentil `f32` como `0.99` a `f64` arrastra su error de
/// representación (`0.99_f32` queda `0.990000009…`), que con 100 píxeles empuja el
/// rango de 99 a 100 y elige el píxel de más —justo el outlier que el percentil
/// quería dejar afuera—. Con enteros, 99 % de 100 es exactamente 99.
fn percentile(hist: &[u32; 256], permyriad: u32) -> f32 {
    let total: u64 = hist.iter().map(|&c| c as u64).sum();
    if total == 0 {
        return 0.0;
    }
    let target = ((total * permyriad as u64 + 9_999) / 10_000).max(1);
    let mut acc = 0u64;
    for (level, &count) in hist.iter().enumerate() {
        acc += count as u64;
        if acc >= target {
            return level as f32 / 255.0;
        }
    }
    1.0
}

/// La media de la luminancia del histograma, en `[0, 1]`.
fn histogram_mean(hist: &[u32; 256]) -> f32 {
    let total: u64 = hist.iter().map(|&c| c as u64).sum();
    if total == 0 {
        return 0.0;
    }
    let weighted: u64 = hist
        .iter()
        .enumerate()
        .map(|(level, &count)| level as u64 * count as u64)
        .sum();
    weighted as f32 / total as f32 / 255.0
}

/// **Auto-exposición (función pura).** A partir del histograma de luminancia,
/// devuelve una ganancia multiplicativa que lleva la media al mediotono objetivo
/// ([`AUTO_EXPOSURE_TARGET`]) sin pasar el percentil alto de
/// [`AUTO_EXPOSURE_HIGHLIGHT`] (protección de altas luces), acotada a
/// `[AUTO_GAIN_MIN, AUTO_GAIN_MAX]`.
///
/// Una imagen ya bien expuesta (media en el objetivo) da ganancia `≈ 1`; una
/// subexpuesta, `> 1` (aclara); una sobreexpuesta, `< 1` (oscurece). El techo de
/// altas luces evita quemar una imagen con la media baja pero un brillo puntual
/// alto. Un histograma vacío da `1.0` (no toca nada).
fn auto_exposure_gain(hist: &[u32; 256]) -> f32 {
    let total: u64 = hist.iter().map(|&c| c as u64).sum();
    if total == 0 {
        return 1.0;
    }
    let mean = histogram_mean(hist).max(AUTO_MIN_MEAN);
    let target_gain = AUTO_EXPOSURE_TARGET / mean;
    // Techo por altas luces: no aclarar tanto que el percentil alto supere el
    // umbral. Si el percentil alto es ~0 (imagen casi negra) no limita.
    let high = percentile(hist, AUTO_HIGH_PERMYRIAD);
    let highlight_gain = if high > AUTO_MIN_MEAN {
        AUTO_EXPOSURE_HIGHLIGHT / high
    } else {
        AUTO_GAIN_MAX
    };
    target_gain
        .min(highlight_gain)
        .clamp(AUTO_GAIN_MIN, AUTO_GAIN_MAX)
}

/// **Balance de blancos mundo-gris (función pura).** A partir del promedio de los
/// tres canales, devuelve las ganancias por canal `[r, g, b]` que llevan cada
/// promedio al gris común (el promedio de los tres), neutralizando el tinte y
/// conservando más o menos el brillo. Cada ganancia se acota a
/// `[AUTO_GAIN_MIN, AUTO_GAIN_MAX]`.
///
/// Una imagen ya neutra (los tres promedios iguales) da `[1, 1, 1]`. Una imagen
/// negra (promedios ~0) no se puede balancear: da identidad.
fn gray_world_gains(means: [f32; 3]) -> [f32; 3] {
    let gray = (means[0] + means[1] + means[2]) / 3.0;
    if gray <= AUTO_MIN_MEAN {
        return [1.0, 1.0, 1.0];
    }
    let gain = |mean: f32| (gray / mean.max(AUTO_MIN_MEAN)).clamp(AUTO_GAIN_MIN, AUTO_GAIN_MAX);
    [gain(means[0]), gain(means[1]), gain(means[2])]
}

/// **Auto-color / niveles automáticos (función pura).** A partir del histograma de
/// luminancia, devuelve el punto negro y el punto blanco (en `[0, 1]`) a los que
/// estirar el contraste: los percentiles bajo y alto del histograma. Si el rango
/// resultante es menor que [`AUTO_LEVELS_MIN_RANGE`] (imagen casi plana) devuelve
/// `(0, 1)` —la identidad—, para no amplificar ruido ni desbordar una imagen sin
/// contraste. Una imagen que ya ocupa todo el rango también da `(0, 1)`.
///
/// Se eligió el estiramiento de niveles (auto-contraste) como el criterio más
/// simple y robusto para «auto-color»; una suba automática de saturación queda
/// fuera a propósito (es la más propensa a sobre-corregir), con el deslizador de
/// saturación manual para eso.
fn auto_contrast_levels(hist: &[u32; 256]) -> (f32, f32) {
    let black = percentile(hist, AUTO_LEVELS_LOW_PERMYRIAD);
    let white = percentile(hist, AUTO_LEVELS_HIGH_PERMYRIAD);
    if white - black < AUTO_LEVELS_MIN_RANGE {
        return (0.0, 1.0);
    }
    (black, white)
}

/// Multiplica cada canal por su ganancia, con recorte a `[0, 1]` (igual que el
/// color manual). Una ganancia de `1.0` en los tres deja la imagen igual.
fn apply_channel_gains(img: &mut RgbImage, gains: [f32; 3]) {
    if (gains[0] - 1.0).abs() <= EPS
        && (gains[1] - 1.0).abs() <= EPS
        && (gains[2] - 1.0).abs() <= EPS
    {
        return;
    }
    for pixel in img.pixels_mut() {
        for (channel, gain) in pixel.0.iter_mut().zip(gains) {
            let v = *channel as f32 / 255.0;
            let out = (v * gain).clamp(0.0, 1.0);
            *channel = (out * 255.0).round() as u8;
        }
    }
}

/// Estira los niveles: remapea `[black, white]` a `[0, 1]` por canal, con recorte.
/// `(0, 1)` es la identidad y se saltea. Un rango degenerado (blanco ≤ negro) no
/// hace nada (lo evita ya [`auto_contrast_levels`], pero esto lo blinda).
fn apply_levels(img: &mut RgbImage, black: f32, white: f32) {
    let range = white - black;
    if range <= EPS || (black.abs() <= EPS && (white - 1.0).abs() <= EPS) {
        return;
    }
    for pixel in img.pixels_mut() {
        for channel in pixel.0.iter_mut() {
            let v = *channel as f32 / 255.0;
            let out = ((v - black) / range).clamp(0.0, 1.0);
            *channel = (out * 255.0).round() as u8;
        }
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

    // ---- Ajustes automáticos: auto-exposición, auto-color y balance de blancos ----

    /// Un histograma con `n` píxeles en cada nivel indicado.
    fn hist(niveles: &[(usize, u32)]) -> [u32; 256] {
        let mut h = [0u32; 256];
        for &(nivel, n) in niveles {
            h[nivel] += n;
        }
        h
    }

    /// Una imagen `w`×`h` con la mitad izquierda de un color y la derecha de otro.
    fn mitades(w: u32, h: u32, izq: [u8; 3], der: [u8; 3]) -> DynamicImage {
        DynamicImage::ImageRgb8(RgbImage::from_fn(w, h, |x, _| {
            Rgb(if x < w / 2 { izq } else { der })
        }))
    }

    /// Un degradé corto, oscuro y con tinte: sirve para que cada ajuste automático
    /// tenga algo que corregir.
    fn degrade_oscuro_con_tinte() -> DynamicImage {
        DynamicImage::ImageRgb8(RgbImage::from_fn(32, 4, |x, _| {
            Rgb([(60 + x) as u8, (40 + x) as u8, (30 + x) as u8])
        }))
    }

    fn dispersion(p: [u8; 3]) -> i32 {
        let max = *p.iter().max().unwrap() as i32;
        let min = *p.iter().min().unwrap() as i32;
        max - min
    }

    #[test]
    fn el_histograma_de_luminancia_cuenta_cada_pixel_en_su_nivel() {
        let img = mitades(4, 2, [0, 0, 0], [255, 255, 255]).to_rgb8();
        let h = luma_histogram(&img);
        assert_eq!(h[0], 4);
        assert_eq!(h[255], 4);
        assert_eq!(h.iter().sum::<u32>(), 8);
    }

    #[test]
    fn los_promedios_de_canal_salen_en_cero_uno() {
        let img = lisa(3, 3, [255, 0, 51]).to_rgb8();
        let m = channel_means(&img);
        assert!((m[0] - 1.0).abs() < 1e-4, "{m:?}");
        assert!(m[1].abs() < 1e-4, "{m:?}");
        assert!((m[2] - 0.2).abs() < 1e-3, "{m:?}");
    }

    #[test]
    fn los_promedios_de_una_imagen_vacia_no_dividen_por_cero() {
        let m = channel_means(&RgbImage::new(0, 0));
        assert_eq!(m, [0.0, 0.0, 0.0]);
    }

    #[test]
    fn el_percentil_ubica_el_nivel_donde_se_acumula_la_fraccion() {
        let h = hist(&[(10, 50), (200, 50)]);
        assert!((percentile(&h, 2500) - 10.0 / 255.0).abs() < 1e-6);
        assert!((percentile(&h, 7500) - 200.0 / 255.0).abs() < 1e-6);
        assert!((percentile(&h, 10_000) - 200.0 / 255.0).abs() < 1e-6);
        assert_eq!(percentile(&[0u32; 256], 5000), 0.0);
    }

    #[test]
    fn el_percentil_99_de_cien_pixeles_ignora_al_unico_outlier() {
        // 99 píxeles en el nivel 20 y 1 en 255: el rango 99 cae en el nivel 20.
        let h = hist(&[(20, 99), (255, 1)]);
        assert!((percentile(&h, 9900) - 20.0 / 255.0).abs() < 1e-6);
    }

    #[test]
    fn el_percentil_99_y_medio_de_doscientos_pixeles_ignora_al_unico_outlier() {
        // 199 en el nivel 60 y 1 en 255: 0.995 × 200 = 199 exacto, no 200.
        let h = hist(&[(60, 199), (255, 1)]);
        assert!((percentile(&h, 9950) - 60.0 / 255.0).abs() < 1e-6);
    }

    #[test]
    fn un_unico_pixel_blanco_no_hace_oscurecer_a_una_imagen_subexpuesta() {
        let g = auto_exposure_gain(&hist(&[(40, 99), (255, 1)]));
        assert!(g > 1.5, "{g}");
    }

    #[test]
    fn la_media_del_histograma_se_normaliza_a_cero_uno() {
        assert!((histogram_mean(&hist(&[(255, 10)])) - 1.0).abs() < 1e-6);
        assert!((histogram_mean(&hist(&[(0, 5), (255, 5)])) - 0.5).abs() < 1e-6);
        assert_eq!(histogram_mean(&[0u32; 256]), 0.0);
    }

    #[test]
    fn una_imagen_subexpuesta_se_aclara() {
        let g = auto_exposure_gain(&hist(&[(100, 1000)]));
        assert!(g > 1.1, "{g}");
    }

    #[test]
    fn una_imagen_sobreexpuesta_se_oscurece() {
        let g = auto_exposure_gain(&hist(&[(200, 1000)]));
        assert!(g < 0.9, "{g}");
    }

    #[test]
    fn una_imagen_bien_expuesta_casi_no_cambia() {
        let g = auto_exposure_gain(&hist(&[(128, 1000)]));
        assert!((g - 1.0).abs() < 0.02, "{g}");
    }

    #[test]
    fn un_histograma_vacio_da_ganancia_neutra_de_exposicion() {
        assert_eq!(auto_exposure_gain(&[0u32; 256]), 1.0);
    }

    #[test]
    fn la_exposicion_no_quema_las_altas_luces() {
        // Media baja (~0.16) pero el 10 % de los píxeles ya está casi en blanco:
        // aclarar hasta la media objetivo (x3) los quemaría. El techo lo frena.
        let h = hist(&[(20, 900), (240, 100)]);
        let g = auto_exposure_gain(&h);
        assert!(g < 1.1, "{g}");
        assert!(g * 240.0 / 255.0 <= 0.96, "{g}");
    }

    #[test]
    fn la_ganancia_de_exposicion_se_acota_a_la_mitad_y_al_doble() {
        assert_eq!(auto_exposure_gain(&hist(&[(0, 1000)])), 2.0);
        assert_eq!(auto_exposure_gain(&hist(&[(5, 1000)])), 2.0);
        assert_eq!(auto_exposure_gain(&hist(&[(255, 1000)])), 0.5);
    }

    #[test]
    fn el_balance_de_blancos_baja_el_canal_dominante_y_sube_los_otros() {
        let [r, g, b] = gray_world_gains([0.6, 0.3, 0.3]);
        assert!(r < 1.0, "{r}");
        assert!(g > 1.0 && b > 1.0, "{g} {b}");
        // Tras corregir, los tres promedios coinciden.
        assert!((0.6 * r - 0.3 * g).abs() < 1e-4);
        assert!((0.3 * g - 0.3 * b).abs() < 1e-4);
    }

    #[test]
    fn una_imagen_ya_neutra_tiene_ganancias_de_identidad() {
        for g in gray_world_gains([0.4, 0.4, 0.4]) {
            assert!((g - 1.0).abs() < 1e-5, "{g}");
        }
    }

    #[test]
    fn una_imagen_negra_no_se_balancea() {
        assert_eq!(gray_world_gains([0.0, 0.0, 0.0]), [1.0, 1.0, 1.0]);
    }

    #[test]
    fn las_ganancias_del_balance_se_acotan() {
        let [r, g, _] = gray_world_gains([0.9, 0.01, 0.01]);
        assert_eq!(r, 0.5);
        assert_eq!(g, 2.0);
    }

    #[test]
    fn un_histograma_de_bajo_contraste_se_estira() {
        let h = hist(&[(80, 100), (160, 100)]);
        let (negro, blanco) = auto_contrast_levels(&h);
        assert!((negro - 80.0 / 255.0).abs() < 1e-6, "{negro}");
        assert!((blanco - 160.0 / 255.0).abs() < 1e-6, "{blanco}");
    }

    #[test]
    fn una_imagen_plana_no_se_estira() {
        assert_eq!(auto_contrast_levels(&hist(&[(128, 1000)])), (0.0, 1.0));
        // Rango menor al mínimo (7/255 ≈ 0.027 < 0.05): también es identidad.
        assert_eq!(
            auto_contrast_levels(&hist(&[(128, 500), (135, 500)])),
            (0.0, 1.0)
        );
        assert_eq!(auto_contrast_levels(&[0u32; 256]), (0.0, 1.0));
    }

    #[test]
    fn una_imagen_a_rango_pleno_no_se_estira() {
        let h = hist(&[(0, 500), (255, 500)]);
        assert_eq!(auto_contrast_levels(&h), (0.0, 1.0));
    }

    #[test]
    fn las_ganancias_de_canal_multiplican_y_acotan() {
        let mut img = lisa(2, 2, [100, 200, 50]).to_rgb8();
        apply_channel_gains(&mut img, [2.0, 2.0, 0.5]);
        assert_eq!(img.get_pixel(0, 0).0, [200, 255, 25]);
    }

    #[test]
    fn unas_ganancias_neutras_dejan_la_imagen_igual() {
        let orig = rejilla(5, 5).to_rgb8();
        let mut img = orig.clone();
        apply_channel_gains(&mut img, [1.0, 1.0, 1.0]);
        assert_eq!(img, orig);
    }

    #[test]
    fn los_niveles_remapean_negro_y_blanco_a_los_extremos() {
        let mut img = mitades(4, 2, [80, 80, 80], [160, 160, 160]).to_rgb8();
        apply_levels(&mut img, 80.0 / 255.0, 160.0 / 255.0);
        assert_eq!(img.get_pixel(0, 0).0, [0, 0, 0]);
        assert_eq!(img.get_pixel(3, 0).0, [255, 255, 255]);
    }

    #[test]
    fn unos_niveles_neutros_o_degenerados_no_tocan_la_imagen() {
        let orig = rejilla(5, 5).to_rgb8();
        for (negro, blanco) in [(0.0, 1.0), (0.6, 0.6), (0.7, 0.3)] {
            let mut img = orig.clone();
            apply_levels(&mut img, negro, blanco);
            assert_eq!(img, orig, "{negro} {blanco}");
        }
    }

    #[test]
    fn los_ajustes_automaticos_apagados_no_tocan_la_imagen() {
        let mut img = degrade_oscuro_con_tinte().to_rgb8();
        let orig = img.clone();
        apply_auto(&mut img, &EditSettings::default());
        assert_eq!(img, orig);
    }

    #[test]
    fn cada_ajuste_automatico_deja_de_ser_identidad() {
        assert!(!con(|s| s.auto_exposure = true).is_identity());
        assert!(!con(|s| s.auto_color = true).is_identity());
        assert!(!con(|s| s.white_balance = true).is_identity());
    }

    #[test]
    fn los_ajustes_automaticos_sobreviven_a_normalizar() {
        let n = con(|s| {
            s.auto_exposure = true;
            s.auto_color = true;
            s.white_balance = true;
        })
        .normalize();
        assert!(n.auto_exposure && n.auto_color && n.white_balance);
    }

    #[test]
    fn los_ajustes_automaticos_viajan_en_camel_case_y_un_json_viejo_los_apaga() {
        let s = con(|s| {
            s.auto_exposure = true;
            s.auto_color = true;
            s.white_balance = true;
        });
        let json = serde_json::to_string(&s).unwrap();
        assert!(json.contains("\"autoExposure\":true"), "{json}");
        assert!(json.contains("\"autoColor\":true"), "{json}");
        assert!(json.contains("\"whiteBalance\":true"), "{json}");
        // Un JSON viejo, sin los campos, se lee con los automáticos apagados.
        let mut viejo = serde_json::to_value(EditSettings::default()).unwrap();
        let campos = viejo.as_object_mut().unwrap();
        for k in ["autoExposure", "autoColor", "whiteBalance"] {
            campos.remove(k);
        }
        let viejo: EditSettings = serde_json::from_value(viejo).unwrap();
        assert!(!viejo.auto_exposure && !viejo.auto_color && !viejo.white_balance);
    }

    #[test]
    fn solo_un_ajuste_automatico_activo_cambia_la_imagen() {
        let orig = degrade_oscuro_con_tinte();
        for s in [
            con(|s| s.auto_exposure = true),
            con(|s| s.auto_color = true),
            con(|s| s.white_balance = true),
        ] {
            assert_ne!(s.apply(&orig).to_rgb8(), orig.to_rgb8(), "{s:?}");
        }
    }

    #[test]
    fn una_imagen_oscura_sale_mas_clara_con_auto_exposicion() {
        let out = con(|s| s.auto_exposure = true).apply(&lisa(4, 4, [40, 40, 40]));
        let p = pixel(&out, 0, 0);
        assert!(p[0] > 60, "{p:?}");
    }

    #[test]
    fn una_imagen_clara_sale_mas_oscura_con_auto_exposicion() {
        let out = con(|s| s.auto_exposure = true).apply(&lisa(4, 4, [220, 220, 220]));
        assert!(pixel(&out, 0, 0)[0] < 200);
    }

    #[test]
    fn una_imagen_con_tinte_sale_menos_tintada_con_balance_de_blancos() {
        let orig = lisa(4, 4, [200, 100, 100]);
        let out = con(|s| s.white_balance = true).apply(&orig);
        assert!(dispersion(pixel(&out, 0, 0)) < dispersion(pixel(&orig, 0, 0)) / 2);
    }

    #[test]
    fn el_auto_color_estira_una_imagen_de_bajo_contraste() {
        let out = con(|s| s.auto_color = true).apply(&mitades(20, 4, [80; 3], [160; 3]));
        assert_eq!(pixel(&out, 0, 0), [0, 0, 0]);
        assert_eq!(pixel(&out, 19, 0), [255, 255, 255]);
    }

    #[test]
    fn una_imagen_lisa_y_neutra_casi_no_cambia_con_los_tres_automaticos() {
        let orig = lisa(8, 8, [128, 128, 128]);
        let out = con(|s| {
            s.auto_exposure = true;
            s.auto_color = true;
            s.white_balance = true;
        })
        .apply(&orig);
        for c in 0..3 {
            let d = (pixel(&out, 3, 3)[c] as i32 - 128).abs();
            assert!(d <= 2, "{:?}", pixel(&out, 3, 3));
        }
    }

    #[test]
    fn una_imagen_negra_no_se_rompe_con_los_tres_automaticos() {
        let out = con(|s| {
            s.auto_exposure = true;
            s.auto_color = true;
            s.white_balance = true;
        })
        .apply(&lisa(4, 4, [0, 0, 0]));
        assert_eq!(pixel(&out, 1, 1), [0, 0, 0]);
    }

    #[test]
    fn los_ajustes_automaticos_miden_solo_la_region_recortada() {
        // Izquierda oscura, derecha clara; recortada a la oscura, la exposición
        // se mide sobre ella y la aclara el doble (tope de la ganancia).
        let orig = mitades(20, 4, [40; 3], [220; 3]);
        let out = con(|s| {
            s.crop = Some(recorte(0.0, 0.0, 0.5, 1.0));
            s.auto_exposure = true;
        })
        .apply(&orig);
        assert_eq!(pixel(&out, 0, 0), [80, 80, 80]);
    }

    #[test]
    fn el_color_manual_se_aplica_encima_de_los_automaticos() {
        let base = con(|s| s.auto_exposure = true).apply(&lisa(4, 4, [40; 3]));
        let con_brillo = con(|s| {
            s.auto_exposure = true;
            s.brightness = 0.5;
        })
        .apply(&lisa(4, 4, [40; 3]));
        assert!(pixel(&con_brillo, 0, 0)[0] < pixel(&base, 0, 0)[0]);
    }
}
