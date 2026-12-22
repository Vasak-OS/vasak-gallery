import { invoke } from '@tauri-apps/api/core';

/**
 * El separador de la jerarquía dentro de una etiqueta, el mismo que usa el
 * backend ({@link file://src-tauri/src/indexer/tag_tree.rs}): la convención de
 * digiKam y Lightroom. Una etiqueta plana —sin este carácter— es una ruta de un
 * solo nivel.
 */
export const TAG_SEPARATOR = '|';

/**
 * Un nodo del árbol de etiquetas, tal como lo arma el backend. `path` es la ruta
 * completa (`"viaje|japón"`), `name` la hoja (`"japón"`), `count` cuántas
 * imágenes tienen esa etiqueta exacta (un nodo intermedio que sólo existe por sus
 * descendientes trae cero) y `children` sus hijos directos.
 */
export interface TagNode {
	name: string;
	path: string;
	count: number;
	children: TagNode[];
}

/**
 * Los tramos de una ruta de etiqueta, recortados y sin vacíos. Es el reflejo en
 * el front de `tag_segments` del backend, para mostrar la jerarquía sin volver a
 * consultar.
 */
export function tagSegments(path: string): string[] {
	return path
		.split(TAG_SEPARATOR)
		.map((segment) => segment.trim())
		.filter((segment) => segment !== '');
}

/**
 * Deja una ruta de etiqueta en forma canónica: recorta cada tramo, descarta los
 * vacíos y los vuelve a unir. `" viaje | japón "` → `"viaje|japón"`. Es el reflejo
 * de `normalize_tag_path` del backend, para que lo que se muestra y se guarda en
 * el front coincida con lo que la base y el sidecar terminan teniendo. Cadena
 * vacía si no queda ningún tramo.
 */
export function normalizeTagPath(path: string): string {
	return tagSegments(path).join(TAG_SEPARATOR);
}

/** La hoja de una ruta: el último tramo, o cadena vacía si no tiene tramos. */
export function tagLeaf(path: string): string {
	const segments = tagSegments(path);
	return segments.length > 0 ? (segments[segments.length - 1] as string) : '';
}

/**
 * ¿`path` es `ancestor` o cae por debajo de él? `"viaje"` incluye a `"viaje"` y a
 * `"viaje|japón"`, pero **no** a `"viajes"`. El mismo criterio que filtra en el
 * backend, para decidir en pantalla si una etiqueta cuelga de otra.
 */
export function isDescendantOrSelf(path: string, ancestor: string): boolean {
	return path === ancestor || path.startsWith(`${ancestor}${TAG_SEPARATOR}`);
}

/**
 * El gestor de etiquetas: lee el árbol y renombra, fusiona o borra etiquetas en
 * toda la biblioteca. Cada escritura devuelve cuántas imágenes cambiaron. El
 * backend reescribe el sidecar XMP y la cache de cada imagen afectada.
 */
export function useTagTree() {
	async function listTags(): Promise<TagNode[]> {
		return invoke<TagNode[]>('list_tags');
	}

	/** Renombra una etiqueta, o la fusiona si `to` ya existe. */
	async function renameTag(from: string, to: string): Promise<number> {
		return invoke<number>('rename_tag', { from, to });
	}

	/** Borra una etiqueta y toda su descendencia. */
	async function deleteTag(tag: string): Promise<number> {
		return invoke<number>('delete_tag', { tag });
	}

	return { listTags, renameTag, deleteTag };
}
