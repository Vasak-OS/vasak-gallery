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
    for i in 0..n {
        let root = find(&mut parent, i);
        groups.entry(root).or_default().push(items[i].0);
    }

    let mut result: Vec<Vec<i64>> = groups.into_values().filter(|g| g.len() >= 2).collect();
    for g in &mut result {
        g.sort_unstable();
    }
    // Los grupos se ordenan por su primer id, que ya es el menor de cada uno.
    result.sort_unstable_by_key(|g| g[0]);
    result
}
