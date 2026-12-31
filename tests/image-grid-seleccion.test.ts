/**
 * La grilla en modo selección: un clic marca o desmarca en vez de abrir el
 * visor, y lo marcado es lo que se vuelca a un álbum.
 */
import { afterEach, describe, expect, test } from 'bun:test';
import { flushPromises, mount, type VueWrapper } from '@vue/test-utils';
import ImageGrid from '@/components/ImageGrid.vue';
import type { MediaItem } from '@/types/gallery';
import { olvidarTodo, responderInvoke } from './dobles';

const mounted = new Set<VueWrapper>();

afterEach(() => {
	for (const wrapper of mounted) wrapper.unmount();
	mounted.clear();
	olvidarTodo();
});

const photo = (id: number): MediaItem => ({
	id,
	original_path: `/fotos/${id}.jpg`,
	thumbnail_path: `/cache/${id}.jpg`,
	media_type: 'image',
	created_at: '2026-09-20T00:00:00Z',
	file_size: 1,
});

async function mountGrid(items: MediaItem[] = [photo(1), photo(2), photo(3)]) {
	responderInvoke('search_media', items);
	const wrapper = mount(ImageGrid, { props: { autoScan: false } });
	mounted.add(wrapper);
	await flushPromises();
	return wrapper;
}

const card = (wrapper: VueWrapper, id: number) => wrapper.find(`button[data-media-id="${id}"]`);

describe('la grilla en modo selección', () => {
	test('fuera del modo selección un clic abre el visor y no marca nada', async () => {
		const wrapper = await mountGrid();

		await card(wrapper, 1).trigger('click');

		expect(wrapper.emitted('image-clicked')).toHaveLength(1);
		expect(wrapper.vm.selectionCount).toBe(0);
		expect(card(wrapper, 1).attributes('aria-pressed')).toBeUndefined();
	});

	test('tras enterSelection un clic marca la foto y no abre el visor', async () => {
		const wrapper = await mountGrid();

		wrapper.vm.enterSelection();
		await flushPromises();
		await card(wrapper, 2).trigger('click');

		expect(wrapper.vm.selectionMode).toBe(true);
		expect(wrapper.emitted('image-clicked')).toBeUndefined();
		expect(wrapper.vm.selectionCount).toBe(1);
		expect(card(wrapper, 2).attributes('aria-pressed')).toBe('true');
		expect(card(wrapper, 1).attributes('aria-pressed')).toBe('false');
	});

	test('un segundo clic desmarca', async () => {
		const wrapper = await mountGrid();
		wrapper.vm.enterSelection();
		await flushPromises();

		await card(wrapper, 2).trigger('click');
		await card(wrapper, 2).trigger('click');

		expect(wrapper.vm.selectionCount).toBe(0);
		expect(card(wrapper, 2).attributes('aria-pressed')).toBe('false');
	});

	test('selectedItems devuelve las fotos marcadas', async () => {
		const wrapper = await mountGrid();
		wrapper.vm.enterSelection();
		await flushPromises();

		await card(wrapper, 1).trigger('click');
		await card(wrapper, 3).trigger('click');

		expect(wrapper.vm.selectedItems().map((i: MediaItem) => i.id).sort()).toEqual([1, 3]);
	});

	test('exitSelection sale del modo y limpia lo marcado', async () => {
		const wrapper = await mountGrid();
		wrapper.vm.enterSelection();
		await flushPromises();
		await card(wrapper, 1).trigger('click');

		wrapper.vm.exitSelection();
		await flushPromises();

		expect(wrapper.vm.selectionMode).toBe(false);
		expect(wrapper.vm.selectionCount).toBe(0);
		expect(wrapper.vm.selectedItems()).toEqual([]);
		expect(card(wrapper, 1).attributes('aria-pressed')).toBeUndefined();
	});

	test('clearSelection limpia lo marcado pero sigue en modo selección', async () => {
		const wrapper = await mountGrid();
		wrapper.vm.enterSelection();
		await flushPromises();
		await card(wrapper, 1).trigger('click');

		wrapper.vm.clearSelection();

		expect(wrapper.vm.selectionMode).toBe(true);
		expect(wrapper.vm.selectionCount).toBe(0);
	});

	test('al recargar con un filtro, lo marcado que ya no se ve deja de estar marcado', async () => {
		const wrapper = await mountGrid();
		wrapper.vm.enterSelection();
		await flushPromises();
		await card(wrapper, 1).trigger('click');
		await card(wrapper, 2).trigger('click');
		expect(wrapper.vm.selectionCount).toBe(2);

		// El filtro nuevo deja afuera la foto 1.
		responderInvoke('search_media', [photo(2), photo(3)]);
		wrapper.vm.setSearch('dos');
		await flushPromises();

		expect(wrapper.vm.selectedItems().map((i: MediaItem) => i.id)).toEqual([2]);
		expect(wrapper.vm.selectionCount).toBe(1);
	});

	test('si la recarga falla, la selección queda vacía junto con la grilla', async () => {
		const wrapper = await mountGrid();
		wrapper.vm.enterSelection();
		await flushPromises();
		await card(wrapper, 1).trigger('click');
		await card(wrapper, 2).trigger('click');
		expect(wrapper.vm.selectionCount).toBe(2);

		responderInvoke('search_media', new Error('sin base'));
		wrapper.vm.setSearch('falla');
		await flushPromises();

		expect(wrapper.vm.selectionCount).toBe(0);
		expect(wrapper.vm.selectedItems()).toEqual([]);
	});
});


describe('los ítems para la presentación', () => {
	/** Dos meses, entregados como los entrega la base: lo más nuevo primero. */
	const dated = (id: number, createdAt: string): MediaItem => ({ ...photo(id), created_at: createdAt });
	const delBackend = [
		dated(1, '2026-09-20T12:00:00Z'),
		dated(2, '2026-09-10T12:00:00Z'),
		dated(3, '2026-08-20T12:00:00Z'),
		dated(4, '2026-08-10T12:00:00Z'),
	];
	const idsVisibles = (wrapper: VueWrapper) =>
		wrapper
			.findAll('button[data-media-id]')
			.map((card) => Number(card.attributes('data-media-id')));

	test('con el orden «más nuevas primero» siguen el orden de la grilla', async () => {
		const wrapper = await mountGrid(delBackend);

		expect(idsVisibles(wrapper)).toEqual([1, 2, 3, 4]);
		expect(wrapper.vm.currentItems().map((i: MediaItem) => i.id)).toEqual([1, 2, 3, 4]);
	});

	test('con «más viejas primero» siguen el orden en que se ven, no el de respaldo', async () => {
		const wrapper = await mountGrid(delBackend);

		wrapper.vm.sortBy('oldest');
		await flushPromises();

		// Se invierten los meses y las fotos de cada mes: lo que se ve.
		expect(idsVisibles(wrapper)).toEqual([4, 3, 2, 1]);
		expect(wrapper.vm.currentItems().map((i: MediaItem) => i.id)).toEqual([4, 3, 2, 1]);
	});
});
