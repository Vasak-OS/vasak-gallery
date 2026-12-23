/**
 * La preferencia del mini-mapa (`gallery.embed_map`): se lee con cuidado y, ante
 * la duda, vale «apagado» —encenderla saca las coordenadas de la foto a la red—.
 */

import { afterEach, describe, expect, test } from 'bun:test';
import { EMBED_MAP_KEY, GALLERY_SECTION, readEmbedMap } from '@/tools/gallery-config';
import { OSM_ATTRIBUTION, OSM_TILE_URL } from '@/tools/osm';
import { olvidarTodo, ponerLaConfiguracion } from './dobles';

afterEach(olvidarTodo);

describe('readEmbedMap', () => {
	test('el contrato con vasak-settings y el skel: sección gallery, clave embed_map', () => {
		expect(GALLERY_SECTION).toBe('gallery');
		expect(EMBED_MAP_KEY).toBe('embed_map');
	});

	test('sin configuración o sin la clave está apagado', () => {
		expect(readEmbedMap(null)).toBe(false);
		expect(readEmbedMap(undefined)).toBe(false);
		expect(readEmbedMap({})).toBe(false);
		expect(readEmbedMap({ gallery: {} })).toBe(false);
		expect(readEmbedMap({ gallery: null })).toBe(false);
	});

	test('sólo el booleano true la enciende', () => {
		expect(readEmbedMap({ gallery: { embed_map: true } })).toBe(true);
		expect(readEmbedMap({ gallery: { embed_map: false } })).toBe(false);
	});

	test('un valor que no es booleano vale por apagado', () => {
		expect(readEmbedMap({ gallery: { embed_map: 'true' } })).toBe(false);
		expect(readEmbedMap({ gallery: { embed_map: 1 } })).toBe(false);
		expect(readEmbedMap('gallery')).toBe(false);
	});
});

describe('useEmbeddedMap', () => {
	test('con gallery.embed_map en true el mini-mapa está permitido', async () => {
		ponerLaConfiguracion({ gallery: { embed_map: true } });
		const { useEmbeddedMap } = await import('@/composables/useEmbeddedMap');
		expect(useEmbeddedMap().embedMap.value).toBe(true);
	});

	test('sin la clave está apagado', async () => {
		ponerLaConfiguracion({});
		const { useEmbeddedMap } = await import('@/composables/useEmbeddedMap');
		expect(useEmbeddedMap().embedMap.value).toBe(false);
	});
});

describe('el origen de teselas', () => {
	test('es OpenStreetMap con su atribución', () => {
		expect(OSM_TILE_URL).toBe('https://tile.openstreetmap.org/{z}/{x}/{y}.png');
		expect(OSM_ATTRIBUTION).toContain('openstreetmap.org/copyright');
	});
});
