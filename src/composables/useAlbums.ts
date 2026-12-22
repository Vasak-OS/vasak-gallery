import { invoke } from '@tauri-apps/api/core';
import type { Album, MediaItem } from '@/types/gallery';

/**
 * Deja el nombre de un álbum en forma canónica: recorta los extremos y colapsa
 * los espacios internos a uno solo. Es el reflejo de `normalize_album_name` del
 * backend ({@link file://src-tauri/src/indexer/albums.rs}), para que lo que la
 * interfaz valida y muestra coincida con lo que la base termina guardando.
 * Cadena vacía si no queda nada: un nombre en blanco no nombra un álbum.
 */
export function normalizeAlbumName(name: string): string {
	return name
		.split(/\s+/)
		.filter((part) => part !== '')
		.join(' ');
}

/**
 * Los álbumes: colecciones manuales de fotos y videos, independientes de las
 * carpetas del disco. Crear, renombrar y borrar álbumes, y gestionar su
 * membresía (agregar y quitar ítems, idempotente). Una misma foto puede estar en
 * varios álbumes; borrar un álbum no borra las fotos, y borrar una foto limpia su
 * membresía.
 */
export function useAlbums() {
	/** Todos los álbumes con su conteo, ordenados por nombre. */
	async function listAlbums(): Promise<Album[]> {
		return invoke<Album[]>('list_albums');
	}

	/** Crea un álbum vacío y devuelve el álbum ya con su `id`. */
	async function createAlbum(name: string): Promise<Album> {
		return invoke<Album>('create_album', { name });
	}

	/** Renombra un álbum. */
	async function renameAlbum(id: number, name: string): Promise<void> {
		await invoke('rename_album', { id, name });
	}

	/** Borra un álbum (las fotos quedan). */
	async function deleteAlbum(id: number): Promise<void> {
		await invoke('delete_album', { id });
	}

	/** Agrega ítems a un álbum. Devuelve cuántos miembros nuevos entraron. */
	async function addToAlbum(albumId: number, mediaIds: number[]): Promise<number> {
		return invoke<number>('add_to_album', { albumId, mediaIds });
	}

	/** Quita ítems de un álbum. Devuelve cuántos se quitaron. */
	async function removeFromAlbum(albumId: number, mediaIds: number[]): Promise<number> {
		return invoke<number>('remove_from_album', { albumId, mediaIds });
	}

	/** Los ítems de un álbum, en el orden en que se agregaron. */
	async function albumItems(albumId: number): Promise<MediaItem[]> {
		return invoke<MediaItem[]>('album_items', { albumId });
	}

	return {
		listAlbums,
		createAlbum,
		renameAlbum,
		deleteAlbum,
		addToAlbum,
		removeFromAlbum,
		albumItems,
	};
}
