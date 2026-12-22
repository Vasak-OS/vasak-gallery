/**
 * Una carga que falla no deja en la grilla los resultados de la consulta
 * anterior: una acción en lote (desplazar fechas) cae sobre `currentPaths()`, y
 * no puede tocar fotos de una carpeta que ya no se está mirando.
 */
import { afterEach, describe, expect, test } from 'bun:test';
import { flushPromises, mount, type VueWrapper } from '@vue/test-utils';
import ImageGrid from '@/components/ImageGrid.vue';
import type { MediaItem } from '@/types/gallery';
import { olvidarTodo, responderInvoke } from './dobles';

function makeItem(id: number): MediaItem {
	return {
		id,
		original_path: `/home/pato/Imágenes/item-${id}.png`,
		thumbnail_path: `/home/pato/.cache/vasak-gallery/item-${id}.png`,
		media_type: 'image',
		created_at: '2026-09-01 10:00:00',
		file_size: 1024,
	};
}

const mounted = new Set<VueWrapper>();

afterEach(() => {
	for (const wrapper of mounted) wrapper.unmount();
	mounted.clear();
	olvidarTodo();
});

describe('la grilla tras una carga fallida', () => {
	test('con resultados cargados, las rutas son las de lo que se muestra', async () => {
		responderInvoke('search_media', [makeItem(1), makeItem(2)]);
		const wrapper = mount(ImageGrid, { props: { autoScan: false } });
		mounted.add(wrapper);
		await flushPromises();

		expect(wrapper.vm.currentPaths()).toEqual([
			'/home/pato/Imágenes/item-1.png',
			'/home/pato/Imágenes/item-2.png',
		]);
	});

	test('si la siguiente carga falla, no quedan rutas de la carpeta anterior', async () => {
		responderInvoke('search_media', [makeItem(1), makeItem(2)]);
		const wrapper = mount(ImageGrid, { props: { autoScan: false } });
		mounted.add(wrapper);
		await flushPromises();
		expect(wrapper.vm.currentPaths()).toHaveLength(2);

		responderInvoke('search_media', new Error('no se pudo leer la carpeta'));
		await wrapper.vm.loadImages();
		await flushPromises();

		expect(wrapper.vm.error).toBe('no se pudo leer la carpeta');
		expect(wrapper.vm.currentPaths()).toEqual([]);
	});
});
