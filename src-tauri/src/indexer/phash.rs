//! Hash perceptual (dHash) y agrupamiento de candidatos a duplicado.
//!
//! El dHash resume una imagen en 64 bits que casi no cambian cuando la imagen
//! se recomprime o se reescala: por eso dos copias de una foto —y una versión
//! redimensionada— caen a hashes muy parecidos, mientras que fotos distintas
//! quedan lejos. La cercanía se mide con la distancia de Hamming (cuántos bits
//! difieren), y el agrupamiento junta las que están a menos de un umbral.
//!
//! Se calcula sobre el crate `image` que ya usa la galería para las miniaturas,
//! sin ninguna dependencia nueva, y toda la lógica es pura: recibe una imagen o
//! una lista de hashes y no toca disco ni base, así que se prueba directo.

use image::DynamicImage;

/// Ancho de la grilla reducida con la que se arma el hash. Se compara cada
/// píxel con el de su derecha, así que con 9 columnas salen 8 comparaciones por
/// fila.
const HASH_WIDTH: u32 = 9;
/// Alto de la grilla reducida: 8 filas × 8 comparaciones = 64 bits.
const HASH_HEIGHT: u32 = 8;

/// Umbral por omisión, en bits, para considerar dos imágenes candidatas a
/// duplicado. Una copia exacta da distancia 0 y una versión reescalada o
/// recomprimida suele quedar por debajo de 10; fotos distintas quedan bastante
/// más lejos. No es una decisión cerrada: es el valor con el que agrupa el
/// índice si nadie pide otro.
pub const DEFAULT_THRESHOLD: u32 = 10;

/// Calcula el dHash de una imagen.
///
/// Reduce la imagen a `HASH_WIDTH`×`HASH_HEIGHT` en escala de grises y arma un
/// bit por cada par de píxeles horizontales adyacentes: 1 si el de la izquierda
/// es más claro que el de la derecha, 0 si no. El resultado no depende del
/// tamaño ni del formato original, sólo del gradiente de brillo, que es lo que
/// sobrevive a una recompresión o a un reescalado.
pub fn dhash(image: &DynamicImage) -> u64 {
    // `Triangle` (bilineal) promedia al achicar, así que dos tamaños distintos
    // de la misma foto convergen a la misma grilla reducida.
    let small = image
        .resize_exact(
            HASH_WIDTH,
            HASH_HEIGHT,
            image::imageops::FilterType::Triangle,
        )
        .to_luma8();

    let mut hash: u64 = 0;
    let mut bit = 0;
    for y in 0..HASH_HEIGHT {
        for x in 0..(HASH_WIDTH - 1) {
            let left = small.get_pixel(x, y)[0];
            let right = small.get_pixel(x + 1, y)[0];
            if left > right {
                hash |= 1 << bit;
            }
            bit += 1;
        }
    }
    hash
}

/// Distancia de Hamming entre dos hashes: cuántos bits difieren. Cero significa
/// hashes idénticos.
pub fn hamming_distance(a: u64, b: u64) -> u32 {
    (a ^ b).count_ones()
}

/// Mínimo y máximo de bits prendidos para que un hash cuente como fiable. Fuera
/// de este rango la imagen es casi plana (ver [`is_reliable`]).
const MIN_RELIABLE_BITS: u32 = 4;
const MAX_RELIABLE_BITS: u32 = 60;

/// Si un hash sirve para agrupar o es demasiado pobre para confiar en él.
///
/// Una imagen casi uniforme —un fondo liso, una captura toda negra o toda
/// blanca, una miniatura de color sólido— da un dHash de casi todos ceros (o
/// casi todos unos). Dos imágenes planas sin relación caerían a distancia cero
/// y se agruparían como si fueran la misma, y con un botón de papelera al lado
/// eso es peligroso. Un hash con muy pocos bits prendidos o apagados no se
/// guarda: es preferible no agrupar un par real de imágenes planas antes que
/// agrupar dos que no tienen nada que ver.
pub fn is_reliable(hash: u64) -> bool {
    (MIN_RELIABLE_BITS..=MAX_RELIABLE_BITS).contains(&hash.count_ones())
}

/// Agrupa los ids cuyos hashes están a distancia de Hamming ≤ `threshold`.
///
/// Dos imágenes quedan en el mismo grupo cuando están lo bastante cerca, y la
/// relación se propaga: si A es parecida a B y B a C, las tres caen juntas
/// aunque A y C estén un poco más lejos (unión de conjuntos disjuntos). Sólo se
/// devuelven los grupos con dos o más elementos —los candidatos a duplicado—;
/// una imagen sola no es un duplicado de nada.
///
/// Los ids dentro de cada grupo y los grupos entre sí salen ordenados, para que
/// el resultado sea estable y fácil de probar.
pub fn group_duplicates(items: &[(i64, u64)], threshold: u32) -> Vec<Vec<i64>> {
    let n = items.len();
    let mut parent: Vec<usize> = (0..n).collect();

    // Unión de conjuntos disjuntos con compresión de caminos. `find` deja cada
    // nodo apuntando a la raíz de su grupo.
    fn find(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }

    for i in 0..n {
        for j in (i + 1)..n {
            if hamming_distance(items[i].1, items[j].1) <= threshold {
                let ri = find(&mut parent, i);
                let rj = find(&mut parent, j);
                if ri != rj {
                    parent[ri] = rj;
                }
            }
        }
    }

    // Juntar los ids por raíz.
    let mut groups: std::collections::HashMap<usize, Vec<i64>> = std::collections::HashMap::new();
    for (i, item) in items.iter().enumerate() {
        let root = find(&mut parent, i);
        groups.entry(root).or_default().push(item.0);
    }

    let mut result: Vec<Vec<i64>> = groups.into_values().filter(|g| g.len() >= 2).collect();
    for g in &mut result {
        g.sort_unstable();
    }
    // Los grupos se ordenan por su primer id, que ya es el menor de cada uno.
    result.sort_unstable_by_key(|g| g[0]);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{imageops::FilterType, DynamicImage, ImageBuffer, Rgb};

    /// Imagen con un gradiente diagonal suave más una franja oscura vertical:
    /// determinista y con estructura de brillo que el dHash puede ver.
    fn paisaje(ancho: u32, alto: u32) -> DynamicImage {
        let img = ImageBuffer::from_fn(ancho, alto, |x, y| {
            let fx = x as f32 / ancho as f32;
            let fy = y as f32 / alto as f32;
            let mut v = 40.0 + 120.0 * fx + 60.0 * fy;
            if (0.3..0.45).contains(&fx) {
                v -= 70.0;
            }
            let v = v.clamp(0.0, 255.0) as u8;
            Rgb([v, v, v])
        });
        DynamicImage::ImageRgb8(img)
    }

    /// Otra imagen, de estructura de brillo claramente distinta: damero de
    /// bloques con el gradiente al revés.
    fn damero(ancho: u32, alto: u32) -> DynamicImage {
        let img = ImageBuffer::from_fn(ancho, alto, |x, y| {
            let bloque = ((x * 5 / ancho) + (y * 5 / alto)) % 2;
            let fx = x as f32 / ancho as f32;
            let base = if bloque == 0 { 200.0 } else { 50.0 };
            let v = (base - 40.0 * fx).clamp(0.0, 255.0) as u8;
            Rgb([v, v, v])
        });
        DynamicImage::ImageRgb8(img)
    }

    #[test]
    fn la_distancia_de_hamming_cuenta_los_bits_distintos() {
        assert_eq!(hamming_distance(0, 0), 0);
        assert_eq!(hamming_distance(0xDEAD_BEEF, 0xDEAD_BEEF), 0);
        assert_eq!(hamming_distance(0, u64::MAX), 64);
        assert_eq!(hamming_distance(0b1010, 0b0110), 2);
        assert_eq!(hamming_distance(1, 0), 1);
    }

    #[test]
    fn la_distancia_de_hamming_es_simetrica() {
        let (a, b) = (0x0123_4567_89AB_CDEF_u64, 0xFEDC_BA98_7654_3210_u64);
        assert_eq!(hamming_distance(a, b), hamming_distance(b, a));
    }

    #[test]
    fn dos_copias_exactas_dan_el_mismo_hash() {
        let a = paisaje(200, 120);
        let b = a.clone();
        assert_eq!(hamming_distance(dhash(&a), dhash(&b)), 0);
    }

    #[test]
    fn el_hash_de_una_imagen_con_gradiente_no_es_cero() {
        // Un hash en cero significaría que no mira la imagen.
        assert_ne!(dhash(&paisaje(200, 120)), 0);
    }

    #[test]
    fn una_version_redimensionada_queda_cerca_de_la_original() {
        let original = paisaje(400, 240);
        let mitad = original.resize_exact(200, 120, FilterType::Triangle);
        let ida_y_vuelta = mitad.resize_exact(400, 240, FilterType::Triangle);
        let otro_tamano = original.resize_exact(333, 199, FilterType::Lanczos3);

        let h = dhash(&original);
        assert!(hamming_distance(h, dhash(&mitad)) <= DEFAULT_THRESHOLD);
        assert!(hamming_distance(h, dhash(&ida_y_vuelta)) <= DEFAULT_THRESHOLD);
        assert!(hamming_distance(h, dhash(&otro_tamano)) <= DEFAULT_THRESHOLD);
    }

    #[test]
    fn una_imagen_distinta_queda_lejos_de_la_original() {
        let h = dhash(&paisaje(400, 240));
        let otra = dhash(&damero(400, 240));
        assert!(
            hamming_distance(h, otra) > DEFAULT_THRESHOLD,
            "distancia {} no supera el umbral",
            hamming_distance(h, otra)
        );
    }

    #[test]
    fn las_copias_y_la_redimensionada_caen_en_un_grupo_y_la_distinta_queda_afuera() {
        let original = paisaje(400, 240);
        let copia = original.clone();
        let chica = original.resize_exact(200, 120, FilterType::Triangle);
        let distinta = damero(400, 240);

        let items = [
            (1, dhash(&original)),
            (2, dhash(&copia)),
            (3, dhash(&chica)),
            (4, dhash(&distinta)),
        ];
        assert_eq!(
            group_duplicates(&items, DEFAULT_THRESHOLD),
            vec![vec![1, 2, 3]]
        );
    }

    #[test]
    fn sin_pares_cercanos_no_hay_grupos() {
        let items = [(1, 0u64), (2, u64::MAX), (3, 0xFFFF_FFFF_0000_0000)];
        assert!(group_duplicates(&items, DEFAULT_THRESHOLD).is_empty());
    }

    #[test]
    fn una_lista_vacia_o_de_un_elemento_no_da_grupos() {
        assert!(group_duplicates(&[], DEFAULT_THRESHOLD).is_empty());
        assert!(group_duplicates(&[(7, 123)], DEFAULT_THRESHOLD).is_empty());
    }

    #[test]
    fn el_umbral_es_inclusivo() {
        // 3 bits de diferencia.
        let items = [(1, 0b0000), (2, 0b0111)];
        assert_eq!(group_duplicates(&items, 3), vec![vec![1, 2]]);
        assert!(group_duplicates(&items, 2).is_empty());
    }

    #[test]
    fn el_umbral_cero_solo_agrupa_hashes_idénticos() {
        let items = [(1, 5), (2, 5), (3, 4)];
        assert_eq!(group_duplicates(&items, 0), vec![vec![1, 2]]);
    }

    #[test]
    fn la_cercania_se_propaga_de_forma_transitiva() {
        // A~B (2 bits) y B~C (2 bits), pero A y C difieren en 4 > umbral 2.
        let a = 0b0000_0000;
        let b = 0b0000_0011;
        let c = 0b0000_1111;
        assert!(hamming_distance(a, c) > 2);
        let items = [(1, a), (2, b), (3, c)];
        assert_eq!(group_duplicates(&items, 2), vec![vec![1, 2, 3]]);
    }

    #[test]
    fn los_grupos_y_sus_ids_salen_ordenados_aunque_la_entrada_no_lo_este() {
        let lejos = 0xFFFF_FFFF_FFFF_FFFF_u64;
        let items = [(9, lejos), (5, 0), (8, lejos), (2, 0), (7, lejos), (4, 0)];
        assert_eq!(
            group_duplicates(&items, 0),
            vec![vec![2, 4, 5], vec![7, 8, 9]]
        );
    }

    #[test]
    fn el_resultado_no_depende_del_orden_de_entrada() {
        let mut items = vec![
            (1, 0u64),
            (2, 1),
            (3, u64::MAX),
            (4, u64::MAX - 1),
            (5, 0xF0F0),
        ];
        let esperado = group_duplicates(&items, 2);
        items.reverse();
        assert_eq!(group_duplicates(&items, 2), esperado);
        assert_eq!(esperado, vec![vec![1, 2], vec![3, 4]]);
    }

    #[test]
    fn un_hash_normal_es_fiable_y_los_extremos_no() {
        assert!(is_reliable(0x0F0F_F0F0_1234_5678));
        assert!(is_reliable(0b1111)); // 4 bits: el mínimo
        assert!(!is_reliable(0b111)); // 3 bits
        assert!(!is_reliable(0));
        assert!(!is_reliable(u64::MAX));
        assert!(is_reliable(u64::MAX >> 4)); // 60 bits: el máximo
        assert!(!is_reliable(u64::MAX >> 3)); // 61 bits
        assert!(!is_reliable(1 << 63));
    }

    #[test]
    fn una_imagen_plana_da_un_hash_poco_fiable() {
        for color in [0u8, 128, 255] {
            let plana = DynamicImage::ImageRgb8(ImageBuffer::from_pixel(300, 200, Rgb([color; 3])));
            assert!(
                !is_reliable(dhash(&plana)),
                "el color {color} dio un hash fiable"
            );
        }
        // Una con estructura sí lo es.
        assert!(is_reliable(dhash(&paisaje(400, 240))));
    }

    #[test]
    fn dos_imagenes_planas_distintas_no_se_agrupan_si_se_filtran_por_fiabilidad() {
        let negra = dhash(&DynamicImage::ImageRgb8(ImageBuffer::from_pixel(
            100,
            100,
            Rgb([0; 3]),
        )));
        let blanca = dhash(&DynamicImage::ImageRgb8(ImageBuffer::from_pixel(
            100,
            100,
            Rgb([255; 3]),
        )));
        // Sin el filtro caerían en el mismo grupo: ése es el falso positivo.
        assert_eq!(hamming_distance(negra, blanca), 0);
        assert!(!is_reliable(negra) && !is_reliable(blanca));
    }
}
