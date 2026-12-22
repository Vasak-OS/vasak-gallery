/**
 * Los helpers puros de las etiquetas jerárquicas: los mismos contratos que
 * `tag_tree.rs` en el backend, para decidir en pantalla lo que el backend
 * decide al filtrar.
 */
import { describe, expect, test } from 'bun:test';
import {
	isDescendantOrSelf,
	normalizeTagPath,
	TAG_SEPARATOR,
	tagLeaf,
	tagSegments,
} from '@/composables/useTagTree';

describe('el separador', () => {
	test('es la barra vertical, la convención de digiKam y Lightroom', () => {
		expect(TAG_SEPARATOR).toBe('|');
	});
});

describe('tagSegments', () => {
	test('parte la ruta en sus tramos', () => {
		expect(tagSegments('viaje|japón|tokio')).toEqual(['viaje', 'japón', 'tokio']);
	});

	test('recorta cada tramo y descarta los vacíos', () => {
		expect(tagSegments(' viaje || japón | ')).toEqual(['viaje', 'japón']);
	});

	test('un tag plano es una ruta de un tramo', () => {
		expect(tagSegments('playa')).toEqual(['playa']);
	});

	test('una ruta vacía no tiene tramos', () => {
		expect(tagSegments('')).toEqual([]);
		expect(tagSegments(' | ')).toEqual([]);
	});
});

describe('tagLeaf', () => {
	test('es el último tramo de la ruta', () => {
		expect(tagLeaf('viaje|japón|tokio')).toBe('tokio');
	});

	test('un tag plano es su propia hoja', () => {
		expect(tagLeaf('playa')).toBe('playa');
	});

	test('una ruta vacía no tiene hoja', () => {
		expect(tagLeaf('')).toBe('');
	});
});

describe('isDescendantOrSelf', () => {
	test('uno mismo y los descendientes cuelgan del ancestro', () => {
		expect(isDescendantOrSelf('viaje', 'viaje')).toBe(true);
		expect(isDescendantOrSelf('viaje|japón', 'viaje')).toBe(true);
		expect(isDescendantOrSelf('viaje|japón|tokio', 'viaje|japón')).toBe(true);
	});

	test('un prefijo de texto no cuenta: «viaje» no incluye a «viajes»', () => {
		expect(isDescendantOrSelf('viajes', 'viaje')).toBe(false);
		expect(isDescendantOrSelf('viajes|japón', 'viaje')).toBe(false);
	});

	test('un ancestro no cuelga de su descendiente ni un tramo del medio cuenta', () => {
		expect(isDescendantOrSelf('viaje', 'viaje|japón')).toBe(false);
		expect(isDescendantOrSelf('otro|viaje', 'viaje')).toBe(false);
	});
});

describe('normalizeTagPath', () => {
	test('recorta cada tramo y reúne con la barra', () => {
		expect(normalizeTagPath(' viaje | japón ')).toBe('viaje|japón');
	});

	test('descarta los tramos vacíos', () => {
		expect(normalizeTagPath('viaje||tokio')).toBe('viaje|tokio');
	});

	test('una ruta sin tramos da cadena vacía', () => {
		expect(normalizeTagPath('|')).toBe('');
		expect(normalizeTagPath('  ')).toBe('');
	});

	test('un tag plano pasa recortado', () => {
		expect(normalizeTagPath(' playa ')).toBe('playa');
	});
});
