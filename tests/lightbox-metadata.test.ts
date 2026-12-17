/**
 * El puntaje y las etiquetas en el visor: lo que pasa cuando las respuestas del
 * backend tardan, se cruzan o fallan, y cuando se escribe en el campo.
 *
 * Los guardados se resuelven a demanda (`diferirInvoke`), no al llamarlos: es
 * la única forma de armar «llegó la respuesta de A cuando ya se miraba B» o
 * «se mandó B antes de que volviera A» sin dormir.
 */

import { afterEach, describe, expect, test } from 'bun:test';
import { ActionButton, Chip } from '@vasakgroup/vue-libvasak';
import { flushPromises, mount, type VueWrapper } from '@vue/test-utils';
import { defineComponent, h, nextTick, ref } from 'vue';
import Lightbox from '@/components/Lightbox.vue';
import MediaCard from '@/components/ui/MediaCard.vue';
import ImageGrid from '@/components/ImageGrid.vue';
import type { MediaItem } from '@/types/gallery';
import GalleryView from '@/views/GalleryView.vue';
import { argumentosDe, diferirInvoke, emit, olvidarTodo, responderInvoke } from './dobles';

function makeItem(id: number, extra: Partial<MediaItem> = {}): MediaItem {
	return {
		id,
		original_path: `/home/pato/Imágenes/item-${id}.png`,
		thumbnail_path: `/home/pato/.cache/vasak-gallery/item-${id}.png`,
		media_type: 'image',
		created_at: '2026-09-01T10:00:00Z',
		file_size: 1024,
		...extra,
	};
}

/** El visor se teletransporta al `body`: se desmonta a mano pase lo que pase. */
const mounted = new Set<VueWrapper>();

afterEach(() => {
	for (const wrapper of mounted) wrapper.unmount();
	mounted.clear();
	for (const leftover of document.body.querySelectorAll('[role="dialog"]')) {
		leftover.parentElement?.remove();
	}
	olvidarTodo();
});

async function openViewer(current: MediaItem, items: MediaItem[]) {
	const wrapper = mount(Lightbox, {
		props: { isOpen: true, currentItem: current, items },
		attachTo: document.body,
	});
	mounted.add(wrapper);
	await nextTick();
	return wrapper;
}

const isStar = (b: { props: (k: string) => unknown }) =>
	b.props('icon') === 'starred' || b.props('icon') === 'non-starred';

const stars = (w: VueWrapper) => w.findAllComponents(ActionButton).filter(isStar);
const filledStars = (w: VueWrapper) => stars(w).filter((s) => s.props('icon') === 'starred').length;
const chipLabels = (w: VueWrapper) => w.findAllComponents(Chip).map((c) => c.props('label'));

function tagInput(): HTMLInputElement {
	const input = document.body.querySelector<HTMLInputElement>('[data-metadata-panel] input');
	if (!input) throw new Error('no hay campo de etiquetas');
	return input;
}

async function typeTag(text: string) {
	const input = tagInput();
	input.value = text;
	input.dispatchEvent(new Event('input', { bubbles: true }));
	await nextTick();
}

async function submitTag(text: string) {
	await typeTag(text);
	tagInput().dispatchEvent(
		new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true })
	);
	await nextTick();
}

/** Lo que se avisó al padre con `metadata-updated`, en orden. */
const updates = (w: VueWrapper) => (w.emitted('metadata-updated') ?? []).map((e) => e[0] as MediaItem);

describe('el teclado con el foco en el campo de etiquetas', () => {
	function press(target: EventTarget, key: string) {
		const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true });
		target.dispatchEvent(event);
		return event;
	}

	test('las flechas no navegan', async () => {
		const items = [makeItem(1), makeItem(2), makeItem(3)];
		const wrapper = await openViewer(items[1] as MediaItem, items);

		press(tagInput(), 'ArrowRight');
		press(tagInput(), 'ArrowLeft');

		expect(wrapper.emitted('navigate')).toBeUndefined();
	});

	test('fuera del campo las mismas flechas sí navegan', async () => {
		// El control de la prueba de arriba: sin esto, «no navega» podría ser
		// que las flechas ya no navegan en ningún lado.
		const items = [makeItem(1), makeItem(2), makeItem(3)];
		const wrapper = await openViewer(items[1] as MediaItem, items);

		press(document.body, 'ArrowRight');
		press(document.body, 'ArrowLeft');

		expect(wrapper.emitted('navigate')).toHaveLength(2);
	});

	test('el espacio llega al campo: no se le cancela como tecla del visor', async () => {
		const items = [makeItem(1), makeItem(2)];
		await openViewer(items[0] as MediaItem, items);

		expect(press(tagInput(), ' ').defaultPrevented).toBe(false);
		// Fuera del campo, el visor sí se queda con el espacio.
		expect(press(document.body, ' ').defaultPrevented).toBe(true);
	});

	test('el más y el menos se escriben en el campo y no hacen zoom', async () => {
		const items = [makeItem(1), makeItem(2)];
		await openViewer(items[0] as MediaItem, items);

		expect(press(tagInput(), '+').defaultPrevented).toBe(false);
		expect(press(tagInput(), '-').defaultPrevented).toBe(false);
		expect(press(document.body, '+').defaultPrevented).toBe(true);
	});
});

describe('un guardado que vuelve cuando ya se miraba otra foto', () => {
	test('el puntaje de A no se pinta en B', async () => {
		const a = makeItem(1);
		const b = makeItem(2);
		const set = diferirInvoke('set_rating');
		const wrapper = await openViewer(a, [a, b]);

		await stars(wrapper)[3]?.trigger('click');
		expect(set.llamadas).toBe(1);

		// Se navega a B antes de que conteste el backend.
		await wrapper.setProps({ currentItem: b });
		expect(filledStars(wrapper)).toBe(0);

		set.resolver(0);
		await flushPromises();

		expect(filledStars(wrapper)).toBe(0);
	});

	test('el aviso al padre lleva el id de A, para que la grilla actualice la correcta', async () => {
		const a = makeItem(1);
		const b = makeItem(2);
		const set = diferirInvoke('set_rating');
		const wrapper = await openViewer(a, [a, b]);

		await stars(wrapper)[3]?.trigger('click');
		await wrapper.setProps({ currentItem: b });
		set.resolver(0);
		await flushPromises();

		const avisos = updates(wrapper);
		expect(avisos).toHaveLength(1);
		expect(avisos[0]?.id).toBe(1);
		expect(avisos[0]?.rating).toBe(4);
	});

	test('las etiquetas de A tampoco pisan las de B', async () => {
		const a = makeItem(1);
		const b = makeItem(2, { tags: ['de-b'] });
		const set = diferirInvoke('set_tags');
		const wrapper = await openViewer(a, [a, b]);

		await submitTag('de-a');
		expect(set.llamadas).toBe(1);
		await wrapper.setProps({ currentItem: b });
		expect(chipLabels(wrapper)).toEqual(['de-b']);

		set.resolver(0);
		await flushPromises();

		expect(chipLabels(wrapper)).toEqual(['de-b']);
		const avisos = updates(wrapper);
		expect(avisos).toHaveLength(1);
		expect(avisos[0]?.id).toBe(1);
		expect(avisos[0]?.tags).toEqual(['de-a']);
	});

	test('el aviso parte de lo más nuevo que tiene el padre, no de la foto vieja', async () => {
		// Mientras volvía el guardado de etiquetas, el padre ya tenía el puntaje
		// nuevo de la misma foto: el aviso no puede devolverlo al viejo.
		const a = makeItem(1);
		const set = diferirInvoke('set_tags');
		const wrapper = await openViewer(a, [a]);

		await submitTag('playa');
		await wrapper.setProps({ items: [{ ...a, rating: 2 }] });
		set.resolver(0);
		await flushPromises();

		expect(updates(wrapper)[0]).toMatchObject({ id: 1, rating: 2, tags: ['playa'] });
	});
});

describe('las ediciones rápidas de etiquetas', () => {
	test('A y después B antes de que conteste el primero guardan [A] y luego [A, B]', async () => {
		const a = makeItem(1);
		const set = diferirInvoke('set_tags');
		const wrapper = await openViewer(a, [a]);

		await submitTag('A');
		await submitTag('B');
		// Se ve ya, sin esperar al disco...
		expect(chipLabels(wrapper)).toEqual(['A', 'B']);
		// ...pero los guardados salen de a uno, en orden.
		expect(set.llamadas).toBe(1);

		set.resolver(0);
		await flushPromises();
		expect(set.llamadas).toBe(2);
		set.resolver(1);
		await flushPromises();

		expect(argumentosDe('set_tags')).toEqual([
			{ path: a.original_path, tags: ['A'] },
			{ path: a.original_path, tags: ['A', 'B'] },
		]);
		expect(chipLabels(wrapper)).toEqual(['A', 'B']);
		expect(updates(wrapper).at(-1)?.tags).toEqual(['A', 'B']);
	});

	test('la respuesta de la primera no borra de la pantalla lo que se agregó después', async () => {
		const a = makeItem(1);
		const set = diferirInvoke('set_tags');
		const wrapper = await openViewer(a, [a]);

		await submitTag('A');
		await submitTag('B');
		set.resolver(0);
		await flushPromises();

		// Con la segunda todavía en vuelo, B sigue ahí.
		expect(chipLabels(wrapper)).toEqual(['A', 'B']);
	});

	test('quitar dos etiquetas seguidas acumula: [b, c] y luego [c]', async () => {
		const a = makeItem(1, { tags: ['a', 'b', 'c'] });
		const set = diferirInvoke('set_tags');
		const wrapper = await openViewer(a, [a]);

		await wrapper
			.findAllComponents(Chip)
			.find((c) => c.props('label') === 'a')
			?.trigger('click');
		await wrapper
			.findAllComponents(Chip)
			.find((c) => c.props('label') === 'b')
			?.trigger('click');
		expect(chipLabels(wrapper)).toEqual(['c']);

		set.resolver(0);
		await flushPromises();
		set.resolver(1);
		await flushPromises();

		expect(argumentosDe('set_tags')).toEqual([
			{ path: a.original_path, tags: ['b', 'c'] },
			{ path: a.original_path, tags: ['c'] },
		]);
		expect(chipLabels(wrapper)).toEqual(['c']);
	});

	test('si el guardado falla, se vuelve a lo último confirmado', async () => {
		const a = makeItem(1, { tags: ['a'] });
		const set = diferirInvoke('set_tags');
		const wrapper = await openViewer(a, [a]);

		await submitTag('b');
		expect(chipLabels(wrapper)).toEqual(['a', 'b']);

		set.rechazar(0, new Error('disco lleno'));
		await flushPromises();

		expect(chipLabels(wrapper)).toEqual(['a']);
		expect(updates(wrapper)).toHaveLength(0);
	});

	test('un guardado que falla no impide el siguiente de la cola', async () => {
		const a = makeItem(1);
		const set = diferirInvoke('set_tags');
		const wrapper = await openViewer(a, [a]);

		await submitTag('A');
		await submitTag('B');
		set.rechazar(0);
		await flushPromises();
		expect(set.llamadas).toBe(2);
		set.resolver(1);
		await flushPromises();

		expect(updates(wrapper).at(-1)?.tags).toEqual(['A', 'B']);
		expect(chipLabels(wrapper)).toEqual(['A', 'B']);
	});
});

describe('el borrador de etiqueta', () => {
	test('puntuar no lo borra', async () => {
		const a = makeItem(1);
		const set = diferirInvoke('set_rating');
		const wrapper = await openViewer(a, [a]);

		await typeTag('en prog');
		await stars(wrapper)[2]?.trigger('click');
		set.resolver(0);
		await flushPromises();
		// El padre devuelve la misma foto con el puntaje nuevo.
		await wrapper.setProps({ currentItem: { ...a, rating: 3 } });
		await flushPromises();

		expect(tagInput().value).toBe('en prog');
		expect(filledStars(wrapper)).toBe(3);
	});

	test('cambiar de foto sí lo limpia', async () => {
		const a = makeItem(1);
		const b = makeItem(2);
		const wrapper = await openViewer(a, [a, b]);

		await typeTag('en prog');
		await wrapper.setProps({ currentItem: b });
		await flushPromises();

		expect(tagInput().value).toBe('');
	});
});

describe('la vista de la galería con un guardado tardío', () => {
	test('la grilla actualiza a A por id y el visor sigue en B', async () => {
		const a = makeItem(1);
		const b = makeItem(2);
		responderInvoke('scan_media', new Promise(() => {}));
		responderInvoke('search_media', [a, b]);
		const set = diferirInvoke('set_rating');
		const view = mount(GalleryView, { attachTo: document.body });
		mounted.add(view);
		await flushPromises();
		// Con el escaneo avisando que terminó, la grilla carga las fotos.
		await emit('scan_completed', { total_found: 2, processed: 2, errors: 0 });
		await flushPromises();

		view.findComponent(ImageGrid).vm.$emit('image-clicked', { item: a, items: [a, b] });
		await flushPromises();
		const lightbox = view.findComponent(Lightbox);
		expect(lightbox.props('currentItem')).toMatchObject({ id: 1 });

		await stars(view)[3]?.trigger('click');
		// Se pasa a B (el botón «siguiente» del visor) antes de la respuesta.
		await view
			.findAllComponents(ActionButton)
			.find((x) => x.props('icon') === 'go-next')
			?.trigger('click');
		await flushPromises();
		expect(lightbox.props('currentItem')).toMatchObject({ id: 2 });

		set.resolver(0);
		await flushPromises();

		// El visor no vuelve a A...
		expect(lightbox.props('currentItem')).toMatchObject({ id: 2 });
		expect(filledStars(view)).toBe(0);
		// ...y la grilla y la lista del visor tienen el puntaje en la foto correcta.
		const card = (id: number) =>
			view.findAllComponents(MediaCard).find((c) => (c.props('item') as MediaItem).id === id);
		expect((card(1)?.props('item') as MediaItem).rating).toBe(4);
		expect((card(2)?.props('item') as MediaItem).rating ?? null).toBeNull();
		const listed = lightbox.props('items') as MediaItem[];
		expect(listed.find((i) => i.id === 1)?.rating).toBe(4);
		expect(listed.find((i) => i.id === 2)?.rating ?? null).toBeNull();
	});
});

describe('el padre que reemplaza currentItem con el eco de cada guardado', () => {
	/** Como `GalleryView`: al recibir `metadata-updated` cambia `currentItem` por un objeto nuevo. */
	function mountConnected(photo: MediaItem) {
		const current = ref<MediaItem>(photo);
		const Parent = defineComponent({
			setup: () => () =>
				h(Lightbox, {
					isOpen: true,
					currentItem: current.value,
					items: [current.value],
					onMetadataUpdated: (item: MediaItem) => {
						current.value = item;
					},
				}),
		});
		const wrapper = mount(Parent, { attachTo: document.body });
		mounted.add(wrapper);
		return wrapper;
	}

	test('el eco atrasado del guardado de A no pierde B, que sigue en vuelo', async () => {
		const photo = makeItem(1);
		const set = diferirInvoke('set_tags');
		const wrapper = mountConnected(photo);
		await nextTick();

		await submitTag('A');
		await submitTag('B');
		expect(chipLabels(wrapper)).toEqual(['A', 'B']);

		// Termina el guardado de A: el padre recibe [A] y reemplaza currentItem.
		set.resolver(0);
		await flushPromises();
		expect(chipLabels(wrapper)).toEqual(['A', 'B']);

		// Se agrega C antes de que termine el guardado de B.
		await submitTag('C');
		expect(chipLabels(wrapper)).toEqual(['A', 'B', 'C']);

		set.resolver(1);
		await flushPromises();
		set.resolver(2);
		await flushPromises();

		expect(argumentosDe('set_tags')).toEqual([
			{ path: photo.original_path, tags: ['A'] },
			{ path: photo.original_path, tags: ['A', 'B'] },
			{ path: photo.original_path, tags: ['A', 'B', 'C'] },
		]);
		expect(chipLabels(wrapper)).toEqual(['A', 'B', 'C']);
	});
});

describe('los guardados en vuelo se cuentan por foto', () => {
	test('con un guardado de A en vuelo, la metadata nueva de B sí se muestra', async () => {
		// Con un contador global, el guardado pendiente de A hacía que el visor
		// tomara la metadata que llega de B por «eco atrasado» y la ignorara.
		const a = makeItem(1);
		const b = makeItem(2, { tags: ['x'] });
		diferirInvoke('set_tags');
		const wrapper = await openViewer(a, [a, b]);

		await submitTag('de-a'); // guardado de A queda en vuelo
		await wrapper.setProps({ currentItem: b });
		expect(chipLabels(wrapper)).toEqual(['x']);

		// El padre trae a B actualizada (otro objeto, misma foto, otras etiquetas).
		await wrapper.setProps({ currentItem: { ...b, tags: ['x', 'y'] } });

		expect(chipLabels(wrapper)).toEqual(['x', 'y']);
	});

	test('con un guardado de A en vuelo, el puntaje y las etiquetas de B se editan y guardan normal', async () => {
		const a = makeItem(1);
		const b = makeItem(2);
		const set = diferirInvoke('set_tags');
		const wrapper = await openViewer(a, [a, b]);

		await submitTag('de-a');
		await wrapper.setProps({ currentItem: b });
		await submitTag('de-b');
		expect(chipLabels(wrapper)).toEqual(['de-b']);

		// Los guardados salen en orden: primero A, después B.
		set.resolver(0);
		await flushPromises();
		expect(set.llamadas).toBe(2);
		set.resolver(1);
		await flushPromises();

		expect(argumentosDe('set_tags')).toEqual([
			{ path: a.original_path, tags: ['de-a'] },
			{ path: b.original_path, tags: ['de-b'] },
		]);
		expect(chipLabels(wrapper)).toEqual(['de-b']);
		expect(updates(wrapper).map((u) => [u.id, u.tags])).toEqual([
			[1, ['de-a']],
			[2, ['de-b']],
		]);
	});

	test('la metadata nueva de B se muestra mientras A todavía tiene un guardado pendiente en la cola', async () => {
		// Garantiza el contador por foto: con dos guardados de A en cola, aun
		// después de que baja el primero queda uno de A pendiente, y eso no debe
		// frenar la actualización de B. (Con la cola serial, B no puede fallar
		// con un guardado de A aún pendiente: esto es lo observable que distingue
		// «por foto» de «global».)
		const a = makeItem(1);
		const b = makeItem(2, { tags: ['x'] });
		const set = diferirInvoke('set_tags');
		const wrapper = await openViewer(a, [a, b]);

		await submitTag('a1');
		await submitTag('a2');
		await wrapper.setProps({ currentItem: b });

		set.resolver(0); // baja el primero de A; el segundo sigue pendiente
		await flushPromises();
		expect(set.llamadas).toBe(2);

		await wrapper.setProps({ currentItem: { ...b, tags: ['x', 'y'] } });

		expect(chipLabels(wrapper)).toEqual(['x', 'y']);
	});
});
