/**
 * La galería indexa medios bajo directorios ocultos (el escáner no filtra
 * componentes que empiezan con `.`), p. ej. `~/Pictures/.private/a.jpg`.
 *
 * En Unix, `tauri-plugin-opener` resuelve `requireLiteralLeadingDot` en `true`
 * por omisión, y con eso el glob `**` del alcance NO matchea componentes
 * ocultos: abrir el video, «abrir con el sistema» o la carpeta contenedora
 * fallaría para esas rutas. Los mocks de JS siempre resuelven, así que lo que
 * se fija acá es la perilla de configuración que gobierna ese comportamiento.
 */

import { describe, expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';

const leerJson = (relativa: string) =>
	JSON.parse(readFileSync(resolve(import.meta.dir, '..', relativa), 'utf8'));

describe('abrir medios bajo directorios ocultos con el opener', () => {
	test('el opener no exige punto literal, así `**` alcanza rutas como ~/Pictures/.private/a.jpg', () => {
		const conf = leerJson('src-tauri/tauri.conf.json');
		expect(conf.plugins?.opener?.requireLiteralLeadingDot).toBe(false);
	});

	test('el permiso de abrir rutas sigue con el alcance `**`', () => {
		const capacidad = leerJson('src-tauri/capabilities/default.json');
		const permiso = capacidad.permissions.find(
			(p: unknown) =>
				typeof p === 'object' &&
				p !== null &&
				(p as { identifier?: string }).identifier === 'opener:allow-open-path',
		);
		expect(permiso).toBeDefined();
		expect(permiso.allow).toContainEqual({ path: '**' });
	});
});
