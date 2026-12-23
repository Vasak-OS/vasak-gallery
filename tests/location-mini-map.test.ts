/**
 * El mini-mapa de la ubicación (vasak-gallery#98): Leaflet se reemplaza por un
 * doble que anota lo que el componente le pide, como en `map-view.test.ts`.
 */

import { afterEach, beforeEach, describe, expect, mock, test } from 'bun:test';
import { mount } from '@vue/test-utils';
import { OSM_TILE_URL } from '@/tools/osm';
import { olvidarTodo } from './dobles';

const llamadas = {
	mapasCreados: 0,
	mapasQuitados: 0,
	centros: [] as [number, number][],
	zooms: [] as number[],
	teselas: [] as string[],
	pines: [] as { latlng: [number, number]; opciones: { radius?: number } }[],
};

const fakeMap = {
	setView(centro: [number, number], zoom: number) {
		llamadas.centros.push(centro);
		llamadas.zooms.push(zoom);
		return this;
	},
	remove() {
		llamadas.mapasQuitados++;
	},
};

mock.module('leaflet', () => ({
	default: {
		map: () => {
			llamadas.mapasCreados++;
			return fakeMap;
		},
		tileLayer: (url: string) => {
			llamadas.teselas.push(url);
			return { addTo: () => ({}) };
		},
		circleMarker: (latlng: [number, number], opciones: { radius?: number }) => {
			llamadas.pines.push({ latlng, opciones });
			return { addTo: () => ({}) };
		},
	},
}));

const { default: LocationMiniMap } = await import('@/components/LocationMiniMap.vue');

beforeEach(() => {
	llamadas.mapasCreados = 0;
	llamadas.mapasQuitados = 0;
	llamadas.centros.length = 0;
	llamadas.zooms.length = 0;
	llamadas.teselas.length = 0;
	llamadas.pines.length = 0;
});

afterEach(olvidarTodo);

describe('el mini-mapa de la ubicación', () => {
	test('arma un mapa centrado en la foto con las teselas de OpenStreetMap', () => {
		const wrapper = mount(LocationMiniMap, { props: { lat: -34.6037, lon: -58.3816 } });

		expect(wrapper.find('[data-location-mini-map]').exists()).toBe(true);
		expect(llamadas.mapasCreados).toBe(1);
		expect(llamadas.centros).toEqual([[-34.6037, -58.3816]]);
		expect(llamadas.zooms).toEqual([14]);
		expect(llamadas.teselas).toEqual([OSM_TILE_URL]);
		wrapper.unmount();
	});

	test('dibuja un solo pin, en las coordenadas de la foto', () => {
		const wrapper = mount(LocationMiniMap, { props: { lat: -38, lon: -57.5 } });

		expect(llamadas.pines).toHaveLength(1);
		expect(llamadas.pines[0].latlng).toEqual([-38, -57.5]);
		wrapper.unmount();
	});

	test('al desmontarlo se quita el mapa de Leaflet', () => {
		const wrapper = mount(LocationMiniMap, { props: { lat: 1, lon: 2 } });
		expect(llamadas.mapasQuitados).toBe(0);

		wrapper.unmount();

		expect(llamadas.mapasQuitados).toBe(1);
	});
});
