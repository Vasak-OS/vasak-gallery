/**
 * Lo que tiene que estar listo antes de la primera prueba.
 *
 * El DOM, el complemento que compila los `.vue` —Bun los trata como un archivo
 * suelto y lo que se importa sin él es la ruta— y los dobles de Tauri, que los
 * componentes llaman al importarse.
 */

import { GlobalRegistrator } from '@happy-dom/global-registrator';
import { mock } from 'bun:test';
import './complemento-vue';
import {
	convertFileSrc,
	getCurrentWindow,
	getIconSource,
	getSymbolSource,
	invoke,
	listen,
	open,
	openPath,
	readConfig,
	useConfigStore,
	useContextMenu,
	useI18n,
	writeConfig,
} from './dobles';
import { fabricaLeaflet } from './leaflet-doble';

GlobalRegistrator.register();

// El doble **encima** del módulo de verdad, no en su lugar. Reemplazarlo entero
// deja sin exportar lo que no se nombra acá —`SERIALIZE_TO_IPC_FN`, por
// ejemplo— y ahí lo que falla es el import y no la prueba.
const core = await import('@tauri-apps/api/core');
const eventos = await import('@tauri-apps/api/event');
const configuracion = await import('@vasakgroup/plugin-config-manager');
const iconos = await import('@vasakgroup/plugin-vicons');
const consola = await import('@tauri-apps/plugin-shell');
const abridor = await import('@tauri-apps/plugin-opener');
const menu = await import('@vasakgroup/plugin-vsk-contextual-menu');

mock.module('@tauri-apps/api/core', () => ({ ...core, convertFileSrc, invoke }));
mock.module('@tauri-apps/api/event', () => ({ ...eventos, listen }));
mock.module('@tauri-apps/api/window', () => ({ getCurrentWindow }));
mock.module('@vasakgroup/tauri-plugin-i18n', () => ({ useI18n }));
mock.module('@vasakgroup/plugin-vicons', () => ({ ...iconos, getIconSource, getSymbolSource }));
mock.module('@vasakgroup/plugin-config-manager', () => ({
	...configuracion,
	useConfigStore,
	readConfig,
	writeConfig,
}));
mock.module('@tauri-apps/plugin-shell', () => ({ ...consola, open }));
mock.module('@tauri-apps/plugin-opener', () => ({ ...abridor, openPath }));
mock.module('@vasakgroup/plugin-vsk-contextual-menu', () => ({ ...menu, useContextMenu }));
mock.module('leaflet', fabricaLeaflet);
