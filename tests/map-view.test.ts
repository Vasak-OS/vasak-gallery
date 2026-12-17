/**
 * La vista de mapa: los pines de las fotos geolocalizadas y sus tres estados
 * que no dependen de que el mapa se dibuje de verdad —vacío, error de carga y
 * desmontaje—.
 *
 * Leaflet necesita medir un contenedor real y pintar SVG; en happy-dom no hay
 * layout, así que se lo reemplaza por un doble que sólo anota lo que la vista le
 * pide. Lo que se comprueba es lo que la vista decide, no lo que Leaflet dibuja.
 */

import { afterEach, beforeEach, describe, expect, mock, test } from 'bun:test';
import { AlertMessage, EmptyState } from '@vasakgroup/vue-libvasak';
import { flushPromises, mount, type VueWrapper } from '@vue/test-utils';
import { createMemoryHistory, createRouter } from 'vue-router';
import Lightbox from '@/components/Lightbox.vue';
import type { MediaItem } from '@/types/gallery';
import { olvidarTodo, ponerTraduccion, responderInvoke } from './dobles';

/** Lo que la vista le hizo al doble de Leaflet, para que las pruebas lo miren. */
const llamadas = {
	mapasCreados: 0,
	mapasQuitados: 0,
	pines: [] as { latlng: [number, number] }[],
	/** Lo que la vista enganchó al click de cada pin, en el orden en que se dibujaron. */
	clicks: [] as (() => void)[],
	encuadres: 0,
	tooltips: [] as unknown[],
};

const fakeMap = {
	setView() {
		return this;
	},
	fitBounds() {
		llamadas.encuadres++;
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
		tileLayer: () => ({ addTo: () => ({}) }),
		circleMarker: (latlng: [number, number]) => {
			llamadas.pines.push({ latlng });
			const marker = {
				on: (evento: string, manejador: () => void) => {
					if (evento === 'click') llamadas.clicks.push(manejador);
					return marker;
				},
				bindTooltip: (contenido: unknown) => {
					llamadas.tooltips.push(contenido);
					return marker;
				},
				addTo: () => marker,
			};
			return marker;
		},
		latLngBounds: () => ({}),
	},
}));

const { default: MapView } = await import('@/views/MapView.vue');

let wrapper: VueWrapper | null = null;

beforeEach(() => {
	llamadas.mapasCreados = 0;
	llamadas.mapasQuitados = 0;
	llamadas.pines.length = 0;
	llamadas.clicks.length = 0;
	llamadas.encuadres = 0;
	llamadas.tooltips.length = 0;
});

afterEach(() => {
	wrapper?.unmount();
	wrapper = null;
	olvidarTodo();
});

function geoItem(id: number, name: string, lat: number, lon: number): MediaItem & { lat: number; lon: number } {
	return {
		id,
		original_path: `/home/pato/Imágenes/${name}`,
		thumbnail_path: `/home/pato/.cache/vasak-gallery/${name}`,
		media_type: 'image',
		created_at: '2026-09-01T10:00:00Z',
		file_size: 1024,
		lat,
		lon,
	};
}

async function mountView() {
	const empty = { render: () => null };
	const router = createRouter({
		history: createMemoryHistory(),
		routes: [
			{ path: '/', name: 'gallery', component: empty },
			{ path: '/map', name: 'map', component: empty },
		],
	});
	await router.push({ name: 'map' });
	await router.isReady();
	wrapper = mount(MapView, { global: { plugins: [router] }, attachTo: document.body });
	await flushPromises();
	return wrapper;
}

describe('la vista de mapa', () => {
	test('sin fotos geolocalizadas muestra el estado vacío y no rompe', async () => {
		responderInvoke('geolocated_media', []);
		const view = await mountView();

		const vacio = view.findComponent(EmptyState);
		expect(vacio.exists()).toBe(true);
		expect(vacio.text()).toContain('views.map.empty');
		expect(view.findComponent(AlertMessage).exists()).toBe(false);
		expect(llamadas.pines).toHaveLength(0);
	});

	test('si la carga falla muestra el aviso de error con el motivo', async () => {
		ponerTraduccion('views.map.loadError', 'No se pudo cargar el mapa: {0}');
		responderInvoke('geolocated_media', new Error('base ilegible'));
		const view = await mountView();

		const aviso = view.findComponent(AlertMessage);
		expect(aviso.exists()).toBe(true);
		expect(aviso.props('tone')).toBe('error');
		expect(aviso.text()).toContain('No se pudo cargar el mapa: Error: base ilegible');
		expect(view.findComponent(EmptyState).exists()).toBe(false);
		// Con la carga fallida no se arma el mapa.
		expect(llamadas.mapasCreados).toBe(0);
	});

	test('con fotos dibuja un pin por foto y no muestra el estado vacío ni el error', async () => {
		responderInvoke('geolocated_media', [
			geoItem(1, 'obelisco.jpg', -34.6037, -58.3816),
			geoItem(2, 'playa.jpg', -38.0, -57.5),
		]);
		const view = await mountView();

		expect(llamadas.mapasCreados).toBe(1);
		expect(llamadas.pines.map((p) => p.latlng)).toEqual([
			[-34.6037, -58.3816],
			[-38.0, -57.5],
		]);
		expect(llamadas.encuadres).toBe(1);
		expect(view.findComponent(EmptyState).exists()).toBe(false);
		expect(view.findComponent(AlertMessage).exists()).toBe(false);
	});

	test('el nombre de la foto va al tooltip como texto, no como HTML', async () => {
		responderInvoke('geolocated_media', [geoItem(1, '<img src=x onerror=alert(1)>.jpg', 1, 2)]);
		await mountView();

		const label = llamadas.tooltips[0] as HTMLElement;
		expect(label).toBeInstanceOf(HTMLElement);
		expect(label.textContent).toBe('<img src=x onerror=alert(1)>.jpg');
		expect(label.querySelector('img')).toBeNull();
	});

	test('al desmontar la vista se quita el mapa de Leaflet', async () => {
		responderInvoke('geolocated_media', [geoItem(1, 'obelisco.jpg', -34.6037, -58.3816)]);
		const view = await mountView();
		expect(llamadas.mapasQuitados).toBe(0);

		view.unmount();
		wrapper = null;

		expect(llamadas.mapasQuitados).toBe(1);
	});

	test('el lienzo del mapa tiene su propio contexto de apilado para no pisar al visor', async () => {
		responderInvoke('geolocated_media', []);
		const view = await mountView();

		const lienzo = view.get('[data-map-canvas]');
		// Leaflet usa z-index de 400 a 1000; sin `isolate` se escaparían y taparían
		// el estado vacío y el visor.
		expect(lienzo.classes()).toContain('isolate');
		expect(lienzo.classes()).toContain('relative');
	});

	test('la edición del visor queda en el pin: al reabrirlo conserva el puntaje y las etiquetas', async () => {
		responderInvoke('geolocated_media', [
			geoItem(1, 'obelisco.jpg', -34.6037, -58.3816),
			geoItem(2, 'playa.jpg', -38.0, -57.5),
		]);
		const view = await mountView();
		const visor = view.findComponent(Lightbox);

		llamadas.clicks[0]();
		await flushPromises();
		expect(visor.props('currentItem')?.id).toBe(1);

		const editada = { ...geoItem(1, 'obelisco.jpg', -34.6037, -58.3816), rating: 4, tags: ['plaza'] };
		// El visor emite el ítem sin lat/lon: la vista no debe perder las
		// coordenadas del pin al fundir la edición.
		const { lat: _lat, lon: _lon, ...sinCoordenadas } = editada;
		visor.vm.$emit('metadata-updated', sinCoordenadas);
		await flushPromises();

		// La lista del visor ya refleja la edición...
		const enLista = visor.props('items').find((i: MediaItem) => i.id === 1);
		expect(enLista?.rating).toBe(4);
		expect(enLista?.tags).toEqual(['plaza']);

		// ...y al cerrar y reabrir el pin —el cierre del marcador conserva el objeto
		// con el que se dibujó— sigue ahí, con sus coordenadas.
		visor.vm.$emit('close');
		await flushPromises();
		llamadas.clicks[0]();
		await flushPromises();
		const reabierta = visor.props('currentItem') as MediaItem & { lat: number; lon: number };
		expect(reabierta.id).toBe(1);
		expect(reabierta.rating).toBe(4);
		expect(reabierta.tags).toEqual(['plaza']);
		expect(reabierta.lat).toBe(-34.6037);
		expect(reabierta.lon).toBe(-58.3816);

		// La otra foto no se tocó.
		llamadas.clicks[1]();
		await flushPromises();
		expect(visor.props('currentItem')?.rating ?? null).toBeNull();
	});
});
