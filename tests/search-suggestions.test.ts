/**
 * Las sugerencias del campo de búsqueda unificado (#85), armadas en funciones
 * puras: etiquetas del backend, tipo localizado y la mezcla con tope.
 */

import { describe, expect, test } from 'bun:test';
import { mergeSuggestions, tagSuggestions, typeSuggestions } from '@/tools/search-suggestions';

const labels = { image: 'Imágenes', video: 'Videos' };

describe('sugerencias de etiquetas', () => {
	test('una etiqueta plana se muestra por su nombre y sin detalle', () => {
		expect(tagSuggestions(['familia'])).toEqual([
			{ kind: 'tag', value: 'familia', label: 'familia', detail: undefined },
		]);
	});

	test('una etiqueta jerárquica se muestra por su hoja y la ruta completa va de detalle', () => {
		expect(tagSuggestions(['viaje|japón|tokio'])).toEqual([
			{ kind: 'tag', value: 'viaje|japón|tokio', label: 'tokio', detail: 'viaje|japón|tokio' },
		]);
	});

	test('conserva el orden que dio el backend', () => {
		expect(tagSuggestions(['b', 'a|c', 'a']).map((s) => s.value)).toEqual(['b', 'a|c', 'a']);
	});

	test('sin rutas no hay sugerencias', () => {
		expect(tagSuggestions([])).toEqual([]);
	});
});

describe('sugerencias de tipo', () => {
	test('el texto en blanco no sugiere tipo', () => {
		expect(typeSuggestions('', labels, 'Tipo')).toEqual([]);
		expect(typeSuggestions('   ', labels, 'Tipo')).toEqual([]);
	});

	test('un prefijo del nombre localizado sugiere el tipo, sin distinguir mayúsculas', () => {
		expect(typeSuggestions('IMÁ', labels, 'Tipo')).toEqual([
			{ kind: 'type', value: 'image', label: 'Imágenes', detail: 'Tipo' },
		]);
		expect(typeSuggestions('vid', labels, 'Tipo')).toEqual([
			{ kind: 'type', value: 'video', label: 'Videos', detail: 'Tipo' },
		]);
	});

	test('una letra que abre los dos nombres sugiere los dos, imagen primero', () => {
		expect(typeSuggestions('i', { image: 'Images', video: 'Imagery' }).map((s) => s.value)).toEqual([
			'image',
			'video',
		]);
	});

	test('lo que no es prefijo no sugiere (una subcadena del medio no cuenta)', () => {
		expect(typeSuggestions('gen', labels, 'Tipo')).toEqual([]);
		expect(typeSuggestions('playa', labels, 'Tipo')).toEqual([]);
	});

	test('se compara contra el nombre localizado, no contra la clave interna', () => {
		expect(typeSuggestions('image', { image: 'Fotos', video: 'Clips' })).toEqual([]);
		expect(typeSuggestions('fo', { image: 'Fotos', video: 'Clips' }).map((s) => s.value)).toEqual(['image']);
	});
});

describe('mezcla de sugerencias', () => {
	const types = typeSuggestions('v', labels, 'Tipo');
	const tags = tagSuggestions(['viaje', 'verano', 'vino']);

	test('el tipo va primero y después las etiquetas', () => {
		expect(mergeSuggestions(types, tags, 10).map((s) => s.kind)).toEqual(['type', 'tag', 'tag', 'tag']);
	});

	test('corta en el tope', () => {
		const merged = mergeSuggestions(types, tags, 2);
		expect(merged.map((s) => s.value)).toEqual(['video', 'viaje']);
	});

	test('un tope menor que los tipos deja sólo tipos', () => {
		expect(mergeSuggestions(types, tags, 1).map((s) => s.kind)).toEqual(['type']);
	});
});
