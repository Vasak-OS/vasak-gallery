/**
 * Las salidas «con el sistema» de la galería van por el plugin opener
 * (`openPath` / `openUrl`) y no por el plugin shell, que se sacó de la app.
 * Cada prueba mira por cuál función del opener salió lo pedido.
 */

import { afterEach, describe, expect, test } from 'bun:test';
import { ActionButton } from '@vasakgroup/vue-libvasak';
import { flushPromises, mount, type VueWrapper } from '@vue/test-utils';
import { nextTick } from 'vue';
import Lightbox from '@/components/Lightbox.vue';
import { useGalleryContextMenu } from '@/composables/useGalleryContextMenu';
import { useMediaActions } from '@/composables/useMediaActions';
import { openStreetMapUrl } from '@/tools/exif-format';
import type { MediaItem } from '@/types/gallery';
import { abiertosConOpener, elegirEnElMenu, olvidarTodo, responderInvoke } from './dobles';

const video: MediaItem = {
	id: 7,
	original_path: '/home/pato/Videos/clip.webm',
	thumbnail_path: '/home/pato/.cache/vasak-gallery/clip.png',
	media_type: 'video',
	created_at: '2026-09-01T10:00:00Z',
	file_size: 1024,
};

const foto: MediaItem = {
	id: 1,
	original_path: '/home/pato/Imágenes/viaje/foto.jpg',
	thumbnail_path: '/home/pato/.cache/vasak-gallery/foto.png',
	media_type: 'image',
	created_at: '2026-09-01T10:00:00Z',
	file_size: 1024,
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

async function abrirVisor(current: MediaItem) {
	const wrapper = mount(Lightbox, {
		props: { isOpen: true, currentItem: current, items: [current] },
		attachTo: document.body,
	});
	mounted.add(wrapper);
	await nextTick();
	return wrapper;
}

const boton = (w: VueWrapper, etiqueta: string) =>
	w.findAllComponents(ActionButton).find((b) => b.props('label') === etiqueta);

describe('visor: salidas con el sistema', () => {
	test('un vídeo que no se reproduce se abre con el sistema por openPath', async () => {
		const wrapper = await abrirVisor(video);
		const player = document.body.querySelector('video');
		if (!player) throw new Error('no hay vídeo');
		Object.defineProperty(player, 'error', { configurable: true, value: { code: 4 } });
		player.dispatchEvent(new Event('error'));
		await flushPromises();

		await boton(wrapper, 'components.lightbox.openWithSystem')?.trigger('click');
		await flushPromises();

		expect(abiertosConOpener).toEqual([{ via: 'openPath', destino: video.original_path }]);
	});

	test('ver en el mapa abre la dirección de OpenStreetMap por openUrl', async () => {
		responderInvoke('photo_metadata', {
			cameraMake: null,
			cameraModel: null,
			lens: null,
			exposureTime: null,
			fNumber: null,
			iso: null,
			focalLength: null,
			takenAt: null,
			width: 10,
			height: 10,
			fileSize: 1,
			coordinates: { lat: -34.6037, lon: -58.3816 },
		});
		const wrapper = await abrirVisor(foto);
		const info = wrapper.findAllComponents(ActionButton).find((b) => b.props('icon') === 'dialog-information');
		await info?.trigger('click');
		await flushPromises();

		const mapa = wrapper.findAllComponents(ActionButton).find((b) => b.props('icon') === 'mark-location');
		await mapa?.trigger('click');
		await flushPromises();

		expect(abiertosConOpener).toEqual([
			{ via: 'openUrl', destino: openStreetMapUrl(-34.6037, -58.3816) },
		]);
	});
});

describe('grilla: salidas con el sistema', () => {
	test('abrir con el sistema pide la ruta del archivo por openPath', async () => {
		await useMediaActions().openWithSystem(foto);

		expect(abiertosConOpener).toEqual([{ via: 'openPath', destino: '/home/pato/Imágenes/viaje/foto.jpg' }]);
	});

	test('mostrar en el gestor de archivos abre la carpeta que la contiene por openPath', async () => {
		await useMediaActions().showInFileManager(foto);

		expect(abiertosConOpener).toEqual([{ via: 'openPath', destino: '/home/pato/Imágenes/viaje' }]);
	});

	test('un archivo en la raíz muestra la raíz', async () => {
		await useMediaActions().showInFileManager({ ...foto, original_path: '/foto.jpg' });

		expect(abiertosConOpener).toEqual([{ via: 'openPath', destino: '/' }]);
	});

	test('elegir «abrir con el sistema» en el menú contextual sale por openPath', async () => {
		elegirEnElMenu('openWithSystem');
		await useGalleryContextMenu().showMenu(new MouseEvent('contextmenu'), foto);

		expect(abiertosConOpener).toEqual([{ via: 'openPath', destino: foto.original_path }]);
	});

	test('elegir «mostrar en archivos» en el menú contextual abre la carpeta por openPath', async () => {
		elegirEnElMenu('showInFiles');
		await useGalleryContextMenu().showMenu(new MouseEvent('contextmenu'), foto);

		expect(abiertosConOpener).toEqual([{ via: 'openPath', destino: '/home/pato/Imágenes/viaje' }]);
	});
});
