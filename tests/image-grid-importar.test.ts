/**
 * La importación desde la grilla: el botón abre el selector de carpeta nativo y,
 * si se elige un origen, dispara el comando del backend; lo que el backend
 * avisa al terminar (o al fallar) sube a la vista como evento.
 *
 * El selector es el plugin de diálogo de Tauri, que habla por `invoke`: se lo
 * responde en el doble de `invoke` como cualquier otro comando.
 */
import { afterEach, describe, expect, test } from 'bun:test';
import { flushPromises, mount, type VueWrapper } from '@vue/test-utils';
import ImageGrid from '@/components/ImageGrid.vue';
import { argumentosDe, emit, olvidarTodo, responderInvoke } from './dobles';

const mounted = new Set<VueWrapper>();

afterEach(() => {
	for (const wrapper of mounted) wrapper.unmount();
	mounted.clear();
	olvidarTodo();
});

async function montarGrilla() {
	responderInvoke('search_media', []);
	responderInvoke('import_media', undefined);
	const wrapper = mount(ImageGrid, { props: { autoScan: false } });
	mounted.add(wrapper);
	await flushPromises();
	return wrapper;
}

const SELECTOR = 'plugin:dialog|open';

describe('importar desde la grilla', () => {
	test('si se cancela el selector de carpeta no se importa nada', async () => {
		const wrapper = await montarGrilla();
		responderInvoke(SELECTOR, null);

		await wrapper.vm.importMedia();

		expect(argumentosDe(SELECTOR)).toHaveLength(1);
		expect(argumentosDe('import_media')).toHaveLength(0);
		expect(wrapper.emitted('scan-started')).toBeUndefined();
	});

	test('con una carpeta elegida se importa esa carpeta y se avisa que arrancó', async () => {
		const wrapper = await montarGrilla();
		responderInvoke(SELECTOR, '/run/media/pato/TARJETA');

		await wrapper.vm.importMedia();

		expect(argumentosDe('import_media')).toEqual([{ source: '/run/media/pato/TARJETA' }]);
		expect(wrapper.emitted('scan-started')).toHaveLength(1);
	});

	test('al terminar, la grilla recarga y sube el recuento de copiados y salteados', async () => {
		const wrapper = await montarGrilla();
		responderInvoke(SELECTOR, '/run/media/pato/TARJETA');
		await wrapper.vm.importMedia();
		const cargasAntes = argumentosDe('search_media').length;

		await emit('import_completed', { destination: '/x', copied: 7, skipped: 3, errors: 1 });
		await flushPromises();

		expect(argumentosDe('search_media').length).toBeGreaterThan(cargasAntes);
		expect(wrapper.emitted('import-completed')).toEqual([[{ copied: 7, skipped: 3, errors: 1 }]]);
		expect(wrapper.emitted('scan-completed')).toEqual([[{ total: 7, errors: 1 }]]);
	});

	test('si la importación falla, sube el mensaje y se puede volver a importar', async () => {
		const wrapper = await montarGrilla();
		responderInvoke(SELECTOR, '/run/media/pato/TARJETA');
		await wrapper.vm.importMedia();

		await emit('import_failed', 'El origen no es una carpeta accesible');
		await flushPromises();

		expect(wrapper.emitted('import-failed')).toEqual([['El origen no es una carpeta accesible']]);

		await wrapper.vm.importMedia();
		expect(argumentosDe('import_media')).toHaveLength(2);
	});

	test('mientras una importación está en curso no se abre otro selector', async () => {
		const wrapper = await montarGrilla();
		responderInvoke(SELECTOR, '/run/media/pato/TARJETA');
		await wrapper.vm.importMedia();

		await wrapper.vm.importMedia();

		expect(argumentosDe(SELECTOR)).toHaveLength(1);
		expect(argumentosDe('import_media')).toHaveLength(1);
	});
});
