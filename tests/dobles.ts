/**
 * Los dobles de lo que sólo existe adentro de la ventana de Tauri.
 *
 * Sin ellos, importar el layout falla en la primera línea: el marco pide
 * iconos, escucha el cambio de tema y lee la configuración del escritorio.
 */

export const laVentanaRecibio: string[] = [];

export function getCurrentWindow() {
	return {
		minimize: async () => void laVentanaRecibio.push('minimize'),
		toggleMaximize: async () => void laVentanaRecibio.push('toggleMaximize'),
		close: async () => void laVentanaRecibio.push('close'),
	};
}

/**
 * El `t()` devuelve la clave: una prueba que mire el texto mira la clave.
 *
 * Salvo las que se registren con `ponerTraduccion`, que es para lo que se
 * arma con `.replace('{0}', …)`: ahí lo que hay que comprobar es que el dato
 * llegue al texto, y con la clave cruda no hay dónde meterlo.
 */
const traducciones = new Map<string, string>();

export function ponerTraduccion(clave: string, texto: string) {
	traducciones.set(clave, texto);
}

export function useI18n() {
	return {
		t: (clave: string) => traducciones.get(clave) ?? clave,
		locale: { value: 'es' },
	};
}

/** Lo que el marco lee para saber de qué lado va la barra. */
let configuracion: Record<string, unknown> = {};

export function ponerLaConfiguracion(nueva: Record<string, unknown>) {
	configuracion = nueva;
}

export async function readConfig() {
	return configuracion;
}

/** Cuántas veces se pidió recargar la configuración al almacén. */
export const cargasDeConfiguracion = { cuenta: 0 };

export function useConfigStore() {
	return {
		config: configuracion,
		loadConfig: async () => {
			cargasDeConfiguracion.cuenta++;
		},
	};
}

/**
 * La ruta de un archivo local como la sirve el protocolo de Tauri.
 *
 * El prefijo no es el real —lo arma Tauri con el identificador de la ventana—,
 * pero lo que las pruebas miran es que la ruta *pase por acá*: cargarla cruda la
 * bloquea la política de contenido.
 */
export function convertFileSrc(ruta: string) {
	return `asset://localhost/${encodeURIComponent(ruta)}`;
}

/**
 * Lo que responde cada comando del backend.
 *
 * Sin esto `invoke` devolvía `undefined` para todo, y la grilla terminaba
 * siempre en el estado de error: `search_media` devuelve una lista y el
 * componente la recorre. Con el registro, una prueba puede pedir la grilla
 * vacía, la grilla llena o el error, que son justo los tres estados que ahora
 * dibuja la librería.
 */
const respuestas = new Map<string, unknown>();

/** Cada llamada a `invoke`, en orden: el comando y los argumentos que recibió. */
export const invocaciones: { comando: string; args: unknown }[] = [];

/** Los argumentos de cada llamada a un comando, en el orden en que llegaron. */
export function argumentosDe(comando: string): unknown[] {
	return invocaciones.filter((i) => i.comando === comando).map((i) => i.args);
}

export function responderInvoke(comando: string, valor: unknown) {
	respuestas.set(comando, valor);
}

/**
 * Un comando cuya respuesta se resuelve a demanda, no al llamarlo.
 *
 * Cada llamada queda pendiente hasta que la prueba la resuelve o la rechaza
 * (por posición, en el orden en que se llamó): es lo que permite armar
 * «llegó la respuesta de A cuando ya se había navegado a B» sin dormir.
 */
export function diferirInvoke(comando: string) {
	const pendientes: { resolver: (v: unknown) => void; rechazar: (e: unknown) => void }[] = [];
	respuestas.set(comando, () => {
		return new Promise((resolver, rechazar) => {
			pendientes.push({ resolver, rechazar });
		});
	});
	return {
		/** Cuántas llamadas se hicieron. */
		get llamadas() {
			return pendientes.length;
		},
		resolver(indice: number, valor?: unknown) {
			pendientes[indice]?.resolver(valor);
		},
		rechazar(indice: number, error: unknown = new Error('falló')) {
			pendientes[indice]?.rechazar(error);
		},
	};
}

export async function invoke(comando: string, args?: unknown) {
	invocaciones.push({ comando, args });
	let respuesta = respuestas.get(comando);
	// Una función se llama con los argumentos: así se arma una respuesta que
	// depende de lo pedido o que queda pendiente (`diferirInvoke`).
	if (typeof respuesta === 'function') respuesta = respuesta(args);
	if (respuesta instanceof Error) throw respuesta;
	// Una promesa registrada se devuelve tal cual: registrar una que no se
	// resuelve nunca es cómo una prueba deja la vista parada en «cargando».
	return respuesta;
}

/** Cada dirección o ruta que se pidió abrir con el sistema, en orden. */
export const abiertos: string[] = [];

/** Lo mismo, pero dice por cuál función del plugin opener se pidió. */
export const abiertosConOpener: { via: 'openPath' | 'openUrl'; destino: string }[] = [];

/** `openPath` del plugin opener: anota la ruta y no abre nada. */
export async function openPath(ruta: string) {
	abiertos.push(ruta);
	abiertosConOpener.push({ via: 'openPath', destino: ruta });
}

/** `openUrl` del plugin opener: anota la dirección y no abre nada. */
export async function openUrl(url: string) {
	abiertos.push(url);
	abiertosConOpener.push({ via: 'openUrl', destino: url });
}

export async function writeConfig(_clave: string, _valor: unknown) {}

/** Cada menú contextual que se pidió abrir: las entradas que se ofrecieron. */
export const menusMostrados: { id?: string; type?: string; label?: string }[][] = [];

/** Qué entrada «elige» quien usa el menú la próxima vez; `null` es cerrarlo sin elegir. */
let entradaElegida: string | null = null;

export function elegirEnElMenu(id: string | null) {
	entradaElegida = id;
}

/**
 * El menú del escritorio: anota qué entradas se ofrecieron y devuelve la que la
 * prueba dijo que se elige. Sin elección, es como cerrarlo sin tocar nada.
 */
export function useContextMenu() {
	return {
		showMenu: async () => {},
		show: async (entradas: { id?: string; type?: string; label?: string }[]) => {
			menusMostrados.push(entradas);
			return entradaElegida === null ? null : { id: entradaElegida };
		},
	};
}

/** Los oyentes registrados por evento, para poder dispararlos desde una prueba. */
const listeners = new Map<string, Set<(evento: { payload: unknown }) => unknown>>();

export async function listen(nombre: string, manejador: (evento: { payload: unknown }) => unknown) {
	const suyos = listeners.get(nombre) ?? new Set();
	suyos.add(manejador);
	listeners.set(nombre, suyos);
	return () => {
		suyos.delete(manejador);
	};
}

/** Dispara un evento del backend y espera a que lo atiendan. */
export async function emit(nombre: string, payload: unknown = null) {
	for (const manejador of [...(listeners.get(nombre) ?? [])]) {
		await manejador({ payload });
	}
}

/**
 * Lo que el tema contesta para un nombre, cuando la prueba lo dice.
 *
 * Devolvían una ruta fija, con lo cual el icono se dibujaba pero no se podía
 * comprobar **cuál** era ni si había cambiado: un cambio de tema salía
 * indistinguible de ninguno.
 */
const themeIcons = new Map<string, string>();

/** Pone —o cambia— lo que el tema devuelve para un nombre. */
export function setThemeIcon(nombre: string, fuente: string) {
	themeIcons.set(nombre, fuente);
}

export async function getIconSource(nombre: string) {
	return themeIcons.get(nombre) ?? 'icono.png';
}

export async function getSymbolSource(nombre: string) {
	return themeIcons.get(nombre) ?? 'simbolo.png';
}

export function olvidarTodo() {
	laVentanaRecibio.length = 0;
	abiertos.length = 0;
	abiertosConOpener.length = 0;
	configuracion = {};
	respuestas.clear();
	invocaciones.length = 0;
	traducciones.clear();
	listeners.clear();
	cargasDeConfiguracion.cuenta = 0;
	themeIcons.clear();
	menusMostrados.length = 0;
	entradaElegida = null;
}
