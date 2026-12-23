<script setup lang="ts">
/**
 * El mini-mapa de la ubicación de una foto, dentro del panel de información del
 * visor (vasak-gallery#98).
 *
 * **Sólo se monta cuando el visor decide mostrarlo**: la preferencia del sistema
 * `gallery.embed_map` está encendida y la foto tiene coordenadas. Recién ahí
 * Leaflet pide teselas a OpenStreetMap —la única salida a la red con la
 * ubicación—, así que armar este componente *es* salir a la red: el visor nunca
 * lo monta por su cuenta al abrirse (privacidad, follow-up de #86).
 *
 * Reusa el patrón de `MapView.vue`: `circleMarker` (un SVG que Leaflet dibuja en
 * tiempo de ejecución, no un icono propio en el fuente), las teselas y la
 * atribución de `@/tools/osm`, y el color del pin desde el esquema del sistema
 * por CSS. La rueda del ratón no hace zoom: el mapa vive en un panel que se
 * desplaza, y robarle la rueda dejaría a la persona sin poder seguir bajando.
 */
import { useI18n } from '@vasakgroup/tauri-plugin-i18n';
import L from 'leaflet';
import 'leaflet/dist/leaflet.css';
import { onBeforeUnmount, onMounted, ref, shallowRef } from 'vue';
import { OSM_ATTRIBUTION, OSM_TILE_URL } from '@/tools/osm';

const props = defineProps<{ lat: number; lon: number }>();

const { t } = useI18n();

/** El contenedor del mapa y la instancia de Leaflet (fuera del sistema reactivo). */
const mapEl = ref<HTMLElement | null>(null);
const map = shallowRef<L.Map | null>(null);

onMounted(() => {
	if (!mapEl.value) return;
	const instance = L.map(mapEl.value, {
		// Un mapa de un solo punto: estático a propósito. No se recorre ni se
		// acerca —ni con la rueda, ni arrastrando, ni con doble clic, el pellizco
		// o la caja de zoom—; el enlace «ver en el mapa» abre OSM entero aparte.
		scrollWheelZoom: false,
		dragging: false,
		zoomControl: false,
		doubleClickZoom: false,
		touchZoom: false,
		boxZoom: false,
		keyboard: false,
	}).setView([props.lat, props.lon], 14);
	L.tileLayer(OSM_TILE_URL, { attribution: OSM_ATTRIBUTION, maxZoom: 19 }).addTo(instance);
	// `circleMarker`: el acento del esquema por CSS (ver `<style>`), nunca un
	// icono propio. Mismo criterio que la vista de mapa.
	L.circleMarker([props.lat, props.lon], { radius: 7, weight: 2, className: 'gps-pin' }).addTo(
		instance
	);
	map.value = instance;
});

onBeforeUnmount(() => {
	map.value?.remove();
	map.value = null;
});
</script>

<template>
	<div
		ref="mapEl"
		class="relative isolate h-40 w-full overflow-hidden rounded-corner-m border border-ui-line"
		role="group"
		:aria-label="t('components.lightbox.info.mapLabel')"
		data-location-mini-map
	></div>
</template>

<style scoped>
/*
 * Como en `MapView.vue`: Leaflet trae su propio CSS y acá sólo se lo acerca al
 * esquema de VasakOS. Todo por variables, nunca colores ni radios literales
 * (decisión 8).
 */
:deep(.gps-pin) {
	fill: var(--color-primary);
	stroke: var(--color-primary);
	fill-opacity: 0.85;
}

:deep(.leaflet-container) {
	background: var(--color-ui-surface);
	font-family: inherit;
}

:deep(.leaflet-control-attribution) {
	border-radius: var(--radius-corner-s);
	background: var(--color-ui-surface);
	color: var(--color-tx-main);
	border: 1px solid var(--color-ui-line);
}

:deep(.leaflet-control-attribution a) {
	color: var(--color-primary);
}
</style>
