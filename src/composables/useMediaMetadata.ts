import { invoke } from '@tauri-apps/api/core';
import { useI18n } from '@vasakgroup/tauri-plugin-i18n';
import { useNotification } from '@/composables/useNotification';

/** El puntaje máximo: cinco estrellas. */
export const MAX_RATING = 5;

/**
 * Limpia una lista de etiquetas: recorta cada una, descarta las vacías y quita
 * las repetidas conservando el orden de la primera aparición.
 *
 * **No separa por comas**: una etiqueta es lo que se escribió en el campo, tal
 * cual, sin interpretarlo. Separar acá y no en el backend daría dos criterios;
 * el backend normaliza por su cuenta y esta función sólo da respuesta
 * inmediata en pantalla. La comparación distingue mayúsculas, igual que el
 * backend.
 */
export function normalizeTags(raw: string[]): string[] {
	const seen = new Set<string>();
	const result: string[] = [];
	for (const entry of raw) {
		const tag = entry.trim();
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

	return { saveRating, saveTags };
}
