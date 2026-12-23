/**
 * La descripción o nota por foto en el visor: el campo aparece sólo en las
 * imágenes, guarda al salir del campo (no en cada tecla), y el eco de un
 * guardado no pisa lo que se escribe.
 *
 * El campo es el `TextArea` `lazy` de la librería: avisa con `update:modelValue`
 * al salir. Los guardados se resuelven a demanda (`diferirInvoke`) para armar
 * «la respuesta de A llega cuando ya se miraba B» sin dormir.
 */

import { afterEach, describe, expect, test } from 'bun:test';
import { TextArea } from '@vasakgroup/vue-libvasak';
import { flushPromises, mount, type VueWrapper } from '@vue/test-utils';
import { nextTick } from 'vue';
import Lightbox from '@/components/Lightbox.vue';
import type { MediaItem } from '@/types/gallery';
import { argumentosDe, diferirInvoke, olvidarTodo, responderInvoke } from './dobles';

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

/** Un backend que devuelve la nota tal como la recibió. */
function ecoDeDescripcion() {
	responderInvoke('set_description', (args: unknown) => (args as { description: string | null }).description);
}

const field = (w: VueWrapper) => w.findComponent(TextArea);
const shown = (w: VueWrapper) => field(w).props('modelValue');
const updates = (w: VueWrapper) =>
	(w.emitted('metadata-updated') ?? []).map((e) => e[0] as MediaItem);

/** Lo que pasa al salir del campo: el `TextArea` lazy avisa con el valor. */
async function leaveWith(w: VueWrapper, text: string) {
	field(w).vm.$emit('update:modelValue', text);
	await flushPromises();
}

describe('el campo de descripción', () => {
	test('aparece en una imagen y trae la nota guardada', async () => {
		const a = makeItem(1, { description: 'Cumpleaños de la abuela' });
		const wrapper = await openViewer(a, [a]);

		expect(field(wrapper).exists()).toBe(true);
		expect(shown(wrapper)).toBe('Cumpleaños de la abuela');
	});

	test('una foto sin nota lo muestra vacío', async () => {
		const a = makeItem(1);
		const wrapper = await openViewer(a, [a]);
		expect(shown(wrapper)).toBe('');
	});

	test('también aparece en un video y trae la nota guardada', async () => {
		const video = makeItem(1, {
			media_type: 'video',
			original_path: '/home/pato/Videos/clip.mp4',
			description: 'Mi cumple',
		});
		const wrapper = await openViewer(video, [video]);

		expect(document.body.querySelector('[data-description]')).not.toBeNull();
		expect(field(wrapper).exists()).toBe(true);
		expect(shown(wrapper)).toBe('Mi cumple');
	});

	test('en un video, al salir del campo guarda con la ruta del video y avisa al padre', async () => {
		const video = makeItem(1, {
			media_type: 'video',
			original_path: '/home/pato/Videos/clip.mp4',
		});
		const wrapper = await openViewer(video, [video]);
		ecoDeDescripcion();

		await leaveWith(wrapper, '  Nota del video  ');

		expect(argumentosDe('set_description')).toEqual([
			{ path: '/home/pato/Videos/clip.mp4', description: 'Nota del video' },
		]);
		const avisos = updates(wrapper);
		expect(avisos).toHaveLength(1);
		expect(avisos[0]?.id).toBe(1);
		expect(avisos[0]?.description).toBe('Nota del video');
		expect(shown(wrapper)).toBe('Nota del video');
	});

	test('en un video, vaciar el campo limpia la nota', async () => {
		const video = makeItem(1, { media_type: 'video', description: 'vieja' });
		const wrapper = await openViewer(video, [video]);
		ecoDeDescripcion();

		await leaveWith(wrapper, ' ');

		expect(argumentosDe('set_description')).toEqual([
			{ path: video.original_path, description: null },
		]);
		expect(updates(wrapper)[0]?.description).toBeNull();
	});

	test('es perezoso: avisa al salir del campo y no en cada tecla', async () => {
		const a = makeItem(1);
		const wrapper = await openViewer(a, [a]);
		expect(field(wrapper).props('lazy')).toBe(true);
	});

	test('escribir sin salir del campo no guarda nada', async () => {
		const a = makeItem(1);
		const wrapper = await openViewer(a, [a]);
		ecoDeDescripcion();

		const area = document.body.querySelector<HTMLTextAreaElement>('textarea');
		if (!area) throw new Error('no hay textarea');
		area.value = 'a medio escribir';
		area.dispatchEvent(new Event('input', { bubbles: true }));
		await flushPromises();

		expect(argumentosDe('set_description')).toEqual([]);
		expect(updates(wrapper)).toEqual([]);
	});
});

describe('guardar al salir del campo', () => {
	test('manda la nota normalizada y avisa al padre con la foto actualizada', async () => {
		const a = makeItem(1, { rating: 3 });
		const wrapper = await openViewer(a, [a]);
		ecoDeDescripcion();

		await leaveWith(wrapper, '  Una nota  ');

		expect(argumentosDe('set_description')).toEqual([{ path: a.original_path, description: 'Una nota' }]);
		const avisos = updates(wrapper);
		expect(avisos).toHaveLength(1);
		expect(avisos[0]?.id).toBe(1);
		expect(avisos[0]?.description).toBe('Una nota');
		// El resto de la foto no se pierde.
		expect(avisos[0]?.rating).toBe(3);
		expect(shown(wrapper)).toBe('Una nota');
	});

	test('vaciar el campo limpia la nota: se manda null y se avisa null', async () => {
		const a = makeItem(1, { description: 'vieja' });
		const wrapper = await openViewer(a, [a]);
		ecoDeDescripcion();

		await leaveWith(wrapper, '   ');

		expect(argumentosDe('set_description')).toEqual([{ path: a.original_path, description: null }]);
		expect(updates(wrapper)[0]?.description).toBeNull();
		expect(shown(wrapper)).toBe('');
	});

	test('salir sin cambios reales no escribe el sidecar de nuevo', async () => {
		const a = makeItem(1, { description: 'igual' });
		const wrapper = await openViewer(a, [a]);
		ecoDeDescripcion();

		await leaveWith(wrapper, 'igual');
		await leaveWith(wrapper, '  igual \n');

		expect(argumentosDe('set_description')).toEqual([]);
		expect(updates(wrapper)).toEqual([]);
	});

	test('salir vacío de una foto sin nota tampoco guarda', async () => {
		const a = makeItem(1);
		const wrapper = await openViewer(a, [a]);
		ecoDeDescripcion();

		await leaveWith(wrapper, '  ');

		expect(argumentosDe('set_description')).toEqual([]);
	});

	test('si el backend falla no se avisa al padre', async () => {
		const a = makeItem(1);
		const wrapper = await openViewer(a, [a]);
		responderInvoke('set_description', new Error('sin permiso'));

		await leaveWith(wrapper, 'nota');

		expect(updates(wrapper)).toEqual([]);
	});
});

describe('sincronizar la descripción con la foto', () => {
	test('al cambiar de foto el campo toma la nota de la nueva', async () => {
		const a = makeItem(1, { description: 'de A' });
		const b = makeItem(2, { description: 'de B' });
		const wrapper = await openViewer(a, [a, b]);

		await wrapper.setProps({ currentItem: b });

		expect(shown(wrapper)).toBe('de B');
	});

	test('al cambiar a una foto sin nota el campo queda vacío', async () => {
		const a = makeItem(1, { description: 'de A' });
		const b = makeItem(2);
		const wrapper = await openViewer(a, [a, b]);

		await wrapper.setProps({ currentItem: b });

		expect(shown(wrapper)).toBe('');
	});

	test('el eco de la misma foto no pisa lo que se está escribiendo', async () => {
		const a = makeItem(1, { description: 'guardada' });
		const wrapper = await openViewer(a, [a]);

		// Se escribe (el campo guarda su borrador) y llega el eco de otro guardado
		// de la misma foto, por ejemplo un puntaje, con la nota vieja.
		const set = diferirInvoke('set_description');
		field(wrapper).vm.$emit('update:modelValue', 'borrador nuevo');
		await flushPromises();
		expect(set.llamadas).toBe(1);
		await wrapper.setProps({ currentItem: { ...a, rating: 4 } });

		expect(shown(wrapper)).toBe('borrador nuevo');
	});

	test('la respuesta de A llega cuando ya se miraba B y no se pinta en B', async () => {
		const a = makeItem(1);
		const b = makeItem(2, { description: 'de B' });
		const set = diferirInvoke('set_description');
		const wrapper = await openViewer(a, [a, b]);

		field(wrapper).vm.$emit('update:modelValue', 'nota de A');
		await flushPromises();
		expect(set.llamadas).toBe(1);

		await wrapper.setProps({ currentItem: b });
		set.resolver(0, 'nota de A');
		await flushPromises();

		expect(shown(wrapper)).toBe('de B');
		// La grilla igual se entera, por id, de que A quedó con su nota.
		const avisos = updates(wrapper);
		expect(avisos).toHaveLength(1);
		expect(avisos[0]?.id).toBe(1);
		expect(avisos[0]?.description).toBe('nota de A');
	});
});

describe('ediciones seguidas de la descripción', () => {
	test('restaurar la nota confirmada antes de que vuelva el guardado anterior igual se guarda', async () => {
		const a = makeItem(1, { description: 'old' });
		const set = diferirInvoke('set_description');
		const wrapper = await openViewer(a, [a]);

		await leaveWith(wrapper, 'new');
		expect(set.llamadas).toBe(1);
		// Antes de que vuelva el primero se restaura la nota confirmada: el prop
		// sigue diciendo «old», pero lo último que se pidió fue «new».
		await leaveWith(wrapper, 'old');

		set.resolver(0, 'new');
		await flushPromises();
		expect(set.llamadas).toBe(2);
		set.resolver(1, 'old');
		await flushPromises();

		expect(argumentosDe('set_description')).toEqual([
			{ path: a.original_path, description: 'new' },
			{ path: a.original_path, description: 'old' },
		]);
		expect(shown(wrapper)).toBe('old');
		expect(updates(wrapper).at(-1)?.description).toBe('old');
	});

	test('dos ediciones rápidas se guardan en orden: la segunda espera a la primera', async () => {
		const a = makeItem(1);
		const set = diferirInvoke('set_description');
		const wrapper = await openViewer(a, [a]);

		await leaveWith(wrapper, 'uno');
		await leaveWith(wrapper, 'dos');

		// Encadenadas: la segunda no sale hasta que vuelve la primera.
		expect(set.llamadas).toBe(1);
		set.resolver(0, 'uno');
		await flushPromises();
		expect(set.llamadas).toBe(2);
		set.resolver(1, 'dos');
		await flushPromises();

		expect(argumentosDe('set_description')).toEqual([
			{ path: a.original_path, description: 'uno' },
			{ path: a.original_path, description: 'dos' },
		]);
		expect(shown(wrapper)).toBe('dos');
	});

	test('el eco de un guardado superado por una edición más nueva no pisa el borrador', async () => {
		const a = makeItem(1);
		const set = diferirInvoke('set_description');
		const wrapper = await openViewer(a, [a]);

		await leaveWith(wrapper, 'uno');
		await leaveWith(wrapper, 'dos');

		set.resolver(0, 'uno');
		await flushPromises();

		// Volvió «uno» pero ya se pidió «dos»: el campo no retrocede.
		expect(shown(wrapper)).toBe('dos');
		set.resolver(1, 'dos');
		await flushPromises();
		expect(shown(wrapper)).toBe('dos');
	});

	test('si el guardado falla y no hay nada más nuevo, el campo vuelve a la nota confirmada', async () => {
		const a = makeItem(1, { description: 'confirmada' });
		const set = diferirInvoke('set_description');
		const wrapper = await openViewer(a, [a]);

		await leaveWith(wrapper, 'rota');
		set.rechazar(0);
		await flushPromises();

		expect(shown(wrapper)).toBe('confirmada');
		expect(updates(wrapper)).toEqual([]);
	});

	test('si falla un guardado superado por uno más nuevo, el borrador no se revierte', async () => {
		const a = makeItem(1, { description: 'confirmada' });
		const set = diferirInvoke('set_description');
		const wrapper = await openViewer(a, [a]);

		await leaveWith(wrapper, 'uno');
		await leaveWith(wrapper, 'dos');
		set.rechazar(0);
		await flushPromises();

		expect(shown(wrapper)).toBe('dos');
		// El guardado de «dos» sigue su curso aunque el anterior falló.
		expect(set.llamadas).toBe(2);
	});

	test('el backend devuelve la nota canónica y es la que se muestra y se avisa al padre', async () => {
		const a = makeItem(1);
		const wrapper = await openViewer(a, [a]);
		responderInvoke('set_description', 'ab');

		await leaveWith(wrapper, 'a\u000bb');

		expect(shown(wrapper)).toBe('ab');
		expect(updates(wrapper)[0]?.description).toBe('ab');
	});

	test('navegar A, B y de vuelta a A con un guardado de A en vuelo: restaurar la nota confirmada igual se guarda', async () => {
		const a = makeItem(1, { description: 'old' });
		const b = makeItem(2, { description: 'de B' });
		const set = diferirInvoke('set_description');
		const wrapper = await openViewer(a, [a, b]);

		// Se edita A y sale el guardado, que queda en vuelo.
		await leaveWith(wrapper, 'new');
		expect(set.llamadas).toBe(1);

		// Se va a B y se vuelve a A: el prop de A sigue diciendo «old», pero lo
		// último pedido para A fue «new» y el borrador lo conserva.
		await wrapper.setProps({ currentItem: b });
		expect(shown(wrapper)).toBe('de B');
		await wrapper.setProps({ currentItem: a });
		expect(shown(wrapper)).toBe('new');

		// Se restaura la nota confirmada: no es «sin cambios», porque «new» está pedido.
		await leaveWith(wrapper, 'old ');

		set.resolver(0, 'new');
		await flushPromises();
		expect(set.llamadas).toBe(2);
		set.resolver(1, 'old');
		await flushPromises();

		expect(argumentosDe('set_description')).toEqual([
			{ path: a.original_path, description: 'new' },
			{ path: a.original_path, description: 'old' },
		]);
		expect(shown(wrapper)).toBe('old');
		expect(updates(wrapper).at(-1)?.description).toBe('old');
	});
});
