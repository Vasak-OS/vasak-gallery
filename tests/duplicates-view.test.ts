/**
 * La vista de duplicados: lista los grupos que arma el backend, pide
 * confirmación antes de borrar y, al confirmar, manda la foto a la papelera.
 *
 * El diálogo se teletransporta al `body`, así que se lo busca ahí y se
 * desmonta todo a mano pase lo que pase.
 */

import { afterEach, describe, expect, test } from 'bun:test';
import { ActionButton } from '@vasakgroup/vue-libvasak';
import { flushPromises, mount, type VueWrapper } from '@vue/test-utils';
import { createMemoryHistory, createRouter } from 'vue-router';
import type { MediaItem } from '@/types/gallery';
import DuplicatesView from '@/views/DuplicatesView.vue';
import { argumentosDe, olvidarTodo, ponerTraduccion, responderInvoke } from './dobles';

let wrapper: VueWrapper | null = null;

afterEach(() => {
	wrapper?.unmount();
	wrapper = null;
	for (const leftover of document.body.querySelectorAll('[role="dialog"]')) {
		leftover.parentElement?.remove();
	}
	olvidarTodo();
});

function makeItem(id: number, name: string): MediaItem {
	return {
		id,
		original_path: `/home/pato/Imágenes/${name}`,
		thumbnail_path: `/home/pato/.cache/vasak-gallery/${name}`,
		media_type: 'image',
		created_at: '2026-09-01T10:00:00Z',
		file_size: 1024,
	};
}

const groupA = [makeItem(1, 'playa.jpg'), makeItem(2, 'playa-copia.jpg')];
const groupB = [makeItem(3, 'torta.jpg'), makeItem(4, 'torta-2.jpg'), makeItem(5, 'torta-3.jpg')];

function makeRouter() {
	const empty = { render: () => null };
	return createRouter({
		history: createMemoryHistory(),
		routes: [
			{ path: '/', name: 'gallery', component: empty },
			{ path: '/duplicates', name: 'duplicates', component: empty },
		],
	});
}

/**
 * `groups` es lo que devuelve la primera carga; `afterDelete`, lo que devuelve
 * el backend al recargar tras borrar (sin él, repite los mismos grupos).
 */
async function mountView(groups: MediaItem[][] | Error, afterDelete?: MediaItem[][]) {
	if (afterDelete) {
		let calls = 0;
		responderInvoke('find_duplicate_groups', () => (++calls === 1 ? groups : afterDelete));
	} else {
		responderInvoke('find_duplicate_groups', groups);
	}
	responderInvoke('delete_to_trash', undefined);
	const router = makeRouter();
	await router.push({ name: 'duplicates' });
	await router.isReady();
	const view = mount(DuplicatesView, { global: { plugins: [router] }, attachTo: document.body });
	await flushPromises();
	return { view, router };
}

const deleteButtons = (view: VueWrapper) =>
	view.findAllComponents(ActionButton).filter((b) => b.props('icon') === 'user-trash');

const dialogText = () => document.body.querySelector('[role="dialog"]')?.textContent ?? '';

function clickConfirm() {
	const confirm = [...document.body.querySelectorAll('[role="dialog"] button')].find((b) =>
		b.textContent?.includes('views.duplicates.delete'),
	) as HTMLButtonElement | undefined;
	confirm?.click();
}

describe('la lista de duplicados', () => {
	test('muestra cada grupo con sus fotos', async () => {
		({ view: wrapper } = await mountView([groupA, groupB]));

		expect(wrapper.findAll('section')).toHaveLength(2);
		expect(wrapper.findAll('li')).toHaveLength(5);
		expect(wrapper.text()).toContain('playa-copia.jpg');
		expect(wrapper.text()).toContain('torta-3.jpg');
		expect(argumentosDe('find_duplicate_groups')).toHaveLength(1);
	});

	test('sin duplicados muestra el estado vacío y ningún grupo', async () => {
		({ view: wrapper } = await mountView([]));

		expect(wrapper.findAll('section')).toHaveLength(0);
		expect(wrapper.text()).toContain('views.duplicates.empty');
	});

	test('si el backend falla muestra el error y deja reintentar', async () => {
		({ view: wrapper } = await mountView(new Error('sin base')));

		expect(wrapper.findAll('section')).toHaveLength(0);
		expect(wrapper.text()).toContain('views.duplicates.loadError');
		expect(wrapper.findAllComponents(ActionButton).some((b) => b.props('label') === 'common.retry')).toBe(true);
	});

	test('el botón de volver lleva a la galería', async () => {
		let router: ReturnType<typeof makeRouter>;
		({ view: wrapper, router } = await mountView([groupA]));

		await wrapper
			.findAllComponents(ActionButton)
			.find((b) => b.props('icon') === 'go-previous')
			?.trigger('click');
		await flushPromises();

		expect(router.currentRoute.value.name).toBe('gallery');
	});
});

describe('borrar un duplicado', () => {
	test('borrar pide confirmación y todavía no manda nada a la papelera', async () => {
		({ view: wrapper } = await mountView([groupA]));
		expect(dialogText()).toBe('');

		await deleteButtons(wrapper)[0]?.trigger('click');
		await flushPromises();

		expect(dialogText()).toContain('views.duplicates.confirmTitle');
		expect(argumentosDe('delete_to_trash')).toHaveLength(0);
	});

	test('confirmar manda a la papelera la ruta de esa foto y muestra lo que devuelve el backend', async () => {
		const groupBAfter = [groupB[1] as MediaItem, groupB[2] as MediaItem];
		({ view: wrapper } = await mountView([groupA, groupB], [groupA, groupBAfter]));

		await deleteButtons(wrapper)[2]?.trigger('click'); // la primera del grupo B
		await flushPromises();
		clickConfirm();
		await flushPromises();

		expect(argumentosDe('delete_to_trash')).toEqual([{ path: '/home/pato/Imágenes/torta.jpg' }]);
		// Tras borrar se vuelven a pedir los grupos al backend.
		expect(argumentosDe('find_duplicate_groups')).toHaveLength(2);
		expect(wrapper.findAll('section')).toHaveLength(2);
		expect(wrapper.text()).not.toContain('torta.jpg');
		expect(wrapper.text()).toContain('torta-2.jpg');
	});

	test('un grupo que el backend ya no devuelve desaparece de la lista', async () => {
		({ view: wrapper } = await mountView([groupA, groupB], [groupB]));

		await deleteButtons(wrapper)[0]?.trigger('click');
		await flushPromises();
		clickConfirm();
		await flushPromises();

		expect(argumentosDe('delete_to_trash')).toEqual([{ path: '/home/pato/Imágenes/playa.jpg' }]);
		expect(wrapper.findAll('section')).toHaveLength(1);
		expect(wrapper.text()).not.toContain('playa-copia.jpg');
	});

	test('borrar el del medio de un grupo transitivo deshace el grupo entero', async () => {
		// A–B y B–C juntan [A, B, C]; al borrar B, A y C ya no se parecen entre sí
		// y el backend no devuelve grupo. Filtrar en memoria dejaría [A, C].
		const transitive = [makeItem(10, 'A.jpg'), makeItem(11, 'B.jpg'), makeItem(12, 'C.jpg')];
		({ view: wrapper } = await mountView([transitive], []));

		await deleteButtons(wrapper)[1]?.trigger('click'); // B
		await flushPromises();
		clickConfirm();
		await flushPromises();

		expect(argumentosDe('delete_to_trash')).toEqual([{ path: '/home/pato/Imágenes/B.jpg' }]);
		expect(wrapper.findAll('section')).toHaveLength(0);
		expect(wrapper.findAll('li')).toHaveLength(0);
		expect(wrapper.text()).not.toContain('A.jpg');
	});

	test('el nombre con $& se muestra literal en la confirmación', async () => {
		ponerTraduccion('views.duplicates.confirmBody', 'Borrar {0} para siempre');
		({ view: wrapper } = await mountView([[makeItem(20, 'foto$&.jpg'), makeItem(21, 'otra.jpg')]]));

		await deleteButtons(wrapper)[0]?.trigger('click');
		await flushPromises();

		expect(dialogText()).toContain('Borrar foto$&.jpg para siempre');
	});

	test('si la papelera falla la foto se queda en su grupo', async () => {
		({ view: wrapper } = await mountView([groupA]));
		responderInvoke('delete_to_trash', new Error('sin permiso'));

		await deleteButtons(wrapper)[0]?.trigger('click');
		await flushPromises();
		clickConfirm();
		await flushPromises();

		expect(wrapper.findAll('li')).toHaveLength(2);
		expect(wrapper.text()).toContain('playa.jpg');
	});
});
