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
//! La misma pieza cierra dos carreras sobre la MISMA ruta: la del escaneo contra
//! un guardado de edición (#74) y la de dos escaneos concurrentes entre sí (#78,
//! single-flight: el segundo en tomar el candado ve la firma que dejó el primero y
//! no rehace el trabajo). En rutas distintas no hay bloqueo.

use once_cell::sync::Lazy;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Registro de candados vivos, uno por ruta. Se poda cuando nadie lo usa (ver
/// [`with_path_lock`]) para que no crezca con cada foto que toca el escaneo.
static PATH_LOCKS: Lazy<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

/// La clave del candado de una foto: su directorio padre canonicalizado más el
/// nombre del archivo. Canonicalizar resuelve los symlinks y los segmentos `..`,
/// así que dos grafías de la misma foto —`a/b.jpg` y `a/../a/b.jpg`, o un symlink
/// de la carpeta— caen en la MISMA clave y comparten candado. Sin esto, un escaneo
/// por la grafía alias tomaría otro candado y la carrera que cierra este módulo
/// volvería a abrirse por aliasing de ruta. Las rutas crudas se siguen usando para
/// la cache SQLite: esto sólo elige el mutex. Si el padre no se puede canonicalizar
/// (no existe, sin permiso), se cae al padre crudo —no peor que indexar por la ruta
/// cruda— sin romper nada.
fn lock_key(path: &Path) -> PathBuf {
    let parent = path.parent().unwrap_or(path);
    let canonical = std::fs::canonicalize(parent).unwrap_or_else(|_| parent.to_path_buf());
    match path.file_name() {
        Some(name) => canonical.join(name),
        None => canonical,
    }
}

/// El candado de una clave ya resuelta (`lock_key`), creándolo si no existía. El
/// dato guardado es `()`: sólo importa la exclusión mutua, no hay estado que un
/// panic pueda corromper, así que un candado envenenado se recupera con `into_inner`.
fn path_lock(key: &Path) -> Arc<Mutex<()>> {
    let mut registry = PATH_LOCKS.lock().unwrap_or_else(|e| e.into_inner());
    registry
        .entry(key.to_path_buf())
        .or_insert_with(|| Arc::new(Mutex::new(())))
        .clone()
}

/// Corre `f` con el candado de `path` tomado, serializándola con cualquier otra
/// operación que también lo tome sobre la misma ruta. Al salir, si este era el
/// único que tenía el candado, lo saca del registro para acotar la memoria.
///
/// La poda compara `strong_count == 2`: una referencia es la del mapa y la otra es
/// `lock` acá; que no haya una tercera significa que ningún otro hilo está dentro
/// de `path_lock` ni esperando el guard, y las dos operaciones del registro —el
/// clon en `path_lock` y esta poda— ocurren bajo su candado, así que no hay
/// carrera. La referencia local se suelta TAMBIÉN bajo ese candado, antes de
/// liberarlo: si se liberara el registro con `lock` todavía vivo, otra llamada
/// podría consultar `strong_count` en ese hueco, contar esta referencia de más y
/// saltear la poda igual que nosotros, dejando una entrada ociosa en el mapa. (Un
/// panic dentro de `f` saltea la poda y deja colgada una entrada por ruta: acotado
/// y recuperable; no está en el camino caliente.)
pub(crate) fn with_path_lock<R>(path: &Path, f: impl FnOnce() -> R) -> R {
    let key = lock_key(path);
    let lock = path_lock(&key);
    let out = {
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        f()
        // El guard se suelta acá, antes de tomar el candado del registro para
        // podar: así no se anida un candado dentro del otro.
    };
    let mut registry = PATH_LOCKS.lock().unwrap_or_else(|e| e.into_inner());
    if Arc::strong_count(&lock) == 2 {
        registry.remove(&key);
    }
    // Soltar la referencia local con el registro todavía tomado (ver doc): recién
    // después se libera el candado del registro.
    drop(lock);
    drop(registry);
    out
}

/// Sólo para pruebas: cuántos hilos tienen el candado de `path` en la mano además de
/// quien lo sostiene (el que llama desde dentro de [`with_path_lock`]), es decir,
/// cuántos ya pasaron por `path_lock` y están esperando el guard. Permite sincronizar
/// una prueba con «el otro hilo ya está bloqueado en el candado» sin dormir.
#[cfg(test)]
pub(crate) fn esperando(path: &Path) -> usize {
    let registry = PATH_LOCKS.lock().unwrap_or_else(|e| e.into_inner());
    registry
        .get(&lock_key(path))
        .map_or(0, |lock| Arc::strong_count(lock).saturating_sub(2))
}

/// Sólo para pruebas: corre `lector` en otro hilo mientras ESTE hilo sostiene el candado
/// de `path`, simulando un guardado concurrente a mitad de camino (el estado que deja
/// ese guardado entre estampar el sidecar y actualizar la fila ya está preparado por
/// quien llama). Si `lector` toma el candado, queda bloqueado y recién entonces se
/// llama a `cerrar_guardado` (que completa el guardado: actualiza la fila) y se suelta
/// el candado, así que el lector ve el estado final coherente. Si NO lo toma, termina
/// de inmediato y ve el estado intermedio: es lo que hace rojo a un lector sin candado.
/// Sin dormir: se espera a que el hilo esté bloqueado o haya terminado.
#[cfg(test)]
pub(crate) fn leer_durante_un_guardado<R: Send>(
    path: &Path,
    lector: impl FnOnce() -> R + Send,
    cerrar_guardado: impl FnOnce(),
) -> R {
    std::thread::scope(|s| {
        with_path_lock(path, || {
            let hilo = s.spawn(lector);
            let limite = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while esperando(path) == 0 && !hilo.is_finished() {
                assert!(
                    std::time::Instant::now() < limite,
                    "el lector nunca llegó al candado ni terminó"
                );
                std::thread::yield_now();
            }
            cerrar_guardado();
            hilo
        })
        .join()
        .unwrap()
    })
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
        // bloquearan, el `recv_timeout` falla limpio en vez de colgar la prueba.
        std::thread::scope(|s| {
            s.spawn(move || {
                with_path_lock(a, || {
                    a_dentro_tx.send(()).unwrap();
                    b_dentro_rx.recv_timeout(Duration::from_secs(10)).expect(
                        "rutas distintas no deberían bloquearse: regresión de candado compartido",
                    );
                });
            });
            s.spawn(move || {
                with_path_lock(b, || {
                    b_dentro_tx.send(()).unwrap();
                    a_dentro_rx.recv_timeout(Duration::from_secs(10)).expect(
                        "rutas distintas no deberían bloquearse: regresión de candado compartido",
                    );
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

    /// Directorio temporal real que se borra al salir del alcance.
    struct Temporal(PathBuf);

    impl Temporal {
        fn nuevo(nombre: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "vasak-gallery-path-locks-{nombre}-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join("subdir")).unwrap();
            std::fs::write(dir.join("foto.jpg"), b"x").unwrap();
            Temporal(dir)
        }
    }

    impl Drop for Temporal {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn dos_grafias_de_la_misma_foto_con_punto_punto_comparten_la_clave() {
        let dir = Temporal::nuevo("punto-punto");
        let directa = dir.0.join("foto.jpg");
        let con_punto_punto = dir.0.join("subdir").join("..").join("foto.jpg");

        assert_eq!(lock_key(&directa), lock_key(&con_punto_punto));
    }

    #[cfg(unix)]
    #[test]
    fn una_grafia_por_un_symlink_de_la_carpeta_comparte_la_clave() {
        let dir = Temporal::nuevo("symlink");
        let enlace = dir.0.join("enlace");
        std::os::unix::fs::symlink(&dir.0, &enlace).unwrap();

        assert_eq!(
            lock_key(&dir.0.join("foto.jpg")),
            lock_key(&enlace.join("foto.jpg"))
        );
    }

    #[test]
    fn dos_grafias_de_la_misma_foto_se_excluyen_entre_si() {
        let dir = Temporal::nuevo("exclusion");
        let directa = dir.0.join("foto.jpg");
        let con_punto_punto = dir.0.join("subdir").join("..").join("foto.jpg");
        let contador = AtomicU32::new(0);

        std::thread::scope(|s| {
            for ruta in [&directa, &con_punto_punto] {
                let contador = &contador;
                s.spawn(move || {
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
    fn fotos_distintas_de_la_misma_carpeta_tienen_claves_distintas() {
        let dir = Temporal::nuevo("distintas");

        assert_ne!(
            lock_key(&dir.0.join("foto.jpg")),
            lock_key(&dir.0.join("otra.jpg"))
        );
    }

    #[test]
    fn si_la_carpeta_no_existe_la_clave_cae_a_la_ruta_cruda() {
        let ruta = Path::new("/prueba/path_locks/no-existe/foto.jpg");

        assert_eq!(lock_key(ruta), ruta.to_path_buf());
    }

    #[test]
    fn una_ruta_sin_nombre_de_archivo_da_una_clave_sin_romperse() {
        let raiz = Path::new("/");

        assert_eq!(lock_key(raiz), PathBuf::from("/"));
    }
}
