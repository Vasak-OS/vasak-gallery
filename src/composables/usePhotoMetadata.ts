import { invoke } from '@tauri-apps/api/core';
import type { PhotoMetadata } from '@/tools/exif-format';

/**
 * Pide al backend los metadatos para mostrar de una foto —cámara, exposición,
 * fecha, dimensiones, tamaño y GPS— cuando se despliega el panel de información
 * del visor.
 *
 * Lee el archivo, no el índice (es información para mirar, no para filtrar), así
 * que no se consulta hasta que la persona abre el panel. Un fallo de lectura
 * devuelve `null` en silencio: el panel muestra sólo lo que ya sabe del ítem
 * (nombre, fecha, tamaño) sin una notificación de error, que para un dato
 * opcional sería ruido.
 */
export function usePhotoMetadata() {
	async function loadMetadata(path: string): Promise<PhotoMetadata | null> {
		try {
			const meta = await invoke<PhotoMetadata>('photo_metadata', { path });
			return meta ?? null;
		} catch (error) {
			console.warn('No se pudieron leer los metadatos de la foto:', error);
			return null;
		}
	}

	return { loadMetadata };
}
