/**
 * Los cambios de configuración en vivo llegan al almacén aunque el runtime no
 * tenga `document.startViewTransition`. Si el handler la llamaba sin comprobar,
 * tiraba antes de recargar y apagar una preferencia —el mini-mapa de la galería,
 * por ejemplo— no se aplicaba: el egreso de red seguía vivo tras revocarlo.
 */

import { afterEach, describe, expect, test } from 'bun:test';
import { flushPromises, mount, type VueWrapper } from '@vue/test-utils';
import { h } from 'vue';
import WindowAppLayout from '@/layouts/WindowAppLayout.vue';
import { cargasDeConfiguracion, emit, olvidarTodo } from './dobles';

let vista: VueWrapper | null = null;
const original = (document as { startViewTransition?: unknown }).startViewTransition;

afterEach(() => {
	vista?.unmount();
	vista = null;
	(document as { startViewTransition?: unknown }).startViewTransition = original;
	olvidarTodo();
});

async function abrir() {
	vista = mount(WindowAppLayout, {
		global: { stubs: { RouterView: { render: () => h('div') } } },
	});
	await flushPromises();
	// La lectura inicial no es lo que se mira.
	cargasDeConfiguracion.cuenta = 0;
}

describe('config-changed en la ventana', () => {
	test('sin startViewTransition igual se recarga la configuración', async () => {
		(document as { startViewTransition?: unknown }).startViewTransition = undefined;
		await abrir();

		await emit('config-changed');
		await flushPromises();

		expect(cargasDeConfiguracion.cuenta).toBe(1);
	});

	test('con startViewTransition la recarga corre dentro de la transición', async () => {
		let transiciones = 0;
		(document as { startViewTransition?: unknown }).startViewTransition = (cb: () => void) => {
			transiciones++;
			cb();
		};
		await abrir();

		await emit('config-changed');
		await flushPromises();

		expect(transiciones).toBe(1);
		expect(cargasDeConfiguracion.cuenta).toBe(1);
	});
});
