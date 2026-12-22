/**
 * El gestor de etiquetas: dibuja el árbol que arma el backend y deja renombrar,
 * fusionar y borrar una etiqueta, o ver sus fotos en la galería.
 *
 * Los diálogos se teletransportan al `body`: se los busca ahí y se limpian a
 * mano pase lo que pase.
 */
import { afterEach, describe, expect, test } from 'bun:test';
import { ActionButton } from '@vasakgroup/vue-libvasak';
import { flushPromises, mount, type VueWrapper } from '@vue/test-utils';
import { createMemoryHistory, createRouter } from 'vue-router';
import type { TagNode } from '@/composables/useTagTree';
import TagManagerView from '@/views/TagManagerView.vue';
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

function node(name: string, path: string, count: number, children: TagNode[] = []): TagNode {
	return { name, path, count, children };
}

/** viaje (sin uso propio) > japón (3) > tokio (1);  playa (2). */
const tree: TagNode[] = [
	node('playa', 'playa', 2),
	node('viaje', 'viaje', 0, [node('japón', 'viaje|japón', 3, [node('tokio', 'viaje|japón|tokio', 1)])]),
];

function makeRouter() {
	const empty = { render: () => null };
	return createRouter({
		history: createMemoryHistory(),
		routes: [
			{ path: '/', name: 'gallery', component: empty },
			{ path: '/tags', name: 'tags', component: empty },
		],
	});
}

async function mountView(result: TagNode[] | Error = tree) {
	responderInvoke('list_tags', result);
	responderInvoke('rename_tag', 1);
	responderInvoke('delete_tag', 1);
	const router = makeRouter();
	await router.push({ name: 'tags' });
	await router.isReady();
	const view = mount(TagManagerView, { global: { plugins: [router] }, attachTo: document.body });
	await flushPromises();
	return { view, router };
}

/** El botón de una fila por su globo (`title`), en la fila de la etiqueta pedida. */
function rowButton(view: VueWrapper, name: string, action: 'filter' | 'rename' | 'delete') {
	const row = view
		.findAll('span[title]')
		.find((s) => s.attributes('title') === name)
		?.element.parentElement;
	const title = `views.tags.${action}`;
	return [...(row?.querySelectorAll('button') ?? [])].find((b) => b.getAttribute('title') === title) as
		| HTMLButtonElement
		| undefined;
}

const dialog = () => document.body.querySelector('[role="dialog"]');
const dialogText = () => dialog()?.textContent ?? '';
const dialogButton = (text: string) =>
	[...document.body.querySelectorAll('[role="dialog"] button')].find((b) => b.textContent?.includes(text)) as
		| HTMLButtonElement
		| undefined;

async function typeInRename(value: string) {
	const input = document.body.querySelector('[role="dialog"] input') as HTMLInputElement;
	input.value = value;
	input.dispatchEvent(new Event('input', { bubbles: true }));
	await flushPromises();
}

describe('el árbol de etiquetas', () => {
	test('pide el árbol al backend y dibuja cada nodo, también los anidados', async () => {
		({ view: wrapper } = await mountView());

		expect(argumentosDe('list_tags')).toHaveLength(1);
		const text = wrapper.text();
		for (const name of ['playa', 'viaje', 'japón', 'tokio']) expect(text).toContain(name);
	});

	test('cada fila muestra la hoja y lleva la ruta completa en el globo', async () => {
		({ view: wrapper } = await mountView());

		const titles = wrapper.findAll('span[title]').map((s) => s.attributes('title'));
		expect(titles).toContain('viaje|japón|tokio');
		expect(wrapper.text()).not.toContain('viaje|japón|tokio');
	});

	test('sin etiquetas muestra el estado vacío', async () => {
		({ view: wrapper } = await mountView([]));

		expect(wrapper.text()).toContain('views.tags.empty');
	});

	test('si el backend falla muestra el error', async () => {
		({ view: wrapper } = await mountView(new Error('sin base')));

		expect(wrapper.text()).toContain('views.tags.loadError');
	});

	test('el botón de volver lleva a la galería', async () => {
		let router: ReturnType<typeof makeRouter>;
		({ view: wrapper, router } = await mountView());

		await wrapper
			.findAllComponents(ActionButton)
			.find((b) => b.props('icon') === 'go-previous')
			?.trigger('click');
		await flushPromises();

		expect(router.currentRoute.value.name).toBe('gallery');
	});
});

describe('ver las fotos de una etiqueta', () => {
	test('navega a la galería con la ruta completa en ?tag=', async () => {
		let router: ReturnType<typeof makeRouter>;
		({ view: wrapper, router } = await mountView());

		rowButton(wrapper, 'viaje|japón', 'filter')?.click();
		await flushPromises();

		expect(router.currentRoute.value.name).toBe('gallery');
		expect(router.currentRoute.value.query.tag).toBe('viaje|japón');
	});
});

describe('renombrar y fusionar', () => {
	test('renombrar abre el diálogo con la ruta actual y todavía no manda nada', async () => {
		({ view: wrapper } = await mountView());
		expect(dialog()).toBeNull();

		rowButton(wrapper, 'viaje', 'rename')?.click();
		await flushPromises();

		expect(dialogText()).toContain('views.tags.renameTitle');
		expect((document.body.querySelector('[role="dialog"] input') as HTMLInputElement).value).toBe('viaje');
		expect(argumentosDe('rename_tag')).toHaveLength(0);
	});

	test('con la ruta sin cambiar no se puede confirmar', async () => {
		({ view: wrapper } = await mountView());
		rowButton(wrapper, 'viaje', 'rename')?.click();
		await flushPromises();

		expect(dialogButton('views.tags.renameConfirm')?.disabled).toBe(true);
	});

	test('confirmar manda {from, to} y recarga el árbol', async () => {
		({ view: wrapper } = await mountView());
		rowButton(wrapper, 'viaje', 'rename')?.click();
		await flushPromises();
		await typeInRename('vacaciones');

		dialogButton('views.tags.renameConfirm')?.click();
		await flushPromises();

		expect(argumentosDe('rename_tag')).toEqual([{ from: 'viaje', to: 'vacaciones' }]);
		expect(argumentosDe('list_tags')).toHaveLength(2);
		expect(dialog()).toBeNull();
	});

	test('si el destino ya existe avisa de la fusión y el botón dice «Fusionar»', async () => {
		({ view: wrapper } = await mountView());
		rowButton(wrapper, 'viaje|japón', 'rename')?.click();
		await flushPromises();
		expect(dialogText()).not.toContain('views.tags.mergeWarning');
		expect(dialogButton('views.tags.mergeConfirm')).toBeUndefined();

		await typeInRename('playa');

		expect(dialogText()).toContain('views.tags.mergeWarning');
		expect(dialogButton('views.tags.mergeConfirm')).toBeDefined();
		expect(dialogButton('views.tags.renameConfirm')).toBeUndefined();
	});

	test('el aviso de fusión dice a qué etiqueta se funde', async () => {
		ponerTraduccion('views.tags.mergeWarning', 'Se fusiona con «{0}»');
		({ view: wrapper } = await mountView());
		rowButton(wrapper, 'viaje|japón', 'rename')?.click();
		await flushPromises();

		await typeInRename(' playa ');

		expect(dialogText()).toContain('Se fusiona con «playa»');
	});

	test('confirmar una fusión manda el destino existente', async () => {
		({ view: wrapper } = await mountView());
		rowButton(wrapper, 'viaje|japón', 'rename')?.click();
		await flushPromises();
		await typeInRename('playa');

		dialogButton('views.tags.mergeConfirm')?.click();
		await flushPromises();

		expect(argumentosDe('rename_tag')).toEqual([{ from: 'viaje|japón', to: 'playa' }]);
	});

	test('si el renombrado falla deja el diálogo abierto y recarga el árbol', async () => {
		({ view: wrapper } = await mountView());
		responderInvoke('rename_tag', new Error('sin permiso'));
		rowButton(wrapper, 'viaje', 'rename')?.click();
		await flushPromises();
		await typeInRename('vacaciones');

		dialogButton('views.tags.renameConfirm')?.click();
		await flushPromises();

		expect(dialog()).not.toBeNull();
		// No es atómico entre imágenes: pudo cambiar alguna antes de fallar.
		expect(argumentosDe('list_tags')).toHaveLength(2);
	});

	test('el diálogo de renombrar no trae la advertencia de cambios parciales antes de fallar', async () => {
		ponerTraduccion('views.tags.partialChangeWarning', 'AVISO-PARCIAL');
		({ view: wrapper } = await mountView());

		rowButton(wrapper, 'viaje', 'rename')?.click();
		await flushPromises();

		expect(dialogText()).not.toContain('AVISO-PARCIAL');
	});

	test('si el renombrado falla el diálogo avisa que pudo cambiar algunas fotos', async () => {
		ponerTraduccion('views.tags.partialChangeWarning', 'AVISO-PARCIAL');
		({ view: wrapper } = await mountView());
		responderInvoke('rename_tag', new Error('sin permiso'));
		rowButton(wrapper, 'viaje', 'rename')?.click();
		await flushPromises();
		await typeInRename('vacaciones');

		dialogButton('views.tags.renameConfirm')?.click();
		await flushPromises();

		expect(dialogText()).toContain('AVISO-PARCIAL');
	});

	test('la advertencia del renombrado no sobrevive a cerrar y volver a abrir el diálogo', async () => {
		ponerTraduccion('views.tags.partialChangeWarning', 'AVISO-PARCIAL');
		({ view: wrapper } = await mountView());
		responderInvoke('rename_tag', new Error('sin permiso'));
		rowButton(wrapper, 'viaje', 'rename')?.click();
		await flushPromises();
		await typeInRename('vacaciones');
		dialogButton('views.tags.renameConfirm')?.click();
		await flushPromises();
		expect(dialogText()).toContain('AVISO-PARCIAL');

		dialogButton('views.tags.cancel')?.click();
		await flushPromises();
		rowButton(wrapper, 'viaje', 'rename')?.click();
		await flushPromises();

		expect(dialogText()).not.toContain('AVISO-PARCIAL');
	});

	test('un destino dentro de la descendencia del origen no se puede confirmar y avisa', async () => {
		({ view: wrapper } = await mountView());
		rowButton(wrapper, 'viaje', 'rename')?.click();
		await flushPromises();

		await typeInRename('viaje|nuevo');

		expect(dialogText()).toContain('views.tags.invalidDescendant');
		expect(dialogText()).not.toContain('views.tags.mergeWarning');
		const confirm = dialogButton('views.tags.renameConfirm');
		expect(confirm?.disabled).toBe(true);
		confirm?.click();
		await flushPromises();
		expect(argumentosDe('rename_tag')).toHaveLength(0);
	});

	test('mover una rama hacia arriba o a otra rama no es un destino inválido', async () => {
		({ view: wrapper } = await mountView());
		rowButton(wrapper, 'viaje|japón', 'rename')?.click();
		await flushPromises();

		await typeInRename('viaje');
		expect(dialogText()).not.toContain('views.tags.invalidDescendant');
		expect(dialogButton('views.tags.mergeConfirm')?.disabled).toBe(false);

		await typeInRename('otra|rama');
		expect(dialogText()).not.toContain('views.tags.invalidDescendant');
		expect(dialogButton('views.tags.renameConfirm')?.disabled).toBe(false);
	});

	test('el aviso de fusión muestra el texto literal aunque lleve «$&»', async () => {
		ponerTraduccion('views.tags.mergeWarning', 'Se fusiona con «{0}»');
		const raro = 'budget$&2026';
		({ view: wrapper } = await mountView([node('playa', 'playa', 1), node(raro, raro, 1)]));
		rowButton(wrapper, 'playa', 'rename')?.click();
		await flushPromises();

		await typeInRename(raro);

		expect(dialogText()).toContain(`Se fusiona con «${raro}»`);
	});
});

describe('borrar', () => {
	test('borrar pide confirmación y todavía no manda nada', async () => {
		({ view: wrapper } = await mountView());

		rowButton(wrapper, 'viaje', 'delete')?.click();
		await flushPromises();

		expect(dialogText()).toContain('views.tags.deleteTitle');
		expect(argumentosDe('delete_tag')).toHaveLength(0);
	});

	test('confirmar manda la ruta completa de la etiqueta y recarga', async () => {
		({ view: wrapper } = await mountView());
		rowButton(wrapper, 'viaje|japón', 'delete')?.click();
		await flushPromises();

		dialogButton('views.tags.deleteConfirm')?.click();
		await flushPromises();

		expect(argumentosDe('delete_tag')).toEqual([{ tag: 'viaje|japón' }]);
		expect(argumentosDe('list_tags')).toHaveLength(2);
		expect(dialog()).toBeNull();
	});

	test('si el borrado falla deja el diálogo abierto y recarga el árbol', async () => {
		({ view: wrapper } = await mountView());
		responderInvoke('delete_tag', new Error('sin permiso'));
		rowButton(wrapper, 'viaje', 'delete')?.click();
		await flushPromises();

		dialogButton('views.tags.deleteConfirm')?.click();
		await flushPromises();

		expect(dialog()).not.toBeNull();
		expect(argumentosDe('list_tags')).toHaveLength(2);
	});

	test('el diálogo de borrar no trae la advertencia de cambios parciales antes de fallar', async () => {
		ponerTraduccion('views.tags.partialChangeWarning', 'AVISO-PARCIAL');
		({ view: wrapper } = await mountView());

		rowButton(wrapper, 'viaje', 'delete')?.click();
		await flushPromises();

		expect(dialogText()).not.toContain('AVISO-PARCIAL');
	});

	test('si el borrado falla el diálogo avisa que pudo borrar en algunas fotos', async () => {
		ponerTraduccion('views.tags.partialChangeWarning', 'AVISO-PARCIAL');
		({ view: wrapper } = await mountView());
		responderInvoke('delete_tag', new Error('sin permiso'));
		rowButton(wrapper, 'viaje', 'delete')?.click();
		await flushPromises();

		dialogButton('views.tags.deleteConfirm')?.click();
		await flushPromises();

		expect(dialogText()).toContain('AVISO-PARCIAL');
	});

	test('la advertencia del borrado no sobrevive a cerrar y volver a abrir el diálogo', async () => {
		ponerTraduccion('views.tags.partialChangeWarning', 'AVISO-PARCIAL');
		({ view: wrapper } = await mountView());
		responderInvoke('delete_tag', new Error('sin permiso'));
		rowButton(wrapper, 'viaje', 'delete')?.click();
		await flushPromises();
		dialogButton('views.tags.deleteConfirm')?.click();
		await flushPromises();
		expect(dialogText()).toContain('AVISO-PARCIAL');

		dialogButton('views.tags.cancel')?.click();
		await flushPromises();
		rowButton(wrapper, 'viaje', 'delete')?.click();
		await flushPromises();

		expect(dialogText()).not.toContain('AVISO-PARCIAL');
	});

	test('el cuerpo del borrado muestra el texto literal aunque la etiqueta lleve «$&»', async () => {
		ponerTraduccion('views.tags.deleteBody', 'Se borra «{0}»');
		const raro = 'budget$&2026';
		({ view: wrapper } = await mountView([node(raro, raro, 1)]));
		rowButton(wrapper, raro, 'delete')?.click();
		await flushPromises();

		expect(dialogText()).toContain(`Se borra «${raro}»`);
	});

	test('cancelar no borra nada', async () => {
		({ view: wrapper } = await mountView());
		rowButton(wrapper, 'viaje', 'delete')?.click();
		await flushPromises();

		dialogButton('views.tags.cancel')?.click();
		await flushPromises();

		expect(argumentosDe('delete_tag')).toHaveLength(0);
		expect(dialog()).toBeNull();
	});
});
