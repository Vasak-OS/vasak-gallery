/**
 * Vaciar las rechazadas del culling: el botón «Rechazadas (N)» sólo aparece
 * cuando hay alguna, pide confirmación con el conteo, manda todas las rutas en
 * una sola llamada, recarga la grilla y deja marcadas las que no entraron.
 */
import { afterEach, describe, expect, test } from 'bun:test';
import { ActionButton, PageHeader } from '@vasakgroup/vue-libvasak';
import { flushPromises, mount, type VueWrapper } from '@vue/test-utils';
import { createMemoryHistory, createRouter } from 'vue-router';
import ImageGrid from '@/components/ImageGrid.vue';
import Lightbox from '@/components/Lightbox.vue';
import { useCulling } from '@/composables/useCulling';
import { useNotification } from '@/composables/useNotification';
import type { MediaItem } from '@/types/gallery';
import GalleryView from '@/views/GalleryView.vue';
import { argumentosDe, olvidarTodo, ponerTraduccion, responderInvoke } from './dobles';

let wrapper: VueWrapper | null = null;

const photo = (id: number): MediaItem => ({
	id,
	original_path: `/fotos/${id}.jpg`,
	thumbnail_path: `/cache/${id}.jpg`,
	media_type: 'image',
	created_at: '2026-09-20T00:00:00Z',
	file_size: 1,
});

afterEach(() => {
	wrapper?.unmount();
	wrapper = null;
	for (const leftover of document.body.querySelectorAll('[role="dialog"]')) {
		leftover.parentElement?.remove();
	}
	useCulling().clearMarks();
	useNotification().notifications.value.splice(0);
	olvidarTodo();
});

async function mountView(items: MediaItem[]) {
	const empty = { render: () => null };
	const router = createRouter({
		history: createMemoryHistory(),
		routes: [{ path: '/', name: 'gallery', component: empty }],
	});
	await router.push({ name: 'gallery' });
	await router.isReady();
	responderInvoke('scan_media', new Promise(() => {}));
	// La respuesta depende de lo que quedó en el índice: se la arma a demanda.
	let current = items;
	responderInvoke('search_media', () => current);
	const view = mount(GalleryView, { global: { plugins: [router] }, attachTo: document.body });
	await flushPromises();
	return { view, setIndex: (next: MediaItem[]) => (current = next) };
}

const trashButton = (view: VueWrapper) =>
	view
		.findComponent(PageHeader)
		.findAllComponents(ActionButton)
		.find((b) => b.props('icon') === 'user-trash');

const dialogButtons = () =>
	[...document.body.querySelectorAll('[role="dialog"] button')] as HTMLButtonElement[];
const dialogButton = (text: string) => dialogButtons().find((b) => b.textContent?.includes(text));
const dialog = () => document.body.querySelector('[role="dialog"]');

describe('el botón de rechazadas', () => {
	test('no aparece mientras no haya ninguna rechazada', async () => {
		const { view } = await mountView([photo(1), photo(2)]);
		wrapper = view;
		useCulling().applyMark(photo(1), 'pick');
		await flushPromises();

		expect(trashButton(view)).toBeUndefined();
	});

	test('aparece con rechazadas y lleva el conteo en la etiqueta', async () => {
		ponerTraduccion('views.gallery.cull.trashRejected', 'Rechazadas ({0})');
		const { view } = await mountView([photo(1), photo(2), photo(3)]);
		wrapper = view;

		useCulling().applyMark(photo(1), 'reject');
		useCulling().applyMark(photo(2), 'reject');
		await flushPromises();

		expect(trashButton(view)?.props('label')).toBe('Rechazadas (2)');
	});

	test('el conteo baja al des-rechazar y el botón desaparece en cero', async () => {
		ponerTraduccion('views.gallery.cull.trashRejected', 'Rechazadas ({0})');
		const { view } = await mountView([photo(1), photo(2)]);
		wrapper = view;
		useCulling().applyMark(photo(1), 'reject');
		useCulling().applyMark(photo(2), 'reject');
		await flushPromises();

		useCulling().unflag(2);
		await flushPromises();
		expect(trashButton(view)?.props('label')).toBe('Rechazadas (1)');

		useCulling().unflag(1);
		await flushPromises();
		expect(trashButton(view)).toBeUndefined();
	});

	test('marcar desde el teclado de la grilla lo muestra', async () => {
		const { view } = await mountView([photo(1), photo(2)]);
		wrapper = view;

		const card = document.body.querySelector<HTMLElement>('button[data-media-id="2"]');
		card?.focus();
		card?.dispatchEvent(new KeyboardEvent('keydown', { key: 'x', bubbles: true, cancelable: true }));
		await flushPromises();

		expect(trashButton(view)).toBeDefined();
		expect(useCulling().rejectedPaths()).toEqual(['/fotos/2.jpg']);
	});
});

describe('vaciar las rechazadas', () => {
	async function withRejected(ids: number[], all = [photo(1), photo(2), photo(3)]) {
		const ctx = await mountView(all);
		wrapper = ctx.view;
		for (const id of ids) useCulling().applyMark(photo(id), 'reject');
		await flushPromises();
		return ctx;
	}

	test('el botón abre la confirmación con el conteo y no borra todavía', async () => {
		ponerTraduccion('views.gallery.cull.confirmBody', 'Se envían {0} fotos');
		const { view } = await withRejected([1, 2]);

		await trashButton(view)?.trigger('click');
		await flushPromises();

		expect(dialog()?.textContent).toContain('Se envían 2 fotos');
		expect(argumentosDe('delete_many_to_trash')).toHaveLength(0);
	});

	test('cancelar cierra y conserva las marcas', async () => {
		ponerTraduccion('views.gallery.cull.cancel', 'Cancelar');
		const { view } = await withRejected([1]);
		await trashButton(view)?.trigger('click');
		await flushPromises();

		dialogButton('Cancelar')?.click();
		await flushPromises();

		expect(dialog()).toBeNull();
		expect(argumentosDe('delete_many_to_trash')).toHaveLength(0);
		expect(useCulling().rejectCount.value).toBe(1);
	});

	test('confirmar manda las rutas rechazadas, recarga la grilla y limpia las marcas', async () => {
		ponerTraduccion('views.gallery.cull.confirm', 'Enviar');
		ponerTraduccion('views.gallery.cull.done', 'Enviadas {0}');
		const { view, setIndex } = await withRejected([1, 3]);
		responderInvoke('delete_many_to_trash', () => {
			// El backend las sacó del índice: la recarga ya no las trae.
			setIndex([photo(2)]);
			return { trashed: 2, failed: [] };
		});
		const antes = argumentosDe('search_media').length;
		await trashButton(view)?.trigger('click');
		await flushPromises();

		dialogButton('Enviar')?.click();
		await flushPromises();

		const calls = argumentosDe('delete_many_to_trash') as { paths: string[] }[];
		expect(calls).toHaveLength(1);
		expect([...(calls[0]?.paths ?? [])].sort()).toEqual(['/fotos/1.jpg', '/fotos/3.jpg']);
		expect(argumentosDe('search_media').length).toBe(antes + 1);
		expect(view.find('button[data-media-id="1"]').exists()).toBe(false);
		expect(view.find('button[data-media-id="2"]').exists()).toBe(true);
		expect(useCulling().rejectCount.value).toBe(0);
		expect(dialog()).toBeNull();
		expect(trashButton(view)).toBeUndefined();
		expect(useNotification().notifications.value.map((n) => n.message)).toContain('Enviadas 2');
	});

	test('la que falla conserva su marca y se avisa como error', async () => {
		ponerTraduccion('views.gallery.cull.confirm', 'Enviar');
		ponerTraduccion('views.gallery.cull.someFailed', 'No entraron {0}');
		ponerTraduccion('views.gallery.cull.trashRejected', 'Rechazadas ({0})');
		const { view, setIndex } = await withRejected([1, 3]);
		responderInvoke('delete_many_to_trash', () => {
			setIndex([photo(2), photo(3)]);
			return { trashed: 1, failed: [{ path: '/fotos/3.jpg', error: 'sin permiso' }] };
		});
		await trashButton(view)?.trigger('click');
		await flushPromises();

		dialogButton('Enviar')?.click();
		await flushPromises();

		expect(useCulling().markOf(1)).toBeUndefined();
		expect(useCulling().markOf(3)).toBe('reject');
		expect(trashButton(view)?.props('label')).toBe('Rechazadas (1)');
		const errores = useNotification().notifications.value.filter((n) => n.tone === 'error');
		expect(errores.map((n) => n.message)).toEqual(['No entraron 1']);
	});

	test('si el comando falla entero no recarga y las marcas se conservan', async () => {
		ponerTraduccion('views.gallery.cull.confirm', 'Enviar');
		const { view } = await withRejected([1]);
		responderInvoke('delete_many_to_trash', new Error('boom'));
		await trashButton(view)?.trigger('click');
		await flushPromises();
		const antes = argumentosDe('search_media').length;

		dialogButton('Enviar')?.click();
		await flushPromises();

		expect(argumentosDe('search_media').length).toBe(antes);
		expect(useCulling().markOf(1)).toBe('reject');
		expect(dialog()).toBeNull();
	});
});

describe('puntuar desde la grilla con el visor abierto', () => {
	test('el visor se entera: su foto actual toma el puntaje nuevo', async () => {
		const { view } = await mountView([photo(1), photo(2)]);
		wrapper = view;
		view.findComponent(ImageGrid).vm.$emit('image-clicked', { item: photo(2), items: [photo(1), photo(2)] });
		await flushPromises();
		expect(view.findComponent(Lightbox).props('currentItem')).toMatchObject({ id: 2 });

		// La grilla avisa que puntuó la foto 2 (lo que emite al apretar un dígito).
		view.findComponent(ImageGrid).vm.$emit('metadata-updated', { ...photo(2), rating: 4 });
		await flushPromises();

		expect(view.findComponent(Lightbox).props('currentItem')).toMatchObject({ id: 2, rating: 4 });
		const items = view.findComponent(Lightbox).props('items') as MediaItem[];
		expect(items.find((i) => i.id === 2)?.rating).toBe(4);
	});
});
