/**
 * El doble de Leaflet, uno solo para toda la suite.
 *
 * Leaflet necesita medir un contenedor real y pintar SVG; en happy-dom no hay
 * layout, así que se lo reemplaza por un doble que sólo anota lo que el código
 * le pide. `mock.module` es global y persistente en todo el proceso de Bun: si
 * cada archivo registrara el suyo, el que corriera último pisaría al resto y el
 * resultado dependería del orden en que Bun descubre los archivos. Por eso se
 * registra una sola vez, en `preparar.ts`, y las pruebas sólo leen `llamadas`.
 */

type LatLng = [number, number];

/** Lo que el código le hizo al doble de Leaflet, para que las pruebas lo miren. */
export const llamadas = {
	mapasCreados: 0,
	mapasQuitados: 0,
	centros: [] as LatLng[],
	zooms: [] as number[],
	teselas: [] as string[],
	pines: [] as { latlng: LatLng; opciones: { radius?: number } | undefined }[],
	/** Lo que se enganchó al click de cada pin, en el orden en que se dibujaron. */
	clicks: [] as (() => void)[],
	tooltips: [] as unknown[],
	encuadres: 0,
};

/** Deja `llamadas` en cero; se llama en el `beforeEach` de cada archivo. */
export function reiniciarLeaflet(): void {
	llamadas.mapasCreados = 0;
	llamadas.mapasQuitados = 0;
	llamadas.centros.length = 0;
	llamadas.zooms.length = 0;
	llamadas.teselas.length = 0;
	llamadas.pines.length = 0;
	llamadas.clicks.length = 0;
	llamadas.tooltips.length = 0;
	llamadas.encuadres = 0;
}

const mapaFalso = {
	setView(centro: LatLng, zoom: number) {
		llamadas.centros.push(centro);
		llamadas.zooms.push(zoom);
		return this;
	},
	fitBounds() {
		llamadas.encuadres++;
		return this;
	},
	remove() {
		llamadas.mapasQuitados++;
	},
};

export const fabricaLeaflet = () => ({
	default: {
		map: () => {
			llamadas.mapasCreados++;
			return mapaFalso;
		},
		tileLayer: (url: string) => {
			llamadas.teselas.push(url);
			return { addTo: () => ({}) };
		},
		circleMarker: (latlng: LatLng, opciones?: { radius?: number }) => {
			llamadas.pines.push({ latlng, opciones });
			const marcador = {
				on: (evento: string, manejador: () => void) => {
					if (evento === 'click') llamadas.clicks.push(manejador);
					return marcador;
				},
				bindTooltip: (contenido: unknown) => {
					llamadas.tooltips.push(contenido);
					return marcador;
				},
				addTo: () => marcador,
			};
			return marcador;
		},
		latLngBounds: () => ({}),
	},
});
