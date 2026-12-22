/**
 * La grilla y el filtro por etiqueta: la etiqueta activa viaja en `tags` dentro
 * del filtro de `search_media` (el backend la resuelve inclusiva de
 * descendientes), vacía no filtra y cuenta como filtro activo.
 */
import { afterEach, describe, expect, test } from 'bun:test';
import { flushPromises, mount, type VueWrapper } from '@vue/test-utils';
import ImageGrid from '@/components/ImageGrid.vue';
import { argumentosDe, olvidarTodo, responderInvoke } from './dobles';

const mounted = new Set<VueWrapper>();

afterEach(() => {
	for (const wrapper of mounted) wrapper.unmount();
	mounted.clear();
	olvidarTodo();
});

async function mountGrid() {
	responderInvoke('search_media', []);
	const wrapper = mount(ImageGrid, { props: { autoScan: false } });
	mounted.add(wrapper);
	await flushPromises();
	return wrapper;
}

const filters = () => (argumentosDe('search_media') as { filter: Record<string, unknown> }[]).map((c) => c.filter);

describe('la grilla con una etiqueta activa', () => {
	test('al arrancar no filtra por etiqueta', async () => {
		await mountGrid();

		expect(filters()).toHaveLength(1);
		expect(filters()[0]?.tags).toBeNull();
	});

	test('setTag manda la etiqueta en el filtro y reconsulta', async () => {
		const wrapper = await mountGrid();

		wrapper.vm.setTag('viaje|japón');
		await flushPromises();

		expect(filters()).toHaveLength(2);
		expect(filters()[1]?.tags).toBe('viaje|japón');
	});

	test('setTag vacío quita el filtro', async () => {
		const wrapper = await mountGrid();
		wrapper.vm.setTag('viaje');
		await flushPromises();

		wrapper.vm.setTag('');
		await flushPromises();

		expect(filters()[2]?.tags).toBeNull();
	});

	test('la etiqueta se combina con la búsqueda por nombre', async () => {
		const wrapper = await mountGrid();
		wrapper.vm.setSearch('playa');
		wrapper.vm.setTag('viaje');
		await flushPromises();

		const last = filters()[filters().length - 1];
		expect(last?.tags).toBe('viaje');
		expect(last?.query).toBe('playa');
	});

	test('con una etiqueta activa y sin resultados es «sin coincidencias», no «sin fotos»', async () => {
		const wrapper = await mountGrid();
		expect(wrapper.text()).toContain('components.imageGrid.empty');
		expect(wrapper.text()).not.toContain('components.imageGrid.emptyFiltered');

		wrapper.vm.setTag('viaje');
		await flushPromises();

		expect(wrapper.text()).toContain('components.imageGrid.emptyFiltered');
	});
});
