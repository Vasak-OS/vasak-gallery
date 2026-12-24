/**
 * El visor «abrir con»: muestra la imagen que llega por argumento (arranque en
 * frío, `tomar_imagen_pendiente`) o por ruteo en vivo (evento `abrir-imagen`), y
 * si no carga cae al estado de error con la salida al sistema.
 */

import { afterEach, describe, expect, test } from 'bun:test';
import { flushPromises, mount, type VueWrapper } from '@vue/test-utils';
import OpenWithViewer from '@/components/OpenWithViewer.vue';
import { abiertos, argumentosDe, emit, olvidarTodo, responderInvoke } from './dobles';

const mounted = new Set<VueWrapper>();

afterEach(() => {
	for (const wrapper of mounted) wrapper.unmount();
	mounted.clear();
	for (const leftover of document.body.querySelectorAll('[role="dialog"]')) {
		leftover.parentElement?.remove();
	}
	olvidarTodo();
});

async function montar() {
	const wrapper = mount(OpenWithViewer, { attachTo: document.body });
	mounted.add(wrapper);
	await flushPromises();
	return wrapper;
}

const imagen = () => document.body.querySelector('img.max-h-full');
const dialogo = () => document.body.querySelector('[role="dialog"]');

describe('visor abrir con', () => {
	test('con una imagen pendiente al arrancar muestra esa imagen por convertFileSrc', async () => {
		responderInvoke('tomar_imagen_pendiente', '/home/u/foto.png');
		await montar();
		const img = imagen();
		expect(img).not.toBeNull();
		expect(img?.getAttribute('src')).toBe(
			`asset://localhost/${encodeURIComponent('/home/u/foto.png')}`,
		);
		expect(argumentosDe('tomar_imagen_pendiente')).toHaveLength(1);
	});

	test('sin imagen pendiente no hay imagen ni diálogo abierto', async () => {
		responderInvoke('tomar_imagen_pendiente', null);
		await montar();
		expect(imagen()).toBeNull();
		expect(dialogo()).toBeNull();
	});

	test('el evento abrir-imagen muestra la imagen que llega', async () => {
		responderInvoke('tomar_imagen_pendiente', null);
		await montar();
		expect(imagen()).toBeNull();
		await emit('abrir-imagen', '/home/u/otra.png');
		await flushPromises();
		expect(imagen()?.getAttribute('src')).toBe(
			`asset://localhost/${encodeURIComponent('/home/u/otra.png')}`,
		);
	});

	test('una imagen nueva reemplaza a la que se estaba viendo', async () => {
		responderInvoke('tomar_imagen_pendiente', '/home/u/foto.png');
		await montar();
		await emit('abrir-imagen', '/home/u/otra.png');
		await flushPromises();
		expect(imagen()?.getAttribute('src')).toContain(encodeURIComponent('/home/u/otra.png'));
	});

	test('si la imagen no carga se reemplaza por el error con el nombre del archivo', async () => {
		responderInvoke('tomar_imagen_pendiente', '/home/u/rota.png');
		await montar();
		imagen()?.dispatchEvent(new Event('error'));
		await flushPromises();
		expect(imagen()).toBeNull();
		expect(document.body.textContent).toContain('components.openWith.loadError');
		expect(document.body.textContent).toContain('rota.png');
	});

	test('el botón de error abre la imagen con el sistema', async () => {
		responderInvoke('tomar_imagen_pendiente', '/home/u/rota.png');
		await montar();
		imagen()?.dispatchEvent(new Event('error'));
		await flushPromises();
		const boton = [...document.body.querySelectorAll('button')].find((b) =>
			b.textContent?.includes('components.openWith.openWithSystem'),
		);
		expect(boton).toBeDefined();
		boton?.click();
		await flushPromises();
		expect(abiertos).toEqual(['/home/u/rota.png']);
	});

	test('una imagen nueva después de un error vuelve a mostrar la imagen', async () => {
		responderInvoke('tomar_imagen_pendiente', '/home/u/rota.png');
		await montar();
		imagen()?.dispatchEvent(new Event('error'));
		await flushPromises();
		await emit('abrir-imagen', '/home/u/buena.png');
		await flushPromises();
		expect(imagen()?.getAttribute('src')).toContain(encodeURIComponent('/home/u/buena.png'));
	});
});
