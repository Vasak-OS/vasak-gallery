/**
 * El mini-mapa del panel de información es opt-in (vasak-gallery#98): apagado
 * por omisión, el visor no crea ningún mapa ni pide teselas —la ubicación de la
 * foto no sale a la red—; el enlace «ver en el mapa» de #86 sigue siempre.
 */

import { afterEach, beforeEach, describe, expect, test } from 'bun:test';
import { ActionButton } from '@vasakgroup/vue-libvasak';
import { flushPromises, mount, type VueWrapper } from '@vue/test-utils';
import { nextTick } from 'vue';
import type { MediaItem } from '@/types/gallery';
import { olvidarTodo, ponerLaConfiguracion, responderInvoke } from './dobles';
import { llamadas, reiniciarLeaflet } from './leaflet-doble';

const { default: Lightbox } = await import('@/components/Lightbox.vue');

const item: MediaItem = {
	id: 1,
	original_path: '/home/pato/Imágenes/foto.jpg',
	thumbnail_path: '/home/pato/.cache/vasak-gallery/foto.png',
	media_type: 'image',
	created_at: '2026-09-01T10:00:00Z',
	file_size: 1024,
};

const metadata = {
	cameraMake: 'Canon',
	cameraModel: 'Canon EOS R5',
	lens: null,
	exposureTime: null,
	fNumber: null,
	iso: null,
	focalLength: null,
	takenAt: null,
	width: 4000,
	height: 3000,
	fileSize: 3355443,
	coordinates: { lat: -34.6037, lon: -58.3816 },
};

const mounted = new Set<VueWrapper>();

beforeEach(reiniciarLeaflet);

afterEach(() => {
	for (const wrapper of mounted) wrapper.unmount();
	mounted.clear();
	for (const leftover of document.body.querySelectorAll('[role="dialog"]')) {
		leftover.parentElement?.remove();
	}
	olvidarTodo();
});

async function openViewer() {
	const wrapper = mount(Lightbox, {
		props: { isOpen: true, currentItem: item, items: [item] },
		attachTo: document.body,
	});
	mounted.add(wrapper);
	await nextTick();
	return wrapper;
}

async function openInfo(wrapper: VueWrapper) {
	const toggle = wrapper
		.findAllComponents(ActionButton)
		.find((b) => b.props('icon') === 'dialog-information');
	await toggle?.trigger('click');
	await flushPromises();
}

const miniMap = () => document.body.querySelector('[data-location-mini-map]');
const hasExternalLink = (w: VueWrapper) =>
	w.findAllComponents(ActionButton).some((b) => b.props('icon') === 'mark-location');

describe('el mini-mapa del visor', () => {
	test('con la preferencia apagada no se monta ni se crea ningún mapa', async () => {
		ponerLaConfiguracion({});
		responderInvoke('photo_metadata', metadata);
		const wrapper = await openViewer();
		await openInfo(wrapper);

		expect(document.body.textContent).toContain('34.6037°');
		expect(miniMap()).toBeNull();
		expect(llamadas.mapasCreados).toBe(0);
		expect(llamadas.teselas).toHaveLength(0);
		expect(hasExternalLink(wrapper)).toBe(true);
	});

	test('con embed_map en false explícito tampoco se monta', async () => {
		ponerLaConfiguracion({ gallery: { embed_map: false } });
		responderInvoke('photo_metadata', metadata);
		const wrapper = await openViewer();
		await openInfo(wrapper);

		expect(miniMap()).toBeNull();
		expect(llamadas.mapasCreados).toBe(0);
		expect(hasExternalLink(wrapper)).toBe(true);
	});

	test('con la preferencia encendida y coordenadas se monta centrado en la foto', async () => {
		ponerLaConfiguracion({ gallery: { embed_map: true } });
		responderInvoke('photo_metadata', metadata);
		const wrapper = await openViewer();
		await openInfo(wrapper);

		expect(miniMap()).not.toBeNull();
		expect(llamadas.mapasCreados).toBe(1);
		expect(llamadas.pines.map((p) => p.latlng)).toEqual([[-34.6037, -58.3816]]);
		// El enlace externo de #86 convive con el mapa.
		expect(hasExternalLink(wrapper)).toBe(true);
	});

	test('encendida pero sin coordenadas no hay mini-mapa', async () => {
		ponerLaConfiguracion({ gallery: { embed_map: true } });
		responderInvoke('photo_metadata', { ...metadata, coordinates: null });
		const wrapper = await openViewer();
		await openInfo(wrapper);

		expect(miniMap()).toBeNull();
		expect(llamadas.mapasCreados).toBe(0);
	});

	test('encendida con el panel cerrado no se piden teselas al abrir el visor', async () => {
		ponerLaConfiguracion({ gallery: { embed_map: true } });
		responderInvoke('photo_metadata', metadata);
		await openViewer();
		await flushPromises();

		expect(miniMap()).toBeNull();
		expect(llamadas.mapasCreados).toBe(0);
		expect(llamadas.teselas).toHaveLength(0);
	});

	test('al cerrar y reabrir el visor el panel vuelve cerrado y no se piden teselas solo', async () => {
		ponerLaConfiguracion({ gallery: { embed_map: true } });
		responderInvoke('photo_metadata', metadata);
		const wrapper = await openViewer();
		await openInfo(wrapper);
		expect(llamadas.mapasCreados).toBe(1);
		expect(llamadas.teselas).toHaveLength(1);

		// El visor queda montado entre aperturas: la galería sólo cambia `isOpen`.
		await wrapper.setProps({ isOpen: false });
		await flushPromises();
		reiniciarLeaflet();
		await wrapper.setProps({ isOpen: true });
		await flushPromises();

		expect(miniMap()).toBeNull();
		expect(llamadas.mapasCreados).toBe(0);
		expect(llamadas.teselas).toHaveLength(0);

		// Y reabrir el panel a propósito sí lo muestra.
		await openInfo(wrapper);
		expect(miniMap()).not.toBeNull();
		expect(llamadas.mapasCreados).toBe(1);
	});
});
