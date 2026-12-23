/**
 * El culling por teclado: lo que cada tecla significa, cómo se mueve el foco por
 * la grilla y el store de marcas pick/reject de la sesión.
 *
 * Las puras (`cullingActionForKey`, `nextMark`, `nextGridIndex`) se prueban solas;
 * el store es un singleton de módulo, así que cada caso lo limpia al salir.
 */

import { afterEach, describe, expect, test } from 'bun:test';
import {
	cullingActionForKey,
	nextGridIndex,
	nextMark,
	useCulling,
} from '@/composables/useCulling';
import type { MediaItem } from '@/types/gallery';
import { argumentosDe, olvidarTodo, responderInvoke } from './dobles';

const photo = (id: number): MediaItem => ({
	id,
	original_path: `/fotos/${id}.jpg`,
	thumbnail_path: `/cache/${id}.jpg`,
	media_type: 'image',
	created_at: '2026-09-20T00:00:00Z',
	file_size: 1,
});

afterEach(() => {
	useCulling().clearMarks();
	olvidarTodo();
});

describe('cullingActionForKey', () => {
	test('P elige, X rechaza y U quita la marca', () => {
		expect(cullingActionForKey('p')).toEqual({ kind: 'pick' });
		expect(cullingActionForKey('x')).toEqual({ kind: 'reject' });
		expect(cullingActionForKey('u')).toEqual({ kind: 'unflag' });
	});

	test('no distingue mayúsculas', () => {
		expect(cullingActionForKey('P')).toEqual({ kind: 'pick' });
		expect(cullingActionForKey('X')).toEqual({ kind: 'reject' });
		expect(cullingActionForKey('U')).toEqual({ kind: 'unflag' });
	});

	test('los dígitos del 0 al 5 fijan el puntaje', () => {
		for (const value of [0, 1, 2, 3, 4, 5]) {
			expect(cullingActionForKey(String(value))).toEqual({ kind: 'rate', value });
		}
	});

	test('lo que no es del culling devuelve null', () => {
		for (const key of ['6', '9', ' ', 'Enter', 'ArrowDown', 'Escape', 'a', '10', '']) {
			expect(cullingActionForKey(key)).toBeNull();
		}
	});
});

describe('nextMark', () => {
	test('apretar la misma marca la quita', () => {
		expect(nextMark('pick', 'pick')).toBeUndefined();
		expect(nextMark('reject', 'reject')).toBeUndefined();
	});

	test('apretar otra la cambia', () => {
		expect(nextMark('pick', 'reject')).toBe('reject');
		expect(nextMark('reject', 'pick')).toBe('pick');
	});

	test('sin marca previa pone la apretada', () => {
		expect(nextMark(undefined, 'pick')).toBe('pick');
		expect(nextMark(undefined, 'reject')).toBe('reject');
	});
});

describe('nextGridIndex', () => {
	// 10 fotos en 4 columnas:  0 1 2 3 / 4 5 6 7 / 8 9
	const cols = 4;
	const total = 10;

	test('izquierda y derecha se mueven de a uno', () => {
		expect(nextGridIndex(5, 'ArrowRight', cols, total)).toBe(6);
		expect(nextGridIndex(5, 'ArrowLeft', cols, total)).toBe(4);
	});

	test('arriba y abajo se mueven una fila', () => {
		expect(nextGridIndex(5, 'ArrowDown', cols, total)).toBe(9);
		expect(nextGridIndex(5, 'ArrowUp', cols, total)).toBe(1);
	});

	test('los bordes horizontales no se salen del rango', () => {
		expect(nextGridIndex(0, 'ArrowLeft', cols, total)).toBe(0);
		expect(nextGridIndex(9, 'ArrowRight', cols, total)).toBe(9);
	});

	test('bajar o subir fuera de rango deja el índice donde estaba', () => {
		expect(nextGridIndex(7, 'ArrowDown', cols, total)).toBe(7); // 11 no existe
		expect(nextGridIndex(9, 'ArrowDown', cols, total)).toBe(9);
		expect(nextGridIndex(2, 'ArrowUp', cols, total)).toBe(2);
		expect(nextGridIndex(0, 'ArrowUp', cols, total)).toBe(0);
	});

	test('Home va al primero y End al último', () => {
		expect(nextGridIndex(6, 'Home', cols, total)).toBe(0);
		expect(nextGridIndex(2, 'End', cols, total)).toBe(9);
	});

	test('una tecla que no es de movimiento no mueve', () => {
		expect(nextGridIndex(3, 'a', cols, total)).toBe(3);
	});

	test('sin elementos devuelve el índice que había', () => {
		expect(nextGridIndex(0, 'ArrowRight', cols, 0)).toBe(0);
		expect(nextGridIndex(3, 'End', cols, 0)).toBe(3);
	});

	test('con un solo elemento no se mueve a ningún lado', () => {
		for (const key of ['ArrowRight', 'ArrowLeft', 'ArrowDown', 'ArrowUp', 'Home', 'End']) {
			expect(nextGridIndex(0, key, cols, 1)).toBe(0);
		}
	});

	test('un índice fuera de rango se acota antes de mover', () => {
		expect(nextGridIndex(50, 'ArrowLeft', cols, total)).toBe(8);
	});

	test('con una columna, arriba y abajo van de a uno', () => {
		expect(nextGridIndex(3, 'ArrowDown', 1, total)).toBe(4);
		expect(nextGridIndex(3, 'ArrowUp', 1, total)).toBe(2);
	});

	test('columnas inválidas (0) se toman como una', () => {
		expect(nextGridIndex(3, 'ArrowDown', 0, total)).toBe(4);
	});
});

describe('el store de marcas', () => {
	test('applyMark pone la marca y markOf la devuelve', () => {
		const culling = useCulling();

		culling.applyMark(photo(1), 'pick');
		culling.applyMark(photo(2), 'reject');

		expect(culling.markOf(1)).toBe('pick');
		expect(culling.markOf(2)).toBe('reject');
		expect(culling.markOf(3)).toBeUndefined();
	});

	test('applyMark con la misma marca la quita y con otra la cambia', () => {
		const culling = useCulling();
		culling.applyMark(photo(1), 'pick');

		culling.applyMark(photo(1), 'reject');
		expect(culling.markOf(1)).toBe('reject');

		culling.applyMark(photo(1), 'reject');
		expect(culling.markOf(1)).toBeUndefined();
	});

	test('unflag quita la marca', () => {
		const culling = useCulling();
		culling.applyMark(photo(1), 'reject');

		culling.unflag(1);

		expect(culling.markOf(1)).toBeUndefined();
	});

	test('los conteos y las rutas sólo cuentan lo que corresponde', () => {
		const culling = useCulling();
		culling.applyMark(photo(1), 'pick');
		culling.applyMark(photo(2), 'reject');
		culling.applyMark(photo(3), 'reject');

		expect(culling.pickCount.value).toBe(1);
		expect(culling.rejectCount.value).toBe(2);
		expect(culling.rejectedPaths().sort()).toEqual(['/fotos/2.jpg', '/fotos/3.jpg']);
	});

	test('el estado se comparte entre usos del composable', () => {
		useCulling().applyMark(photo(1), 'pick');

		expect(useCulling().markOf(1)).toBe('pick');
	});

	test('clearMarks con ids limpia sólo esas y sin ids limpia todas', () => {
		const culling = useCulling();
		culling.applyMark(photo(1), 'pick');
		culling.applyMark(photo(2), 'reject');
		culling.applyMark(photo(3), 'reject');

		culling.clearMarks([2]);
		expect(culling.markOf(2)).toBeUndefined();
		expect(culling.markOf(1)).toBe('pick');
		expect(culling.markOf(3)).toBe('reject');

		culling.clearMarks();
		expect(culling.pickCount.value).toBe(0);
		expect(culling.rejectCount.value).toBe(0);
	});
});

describe('trashRejected', () => {
	test('sin rechazadas no llama al backend y devuelve undefined', async () => {
		const culling = useCulling();
		culling.applyMark(photo(1), 'pick');

		const report = await culling.trashRejected();

		expect(report).toBeUndefined();
		expect(argumentosDe('delete_many_to_trash')).toHaveLength(0);
		expect(culling.markOf(1)).toBe('pick');
	});

	test('manda las rutas de las rechazadas en una sola llamada y limpia sus marcas', async () => {
		const culling = useCulling();
		culling.applyMark(photo(1), 'pick');
		culling.applyMark(photo(2), 'reject');
		culling.applyMark(photo(3), 'reject');
		responderInvoke('delete_many_to_trash', { trashed: 2, failed: [] });

		const report = await culling.trashRejected();

		expect(report).toEqual({ trashed: 2, failed: [] });
		expect(argumentosDe('delete_many_to_trash')).toHaveLength(1);
		const { paths } = argumentosDe('delete_many_to_trash')[0] as { paths: string[] };
		expect(paths.sort()).toEqual(['/fotos/2.jpg', '/fotos/3.jpg']);
		expect(culling.rejectCount.value).toBe(0);
		// La elegida no se toca.
		expect(culling.markOf(1)).toBe('pick');
	});

	test('la que falló conserva su marca y las que entraron la pierden', async () => {
		const culling = useCulling();
		culling.applyMark(photo(2), 'reject');
		culling.applyMark(photo(3), 'reject');
		responderInvoke('delete_many_to_trash', {
			trashed: 1,
			failed: [{ path: '/fotos/3.jpg', error: 'sin permiso' }],
		});

		const report = await culling.trashRejected();

		expect(report?.failed).toHaveLength(1);
		expect(culling.markOf(2)).toBeUndefined();
		expect(culling.markOf(3)).toBe('reject');
		expect(culling.rejectedPaths()).toEqual(['/fotos/3.jpg']);
	});

	test('si el comando falla entero devuelve undefined y conserva todas las marcas', async () => {
		const culling = useCulling();
		culling.applyMark(photo(2), 'reject');
		responderInvoke('delete_many_to_trash', new Error('boom'));

		const report = await culling.trashRejected();

		expect(report).toBeUndefined();
		expect(culling.markOf(2)).toBe('reject');
	});
});
