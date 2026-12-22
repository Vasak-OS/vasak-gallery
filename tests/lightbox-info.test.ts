/**
 * El panel de información del visor: los metadatos se piden al desplegarlo (no
 * al abrir el visor) y la ubicación sólo sale a la red cuando la persona
 * pide verla en el mapa.
 */

import { afterEach, describe, expect, test } from 'bun:test';
import { ActionButton } from '@vasakgroup/vue-libvasak';
import { flushPromises, mount, type VueWrapper } from '@vue/test-utils';
import { nextTick } from 'vue';
import Lightbox from '@/components/Lightbox.vue';
import type { MediaItem } from '@/types/gallery';
import { abiertos, argumentosDe, olvidarTodo, responderInvoke } from './dobles';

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
	exposureTime: { num: 1, denom: 250 },
	fNumber: 2.8,
	iso: 100,
	focalLength: 24,
	takenAt: null,
	width: 4000,
	height: 3000,
	fileSize: 3355443,
	coordinates: { lat: -34.6037, lon: -58.3816 },
};

const mounted = new Set<VueWrapper>();

afterEach(() => {
	for (const wrapper of mounted) wrapper.unmount();
	mounted.clear();
	for (const leftover of document.body.querySelectorAll('[role="dialog"]')) {
		leftover.parentElement?.remove();
	}
	olvidarTodo();
});

async function openViewer(current: MediaItem = item) {
	const wrapper = mount(Lightbox, {
		props: { isOpen: true, currentItem: current, items: [current] },
		attachTo: document.body,
	});
	mounted.add(wrapper);
	await nextTick();
	return wrapper;
}

const toggle = (w: VueWrapper) =>
	w.findAllComponents(ActionButton).find((b) => b.props('icon') === 'dialog-information');

const infoPanel = () => document.body.querySelector<HTMLElement>('[data-info-panel]');

describe('el panel de información', () => {
	test('no pide nada al backend hasta que se despliega', async () => {
		responderInvoke('photo_metadata', metadata);
		const wrapper = await openViewer();
		await flushPromises();

		expect(toggle(wrapper)).toBeDefined();
		expect(argumentosDe('photo_metadata')).toHaveLength(0);
		expect(infoPanel()?.querySelector('dl')).toBeNull();
	});

	test('al desplegarlo pide los metadatos de la foto y los muestra', async () => {
		responderInvoke('photo_metadata', metadata);
		const wrapper = await openViewer();

		await toggle(wrapper)?.trigger('click');
		await flushPromises();

		expect(argumentosDe('photo_metadata')).toEqual([{ path: item.original_path }]);
		const text = infoPanel()?.textContent ?? '';
		expect(text).toContain('Canon EOS R5');
		expect(text).toContain('1/250 s · f/2.8 · ISO 100 · 24 mm');
		expect(text).toContain('4000 × 3000');
		expect(text).toContain('3.2 MB');
		expect(text).toContain('34.6037°');
	});

	test('ver en el mapa abre OpenStreetMap, y recién ahí', async () => {
		responderInvoke('photo_metadata', metadata);
		const wrapper = await openViewer();
		await toggle(wrapper)?.trigger('click');
		await flushPromises();
		expect(abiertos).toEqual([]);

		const map = wrapper.findAllComponents(ActionButton).find((b) => b.props('icon') === 'mark-location');
		await map?.trigger('click');
		await flushPromises();

		expect(abiertos).toEqual([
			'https://www.openstreetmap.org/?mlat=-34.603700&mlon=-58.381600#map=15/-34.603700/-58.381600',
		]);
	});

	test('sin coordenadas no hay botón de mapa', async () => {
		responderInvoke('photo_metadata', { ...metadata, coordinates: null });
		const wrapper = await openViewer();
		await toggle(wrapper)?.trigger('click');
		await flushPromises();

		const icons = wrapper.findAllComponents(ActionButton).map((b) => b.props('icon'));
		expect(icons).not.toContain('mark-location');
	});

	test('si el archivo no se pudo medir, el tamaño sale del índice y no «0 B»', async () => {
		responderInvoke('photo_metadata', { ...metadata, fileSize: 0 });
		const wrapper = await openViewer({ ...item, file_size: 2048 });
		await toggle(wrapper)?.trigger('click');
		await flushPromises();

		const text = infoPanel()?.textContent ?? '';
		expect(text).toContain('2 KB');
		expect(text).not.toContain('0 B');
	});

	test('si no hay tamaño en ninguno de los dos, la fila no se muestra', async () => {
		responderInvoke('photo_metadata', { ...metadata, fileSize: 0 });
		const wrapper = await openViewer({ ...item, file_size: 0 });
		await toggle(wrapper)?.trigger('click');
		await flushPromises();

		const text = infoPanel()?.textContent ?? '';
		expect(text).not.toContain('components.lightbox.info.size');
		expect(text).not.toContain('0 B');
	});

	test('si falla la lectura, el panel no se rompe ni muestra datos', async () => {
		responderInvoke('photo_metadata', () => {
			throw new Error('sin permiso');
		});
		const wrapper = await openViewer();
		await toggle(wrapper)?.trigger('click');
		await flushPromises();

		expect(infoPanel()?.textContent).not.toContain('Canon');
		expect(infoPanel()?.textContent).toContain('components.lightbox.info.empty');
	});
});
