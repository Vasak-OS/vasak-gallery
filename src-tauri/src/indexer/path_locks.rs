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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn dos_operaciones_sobre_la_misma_ruta_no_se_solapan() {
        let ruta = Path::new("/prueba/path_locks/misma-ruta.jpg");
        // Leer, esperar y escribir: sin exclusión ambos leen 0 y el total es 1.
        let contador = AtomicU32::new(0);
        std::thread::scope(|s| {
            for _ in 0..2 {
                s.spawn(|| {
                    with_path_lock(ruta, || {
                        let leido = contador.load(Ordering::SeqCst);
                        std::thread::sleep(Duration::from_millis(50));
                        contador.store(leido + 1, Ordering::SeqCst);
                    });
                });
            }
        });

        assert_eq!(contador.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn rutas_distintas_no_se_bloquean_entre_si() {
        let a = Path::new("/prueba/path_locks/distinta-a.jpg");
        let b = Path::new("/prueba/path_locks/distinta-b.jpg");
        let (a_dentro_tx, a_dentro_rx) = mpsc::channel();
        let (b_dentro_tx, b_dentro_rx) = mpsc::channel();

        // Cada hilo avisa que está dentro de su candado y espera al otro: sólo
        // terminan si ambos candados se sostienen a la vez. Si las rutas se
        // bloquearan, la prueba se colgaría (y el runner la corta por tiempo).
        std::thread::scope(|s| {
            s.spawn(move || {
                with_path_lock(a, || {
                    a_dentro_tx.send(()).unwrap();
                    b_dentro_rx.recv().unwrap();
                });
            });
            s.spawn(move || {
                with_path_lock(b, || {
                    b_dentro_tx.send(()).unwrap();
                    a_dentro_rx.recv().unwrap();
                });
            });
        });
    }

    #[test]
    fn el_candado_se_poda_del_registro_cuando_nadie_lo_usa() {
        let ruta = Path::new("/prueba/path_locks/poda.jpg");

        let r = with_path_lock(ruta, || {
            assert!(PATH_LOCKS.lock().unwrap().contains_key(ruta));
            7
        });

        assert_eq!(r, 7, "devuelve lo que devuelve la operación");
        assert!(!PATH_LOCKS.lock().unwrap().contains_key(ruta));
    }

    #[test]
    fn el_candado_no_se_poda_si_otro_hilo_lo_sigue_usando() {
        let ruta = Path::new("/prueba/path_locks/no-poda.jpg");
        let (dentro_tx, dentro_rx) = mpsc::channel();
        let (seguir_tx, seguir_rx) = mpsc::channel::<()>();

        std::thread::scope(|s| {
            // El hilo A sostiene el candado hasta que se lo indiquen.
            s.spawn(move || {
                with_path_lock(ruta, || {
                    dentro_tx.send(()).unwrap();
                    seguir_rx.recv().unwrap();
                });
            });
            dentro_rx.recv().unwrap();

            // B espera el candado en otro hilo; cuando A lo suelta y B termina,
            // recién ahí se poda. Mientras A lo tiene, la entrada tiene que seguir.
            let b = s.spawn(|| with_path_lock(ruta, || ()));
            std::thread::sleep(Duration::from_millis(50));
            let sigue_mientras_se_usa = PATH_LOCKS.lock().unwrap().contains_key(ruta);
            // Se libera al hilo A antes de afirmar: un fallo no debe dejarlo colgado.
            seguir_tx.send(()).unwrap();
            b.join().unwrap();
            assert!(sigue_mientras_se_usa);
        });

        assert!(!PATH_LOCKS.lock().unwrap().contains_key(ruta));
    }

    #[test]
    fn un_candado_envenenado_por_un_panic_se_recupera() {
        let ruta = Path::new("/prueba/path_locks/envenenado.jpg");
        let panico = std::panic::catch_unwind(|| {
            with_path_lock(ruta, || panic!("falla dentro del candado"));
        });
        assert!(panico.is_err());

        // La siguiente operación sobre la misma ruta no debe fallar por el veneno.
        assert_eq!(with_path_lock(ruta, || 1), 1);
        // El panic salteó la poda; se limpia a mano para no dejar rastro.
        PATH_LOCKS.lock().unwrap().remove(ruta);
    }
}
