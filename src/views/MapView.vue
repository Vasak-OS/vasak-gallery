<script setup lang="ts">
import { invoke } from '@tauri-apps/api/core';
import { useI18n } from '@vasakgroup/tauri-plugin-i18n';
import {
	ActionButton,
	AlertMessage,
	EmptyState,
	LoadingState,
	PageHeader,
} from '@vasakgroup/vue-libvasak';
import L from 'leaflet';
import 'leaflet/dist/leaflet.css';
import { onBeforeUnmount, onMounted, ref, shallowRef } from 'vue';
import { useRouter } from 'vue-router';
import Lightbox from '@/components/Lightbox.vue';
import type { LightboxState, MediaItem } from '@/types/gallery';

/** Una foto geolocalizada: el ítem de siempre más sus coordenadas. */
type GeoItem = MediaItem & { lat: number; lon: number };

const { t } = useI18n();
const router = useRouter();

// Las fotos con ubicación llegan ya resueltas del backend: la lectura del GPS
// del EXIF y su conversión a grados decimales viven en Rust. Acá sólo se
// dibujan en el mapa y, al clickear un pin, se abre la foto en el visor.
const points = ref<GeoItem[]>([]);
const isLoading = ref(true);
const error = ref('');

/** El contenedor del mapa y la instancia de Leaflet (fuera del sistema reactivo). */
const mapEl = ref<HTMLElement | null>(null);
const map = shallowRef<L.Map | null>(null);

/** El visor, con su propio estado: esta vista es su propia ruta. */
const lightbox = ref<LightboxState>({ isOpen: false, currentItem: null, items: [] });

// OpenStreetMap: datos de mapa abiertos, sin servicio propietario ni telemetría
// (decisión 2 de privacidad). La plantilla de teselas va como literal de
// plantilla a propósito: la guardia de diseño (tests/design-guard.test.ts)
// prohíbe un literal entre comillas que termine en «.png» —caza los iconos
// propios del repositorio—, y el origen de los datos de un mapa no es un icono.
const OSM_TILE_URL = `https://tile.openstreetmap.org/{z}/{x}/{y}.png`;
// La atribución lleva el enlace a la licencia, como pide la política de uso de
// OpenStreetMap. Leaflet la dibuja como HTML; acá el texto es fijo y de este
// archivo, no entra nada de la persona.
const OSM_ATTRIBUTION =
	'© <a href="https://www.openstreetmap.org/copyright" target="_blank" rel="noreferrer">OpenStreetMap</a>';

function openAt(item: GeoItem) {
	lightbox.value = { isOpen: true, currentItem: item, items: points.value };
}

/** Mantiene el visor en sync si se edita el puntaje o las etiquetas desde ahí. */
function onMetadataUpdated(updated: MediaItem) {
	// Se funde la metadata en el objeto de origen del pin, en su lugar: el cierre
	// del marcador capturó ese mismo objeto al dibujarse, así que al reabrir el
	// pin ve la edición. Reemplazarlo por una copia dejaría ese cierre con el
	// objeto viejo, y el próximo guardado pisaría el tag recién puesto. Se
	// conservan lat/lon, que `updated` no trae.
	const source = points.value.find((item) => item.id === updated.id);
	if (source) Object.assign(source, updated);
	lightbox.value.items = points.value;
	if (lightbox.value.currentItem?.id === updated.id) {
		lightbox.value.currentItem = { ...lightbox.value.currentItem, ...updated };
	}
}

function drawMarkers() {
	const instance = map.value;
	if (!instance) return;
	for (const point of points.value) {
		// `circleMarker` dibuja un círculo vectorial que Leaflet pinta con su
		// propio SVG en tiempo de ejecución: no mete un icono propio en el
		// fuente. El color sale del esquema del sistema por CSS (ver `<style>`),
		// no de un literal.
		const marker = L.circleMarker([point.lat, point.lon], {
			radius: 7,
			weight: 2,
			className: 'gps-pin',
		});
		marker.on('click', () => openAt(point));
		// El nombre del archivo es entrada no confiable (un nombre puede traer
		// HTML), y Leaflet dibuja el tooltip como HTML. Se pasa un nodo de texto,
		// que nunca interpreta el contenido como marcado.
		const label = document.createElement('span');
		label.textContent = point.original_path.split('/').pop() ?? '';
		marker.bindTooltip(label);
		marker.addTo(instance);
	}
	if (points.value.length > 0) {
		const bounds = L.latLngBounds(points.value.map((p) => [p.lat, p.lon] as [number, number]));
		instance.fitBounds(bounds, { padding: [40, 40], maxZoom: 15 });
	}
}

onMounted(async () => {
	try {
		points.value = await invoke<GeoItem[]>('geolocated_media');
	} catch (e) {
		error.value = t('views.map.loadError').replace('{0}', () => String(e));
		isLoading.value = false;
		return;
	}
	isLoading.value = false;

	// El contenedor ya está en el DOM (sólo se tapa con las capas de estado), así
	// que Leaflet puede medirlo. Sin fotos geolocalizadas igual se arma el mapa
	// —queda el mundo de fondo bajo el estado vacío—, nunca roto.
	if (!mapEl.value) return;
	const instance = L.map(mapEl.value, { worldCopyJump: true }).setView([0, 0], 2);
	L.tileLayer(OSM_TILE_URL, { attribution: OSM_ATTRIBUTION, maxZoom: 19 }).addTo(instance);
	map.value = instance;
	drawMarkers();
});

onBeforeUnmount(() => {
	map.value?.remove();
	map.value = null;
});
</script>

<template>
  <div class="flex h-full w-full flex-col overflow-hidden">
    <PageHeader
      class="shrink-0 px-4 py-3"
      size="lg"
      :eyebrow="t('views.map.section')"
      :title="t('views.map.title')">
      <template #actions>
        <ActionButton
          variant="secondary"
          icon="go-previous"
          :label="t('views.map.back')"
          @click="router.push({ name: 'gallery' })"
        />
      </template>
    </PageHeader>

    <main class="relative min-h-0 flex-1">
      <!--
        El lienzo del mapa, siempre montado para que Leaflet pueda medirlo.
        `isolate` le crea su propio contexto de apilado: Leaflet pone su capa de
        mapa en z-index 400 y los controles en 1000, y sin esto esos números
        pisan tanto el overlay de estado vacío (hermano, sin z-index) como el
        visor, que se teletransporta a un wrapper z-50. Aislado, esas capas
        quedan contenidas por debajo.
      -->
      <div ref="mapEl" class="relative isolate h-full w-full" data-map-canvas></div>

      <!-- Las capas de estado van encima del lienzo, no en su lugar. -->
      <LoadingState
        v-if="isLoading"
        class="absolute inset-0 bg-ui-bg"
        :label="t('views.map.loading')"
      />

      <div
        v-else-if="error"
        class="absolute inset-0 flex flex-col items-center justify-center gap-4 bg-ui-bg p-8"
      >
        <AlertMessage tone="error" icon="dialog-error">{{ error }}</AlertMessage>
        <ActionButton variant="secondary" :label="t('views.map.back')" @click="router.push({ name: 'gallery' })" />
      </div>

      <EmptyState
        v-else-if="points.length === 0"
        class="absolute inset-0 bg-ui-bg"
        :title="t('views.map.empty')"
        icon="mark-location"
      />
    </main>

    <Lightbox
      :is-open="lightbox.isOpen"
      :current-item="lightbox.currentItem"
      :items="lightbox.items"
      @close="lightbox.isOpen = false"
      @navigate="lightbox.currentItem = $event"
      @metadata-updated="onMetadataUpdated"
    />
  </div>
</template>

<style scoped>
/*
 * Leaflet trae su propio CSS (tiles, controles, atribución). Acá sólo se lo
 * acerca al esquema de VasakOS: el pin toma el acento del sistema y los
 * controles, las superficies y el radio del esquema. Todo por variables, nunca
 * colores ni radios literales (decisión 8).
 */
:deep(.gps-pin) {
	fill: var(--color-primary);
	stroke: var(--color-primary);
	fill-opacity: 0.85;
	cursor: pointer;
}

:deep(.leaflet-container) {
	background: var(--color-ui-surface);
	font-family: inherit;
}

:deep(.leaflet-bar),
:deep(.leaflet-control-attribution),
:deep(.leaflet-popup-content-wrapper),
:deep(.leaflet-tooltip) {
	border-radius: var(--radius-corner-s);
	background: var(--color-ui-surface);
	color: var(--color-tx-main);
	border: 1px solid var(--color-ui-line);
}

:deep(.leaflet-bar a) {
	background: var(--color-ui-surface);
	color: var(--color-tx-main);
	border-bottom-color: var(--color-ui-line);
}

:deep(.leaflet-bar a:hover) {
	background: var(--color-ui-hover);
}

:deep(.leaflet-control-attribution a) {
	color: var(--color-primary);
}
</style>
