import { invoke } from '@tauri-apps/api/core';
import { useI18n } from '@vasakgroup/tauri-plugin-i18n';
import { useNotification } from '@/composables/useNotification';
import { normalizeTagPath } from '@/composables/useTagTree';

/** El puntaje máximo: cinco estrellas. */
export const MAX_RATING = 5;

/**
 * Limpia una lista de etiquetas: normaliza la **ruta** de cada una (recorta cada
 * tramo de la jerarquía, descarta los vacíos), tira las que quedan vacías y quita
 * las repetidas conservando el orden de la primera aparición.
 *
 * **No separa por comas**: una etiqueta es lo que se escribió en el campo. Pero sí
 * canoniza la jerarquía con el mismo criterio que el backend (`normalize_tag_path`),
 * para que lo que la galería muestra y emite tras guardar coincida con lo que la
 * base y el sidecar terminan teniendo —si no, `"a | b"` se veía como una etiqueta
 * distinta de la guardada `"a|b"` y aparecían pastillas duplicadas—. La comparación
 * distingue mayúsculas, igual que el backend.
 */
export function normalizeTags(raw: string[]): string[] {
	const seen = new Set<string>();
	const result: string[] = [];
	for (const entry of raw) {
		const tag = normalizeTagPath(entry);
		if (tag === '' || seen.has(tag)) continue;
		seen.add(tag);
		result.push(tag);
	}
	return result;
}

/** Deja el puntaje en 0–5: redondea y recorta; lo que no es número cuenta 0. */
export function clampRating(n: number): number {
	if (!Number.isFinite(n)) return 0;
	return Math.min(MAX_RATING, Math.max(0, Math.round(n)));
}

/**
 * El puntaje que resulta de hacer clic en una estrella.
 *
 * Clic en la estrella N fija N; clic en la que ya es el puntaje lo quita
 * (`null`). Sin puntaje (`null` o `undefined`) cuenta como 0.
 */
export function nextRating(current: number | null | undefined, clicked: number): number | null {
	const star = clampRating(clicked);
	if (star === 0) return null;
	return current === star ? null : star;
}

/** Agrega una etiqueta a la lista y devuelve la lista nueva, normalizada. */
export function addTag(tags: string[], tag: string): string[] {
	return normalizeTags([...tags, tag]);
}

/** Quita una etiqueta (comparada ya recortada) y devuelve la lista nueva, normalizada. */
export function removeTag(tags: string[], tag: string): string[] {
	const target = tag.trim();
	return normalizeTags(tags.filter((entry) => entry.trim() !== target));
}

/**
 * Normaliza una descripción para guardarla: recorta los extremos y, si no queda
 * nada, devuelve `null` —una nota en blanco **limpia** el campo—. El interior,
 * saltos de línea incluidos, se conserva: una nota puede tener varias líneas. El
 * backend hace además la normalización autoritativa (saca los caracteres que XML
 * no admite); acá se recorta para no mandar una nota de sólo espacios y para que
 * lo que la galería muestra tras guardar coincida con lo guardado.
 */
export function normalizeDescription(raw: string | null | undefined): string | null {
	if (raw == null) return null;
	const trimmed = raw.trim();
	return trimmed === '' ? null : trimmed;
}

/**
 * Puntuar y etiquetar una imagen. Cada función devuelve el valor guardado, o
 * `undefined` si el backend falló (ya avisó con una notificación de error).
 */
export function useMediaMetadata() {
	const { notify } = useNotification();
	const { t } = useI18n();

	async function saveRating(
		path: string,
		rating: number | null
	): Promise<number | null | undefined> {
		const value = rating === null ? null : clampRating(rating);
		try {
			await invoke('set_rating', { path, rating: value });
			return value;
		} catch (error) {
			notify(t('notifications.ratingError').replace('{0}', String(error)), 'error');
			return undefined;
		}
	}

	async function saveTags(path: string, tags: string[]): Promise<string[] | undefined> {
		const clean = normalizeTags(tags);
		try {
			await invoke('set_tags', { path, tags: clean });
			return clean;
		} catch (error) {
			notify(t('notifications.tagsError').replace('{0}', String(error)), 'error');
			return undefined;
		}
	}

	/**
	 * Guardar la descripción de una imagen. Devuelve la nota **tal como la guardó el
	 * backend** —ya normalizada: `null` si quedó vacía y se limpió—, no el texto
	 * crudo que se mandó, así lo que la galería muestra coincide con lo que quedó en
	 * el sidecar y la cache (el backend saca además los caracteres que XML no
	 * admite). `undefined` si el backend falló (ya avisó con una notificación).
	 */
	async function saveDescription(
		path: string,
		description: string | null
	): Promise<string | null | undefined> {
		const value = normalizeDescription(description);
		try {
			const stored = await invoke<string | null>('set_description', { path, description: value });
			return stored;
		} catch (error) {
			notify(t('notifications.descriptionError').replace('{0}', String(error)), 'error');
			return undefined;
		}
	}

	return { saveRating, saveTags, saveDescription };
}
