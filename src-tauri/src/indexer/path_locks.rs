//! Candados por ruta: serializan las operaciones que combinan el sidecar XMP de
//! una foto con la cache del índice, de modo que nunca se pisen entre sí sobre la
//! **misma** ruta. Dos rutas distintas no se bloquean, así que el escaneo en
//! paralelo no pierde rendimiento salvo en la foto puntual que se está editando.
//!
//! El caso que cierran: el guardado de una edición ([`commit_sidecar_edit`]) es
//! escribir-el-sidecar → actualizar-la-cache → (si la cache falla) revertir-el-
//! sidecar; en la ventana entre la escritura y la reversión el sidecar tiene un
//! valor que todavía no se confirmó. Un escaneo de fondo que leyera ese sidecar
//! transitorio y lo copiara a la cache dejaría guardado un puntaje o una etiqueta
//! que la persona no llegó a confirmar. Tomar el mismo candado en el guardado y en
//! el punto del escaneo que aplica el sidecar a la cache vuelve esa secuencia
//! atómica: el escaneo espera a que la reversión termine y lee el valor revertido.
//!
//! [`commit_sidecar_edit`]: crate::indexer::commands
//!
//! La misma pieza sirve para serializar escaneos concurrentes sobre una ruta
//! (seguimiento #78); acá sólo se usa para la carrera escaneo↔guardado (#74).

use once_cell::sync::Lazy;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Registro de candados vivos, uno por ruta. Se poda cuando nadie lo usa (ver
/// [`with_path_lock`]) para que no crezca con cada foto que toca el escaneo.
static PATH_LOCKS: Lazy<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

/// El candado de `path`, creándolo si no existía. El dato guardado es `()`: sólo
/// importa la exclusión mutua, no hay estado que un panic pueda corromper, así que
/// un candado envenenado se recupera con `into_inner`.
fn path_lock(path: &Path) -> Arc<Mutex<()>> {
    let mut registry = PATH_LOCKS.lock().unwrap_or_else(|e| e.into_inner());
    registry
        .entry(path.to_path_buf())
        .or_insert_with(|| Arc::new(Mutex::new(())))
        .clone()
}

/// Corre `f` con el candado de `path` tomado, serializándola con cualquier otra
/// operación que también lo tome sobre la misma ruta. Al salir, si este era el
/// único que tenía el candado, lo saca del registro para acotar la memoria.
///
/// La poda compara `strong_count == 2`: una referencia es la del mapa y la otra es
/// `lock` acá; que no haya una tercera significa que ningún otro hilo está dentro
/// de `path_lock` ni esperando el guard, y ambas comprobaciones —el clon en
/// `path_lock` y esta poda— ocurren bajo el candado del registro, así que no hay
/// carrera. (Un panic dentro de `f` saltea la poda y deja colgada una entrada por
/// ruta: acotado y recuperable; no está en el camino caliente.)
pub(crate) fn with_path_lock<R>(path: &Path, f: impl FnOnce() -> R) -> R {
    let lock = path_lock(path);
    let out = {
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        f()
        // El guard se suelta acá, antes de tomar el candado del registro para
        // podar: así no se anida un candado dentro del otro.
    };
    let mut registry = PATH_LOCKS.lock().unwrap_or_else(|e| e.into_inner());
    if Arc::strong_count(&lock) == 2 {
        registry.remove(path);
    }
    out
}
