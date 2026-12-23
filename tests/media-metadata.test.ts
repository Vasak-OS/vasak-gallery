/**
 * Puntaje y etiquetas de una imagen: las funciones puras que deciden qué se
 * guarda (qué puntaje resulta de un clic, cómo queda la lista de etiquetas) y
 * el envoltorio que habla con el backend.
 *
 * Lo puro se prueba sin montar nada: es lo que el visor llama en cada clic, y
 * un error acá se ve como una estrella que no responde o una etiqueta
 * duplicada.
 */

import { afterEach, describe, expect, test } from 'bun:test';
import {
	addTag,
	clampRating,
	MAX_RATING,
	nextRating,
	normalizeDescription,
	normalizeTags,
	removeTag,
	useMediaMetadata,
} from '@/composables/useMediaMetadata';
import { useNotification } from '@/composables/useNotification';
import { argumentosDe, invocaciones, olvidarTodo, ponerTraduccion, responderInvoke } from './dobles';

afterEach(() => {
	olvidarTodo();
	useNotification().notifications.value.splice(0);
});

describe('normalizeTags', () => {
	test('recorta los espacios de cada etiqueta', () => {
		expect(normalizeTags(['  playa ', '\tfamilia\n'])).toEqual(['playa', 'familia']);
	});

	test('descarta las vacías y las que son sólo espacios', () => {
		expect(normalizeTags(['', '   ', 'playa', '\t'])).toEqual(['playa']);
	});

	test('quita las repetidas y se queda con la primera aparición', () => {
		expect(normalizeTags(['b', 'a', 'b', ' a ', 'c'])).toEqual(['b', 'a', 'c']);
	});

	test('canoniza la ruta jerárquica: «a | b» es «a|b»', () => {
		expect(normalizeTags(['a | b', ' viaje | japón | tokio '])).toEqual(['a|b', 'viaje|japón|tokio']);
	});

	test('dos grafías de la misma ruta se deduplican en una', () => {
		expect(normalizeTags(['a|b', 'a | b'])).toEqual(['a|b']);
	});

	test('una ruta que queda sin tramos se descarta', () => {
		expect(normalizeTags(['|', ' | | ', 'playa'])).toEqual(['playa']);
	});

	test('conserva el orden en que se escribieron', () => {
		expect(normalizeTags(['z', 'm', 'a'])).toEqual(['z', 'm', 'a']);
	});

	test('distingue mayúsculas de minúsculas, igual que el backend', () => {
		expect(normalizeTags(['Playa', 'playa'])).toEqual(['Playa', 'playa']);
	});

	test('no separa por comas: lo escrito es una sola etiqueta', () => {
		expect(normalizeTags(['playa, familia'])).toEqual(['playa, familia']);
	});

	test('una lista vacía queda vacía y no toca la original', () => {
		const original = [' a ', 'a'];
		expect(normalizeTags([])).toEqual([]);
		normalizeTags(original);
		expect(original).toEqual([' a ', 'a']);
	});
});

describe('clampRating', () => {
	test('el máximo son cinco estrellas', () => {
		expect(MAX_RATING).toBe(5);
	});

	test('deja pasar los valores de 0 a 5', () => {
		expect([0, 1, 2, 3, 4, 5].map(clampRating)).toEqual([0, 1, 2, 3, 4, 5]);
	});

	test('recorta lo que se pasa de los bordes', () => {
		expect(clampRating(9)).toBe(5);
		expect(clampRating(-3)).toBe(0);
	});

	test('redondea los decimales', () => {
		expect(clampRating(3.4)).toBe(3);
		expect(clampRating(3.6)).toBe(4);
	});

	test('lo que no es un número finito cuenta 0', () => {
		expect(clampRating(Number.NaN)).toBe(0);
		expect(clampRating(Number.POSITIVE_INFINITY)).toBe(0);
		expect(clampRating(Number.NEGATIVE_INFINITY)).toBe(0);
	});
});

describe('nextRating', () => {
	test('un clic en una estrella fija ese puntaje', () => {
		expect(nextRating(null, 4)).toBe(4);
		expect(nextRating(2, 5)).toBe(5);
		expect(nextRating(5, 1)).toBe(1);
	});

	test('un clic en la estrella que ya es el puntaje lo quita', () => {
		expect(nextRating(3, 3)).toBeNull();
		expect(nextRating(5, 5)).toBeNull();
	});

	test('sin puntaje cuenta como cero: el primer clic siempre fija', () => {
		expect(nextRating(null, 1)).toBe(1);
		expect(nextRating(undefined, 2)).toBe(2);
	});

	test('la estrella cero quita el puntaje', () => {
		expect(nextRating(4, 0)).toBeNull();
		expect(nextRating(null, 0)).toBeNull();
	});

	test('una estrella fuera de rango se recorta antes de decidir', () => {
		expect(nextRating(null, 9)).toBe(5);
		expect(nextRating(5, 9)).toBeNull();
	});
});

describe('addTag y removeTag', () => {
	test('agregar suma al final y recorta', () => {
		expect(addTag(['playa'], '  familia ')).toEqual(['playa', 'familia']);
	});

	test('agregar una repetida no cambia la lista', () => {
		expect(addTag(['playa', 'familia'], 'playa')).toEqual(['playa', 'familia']);
	});

	test('agregar una vacía no cambia la lista', () => {
		expect(addTag(['playa'], '   ')).toEqual(['playa']);
	});

	test('agregar no muta la lista original', () => {
		const tags = ['playa'];
		addTag(tags, 'familia');
		expect(tags).toEqual(['playa']);
	});

	test('quitar saca la etiqueta pedida y deja el orden de las demás', () => {
		expect(removeTag(['a', 'b', 'c'], 'b')).toEqual(['a', 'c']);
	});

	test('quitar compara ya recortada', () => {
		expect(removeTag(['a', 'b'], '  b ')).toEqual(['a']);
	});

	test('quitar una que no está deja la lista igual', () => {
		expect(removeTag(['a', 'b'], 'z')).toEqual(['a', 'b']);
	});

	test('quitar no muta la lista original', () => {
		const tags = ['a', 'b'];
		removeTag(tags, 'a');
		expect(tags).toEqual(['a', 'b']);
	});
});

describe('useMediaMetadata', () => {
	test('guardar el puntaje devuelve el valor ya recortado a 0–5', async () => {
		responderInvoke('set_rating', undefined);
		const { saveRating } = useMediaMetadata();

		expect(await saveRating('/a.jpg', 9)).toBe(5);
		expect(await saveRating('/a.jpg', 3)).toBe(3);

		// Al backend llega el valor ya recortado, no el que se pidió.
		expect(invocaciones.map((i) => i.comando)).toEqual(['set_rating', 'set_rating']);
		expect(argumentosDe('set_rating')).toEqual([
			{ path: '/a.jpg', rating: 5 },
			{ path: '/a.jpg', rating: 3 },
		]);
	});

	test('guardar un puntaje null lo quita', async () => {
		responderInvoke('set_rating', undefined);
		const { saveRating } = useMediaMetadata();

		expect(await saveRating('/a.jpg', null)).toBeNull();
		expect(argumentosDe('set_rating')).toEqual([{ path: '/a.jpg', rating: null }]);
	});

	test('si el backend falla al puntuar devuelve undefined en vez de romper', async () => {
		responderInvoke('set_rating', new Error('disco lleno'));
		const { saveRating } = useMediaMetadata();

		expect(await saveRating('/a.jpg', 4)).toBeUndefined();
	});

	test('guardar las etiquetas devuelve la lista normalizada', async () => {
		responderInvoke('set_tags', undefined);
		const { saveTags } = useMediaMetadata();

		expect(await saveTags('/a.jpg', [' playa ', 'playa', '', 'familia'])).toEqual([
			'playa',
			'familia',
		]);
		// Y al backend, la lista ya normalizada y no la cruda.
		expect(invocaciones.map((i) => i.comando)).toEqual(['set_tags']);
		expect(argumentosDe('set_tags')).toEqual([{ path: '/a.jpg', tags: ['playa', 'familia'] }]);
	});

	test('si el backend falla al etiquetar devuelve undefined en vez de romper', async () => {
		responderInvoke('set_tags', new Error('sin permiso'));
		const { saveTags } = useMediaMetadata();

		expect(await saveTags('/a.jpg', ['playa'])).toBeUndefined();
	});
});

describe('normalizeDescription', () => {
	test('recorta los extremos', () => {
		expect(normalizeDescription('  hola  ')).toBe('hola');
	});

	test('una nota vacía, en blanco o ausente se vuelve null', () => {
		expect(normalizeDescription('')).toBeNull();
		expect(normalizeDescription('  \n\t ')).toBeNull();
		expect(normalizeDescription(null)).toBeNull();
		expect(normalizeDescription(undefined)).toBeNull();
	});

	test('conserva el contenido interior: saltos de línea, acentos y emojis', () => {
		expect(normalizeDescription('\nlínea 1\n\nlínea 2 🎂\n')).toBe('línea 1\n\nlínea 2 🎂');
	});
});

/** Un backend que devuelve la nota tal como la recibió (ya normalizada por el front). */
function ecoDeDescripcion() {
	responderInvoke('set_description', (args: unknown) => (args as { description: string | null }).description);
}

describe('saveDescription', () => {
	test('manda al backend la nota normalizada y la devuelve', async () => {
		ecoDeDescripcion();
		const { saveDescription } = useMediaMetadata();

		expect(await saveDescription('/a.jpg', '  Cumpleaños  ')).toBe('Cumpleaños');
		expect(argumentosDe('set_description')).toEqual([
			{ path: '/a.jpg', description: 'Cumpleaños' },
		]);
	});

	test('una nota en blanco se manda como null y limpia el campo', async () => {
		ecoDeDescripcion();
		const { saveDescription } = useMediaMetadata();

		expect(await saveDescription('/a.jpg', '   ')).toBeNull();
		expect(await saveDescription('/a.jpg', null)).toBeNull();
		expect(argumentosDe('set_description')).toEqual([
			{ path: '/a.jpg', description: null },
			{ path: '/a.jpg', description: null },
		]);
	});

	test('si el backend falla devuelve undefined y avisa con una notificación de error', async () => {
		ponerTraduccion('notifications.descriptionError', 'No se pudo guardar la descripción: {0}');
		responderInvoke('set_description', new Error('disco lleno'));
		const { saveDescription } = useMediaMetadata();

		expect(await saveDescription('/a.jpg', 'nota')).toBeUndefined();

		const { notifications } = useNotification();
		expect(notifications.value).toHaveLength(1);
		expect(notifications.value[0]?.tone).toBe('error');
		expect(notifications.value[0]?.message).toContain('No se pudo guardar la descripción');
		expect(notifications.value[0]?.message).toContain('disco lleno');
	});

	test('devuelve la nota canónica que resolvió el backend, no el texto que se mandó', async () => {
		// El backend saca los caracteres que XML no admite (aquí un tabulador vertical).
		responderInvoke('set_description', 'ab');
		const { saveDescription } = useMediaMetadata();

		expect(await saveDescription('/a.jpg', 'a\u000bb')).toBe('ab');
		expect(argumentosDe('set_description')).toEqual([{ path: '/a.jpg', description: 'a\u000bb' }]);
	});

	test('si el backend devuelve null (la nota quedó vacía) devuelve null y no el input', async () => {
		responderInvoke('set_description', null);
		const { saveDescription } = useMediaMetadata();

		expect(await saveDescription('/a.jpg', '\u000b')).toBeNull();
	});
});
