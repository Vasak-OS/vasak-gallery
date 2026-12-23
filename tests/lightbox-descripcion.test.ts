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

	test('no aparece en un video', async () => {
		const video = makeItem(1, { media_type: 'video' });
		const wrapper = await openViewer(video, [video]);
		expect(field(wrapper).exists()).toBe(false);
	});

	test('es perezoso: avisa al salir del campo y no en cada tecla', async () => {
		const a = makeItem(1);
		const wrapper = await openViewer(a, [a]);
		expect(field(wrapper).props('lazy')).toBe(true);
	});

	test('escribir sin salir del campo no guarda nada', async () => {
		const a = makeItem(1);
		const wrapper = await openViewer(a, [a]);
		responderInvoke('set_description', undefined);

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
		responderInvoke('set_description', undefined);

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
		responderInvoke('set_description', undefined);

		await leaveWith(wrapper, '   ');

		expect(argumentosDe('set_description')).toEqual([{ path: a.original_path, description: null }]);
		expect(updates(wrapper)[0]?.description).toBeNull();
		expect(shown(wrapper)).toBe('');
	});

	test('salir sin cambios reales no escribe el sidecar de nuevo', async () => {
		const a = makeItem(1, { description: 'igual' });
		const wrapper = await openViewer(a, [a]);
		responderInvoke('set_description', undefined);

		await leaveWith(wrapper, 'igual');
		await leaveWith(wrapper, '  igual \n');

		expect(argumentosDe('set_description')).toEqual([]);
		expect(updates(wrapper)).toEqual([]);
	});

	test('salir vacío de una foto sin nota tampoco guarda', async () => {
		const a = makeItem(1);
		const wrapper = await openViewer(a, [a]);
		responderInvoke('set_description', undefined);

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
		set.resolver(0);
		await flushPromises();

		expect(shown(wrapper)).toBe('de B');
		// La grilla igual se entera, por id, de que A quedó con su nota.
		const avisos = updates(wrapper);
		expect(avisos).toHaveLength(1);
		expect(avisos[0]?.id).toBe(1);
		expect(avisos[0]?.description).toBe('nota de A');
	});
});
