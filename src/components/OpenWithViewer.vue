<script setup lang="ts">
/**
 * Visor "abrir con": muestra UNA imagen por su ruta de disco, sin pasar por el
 * índice ni por `MediaItem`. Es independiente del `Lightbox`, que trabaja sobre
 * ítems indexados.
 *
 * La ruta llega de dos maneras: al montar, si la galería se abrió en frío con
 * una imagen (`tomar_imagen_pendiente`, que la consume), y por el evento
 * `abrir-imagen` cuando la galería ya abierta recibe otra.
 *
 * Es un diálogo de la librería (foco, Tab, Escape y restaurar foco). Si la
 * imagen no carga se muestra un vacío con el nombre y la salida al sistema,
 * nunca el `<img>` roto (decisión 2).
 */
import { convertFileSrc, invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import { openPath } from '@tauri-apps/plugin-opener';
import { useI18n } from '@vasakgroup/tauri-plugin-i18n';
import { ActionButton, Dialog, DialogContent, EmptyState } from '@vasakgroup/vue-libvasak';
import { computed, onMounted, onUnmounted, ref } from 'vue';

const { t } = useI18n();

const ruta = ref<string | null>(null);
const loadFailed = ref(false);
let unlisten: UnlistenFn | null = null;
let disposed = false;

const isOpen = computed(() => ruta.value !== null);
const src = computed(() => (ruta.value ? convertFileSrc(ruta.value) : ''));
const fileName = computed(() => {
	if (!ruta.value) return '';
	const parts = ruta.value.split(/[\\/]/);
	return parts[parts.length - 1] || ruta.value;
});
const dialogLabel = computed(() => t('components.openWith.label').replace('{0}', fileName.value));

/**
 * Muestra una imagen por su ruta y limpia el error de carga en CADA apertura.
 * No se usa un `watch` sobre `ruta`: reabrir la misma ruta —la misma imagen, o
 * una que se arregló en disco— no lo dispararía y el error viejo quedaría pegado.
 */
function abrir(p: string) {
	loadFailed.value = false;
	ruta.value = p;
}

function close() {
	ruta.value = null;
}

async function openWithSystem() {
	if (!ruta.value) return;
	try {
		await openPath(ruta.value);
	} catch (err) {
		console.error('Failed to open with system app:', err);
	}
}

onMounted(async () => {
	// El oyente se registra ANTES de drenar la imagen pendiente: si un evento
	// `abrir-imagen` llegara entre el drenaje y el `listen`, se perdería.
	try {
		const un = await listen<string>('abrir-imagen', (e) => {
			abrir(e.payload);
		});
		if (disposed) un();
		else unlisten = un;
	} catch {
		// Sin canal de eventos no hay "abrir con" en vivo.
	}
	// Recién después se toma la imagen del arranque en frío, y sólo si un evento
	// no mostró ya una: no se pisa una apertura más nueva con la pendiente vieja.
	try {
		const inicial = await invoke<string | null>('tomar_imagen_pendiente');
		if (inicial && ruta.value === null) abrir(inicial);
	} catch {
		// Sin imagen pendiente: queda la galería normal.
	}
});

onUnmounted(() => {
	disposed = true;
	unlisten?.();
	unlisten = null;
});
</script>

<template>
  <Dialog :open="isOpen" @update:open="(v: boolean) => { if (!v) close(); }">
    <DialogContent size="full" :ariaLabel="dialogLabel" class="bg-ui-bg">
      <div class="relative flex h-full w-full items-center justify-center">
        <ActionButton
          class="absolute right-4 top-4 z-10"
          variant="overlay"
          custom-class="shadow-surface-s"
          icon="window-close"
          label=""
          :icon-alt="t('components.openWith.close')"
          @click="close"
        />

        <div v-if="loadFailed" class="flex min-w-0 max-w-sm flex-col items-center rounded-corner-l border border-ui-line bg-ui-float shadow-surface-l">
          <EmptyState
            size="sm"
            icon="image-x-generic"
            :title="t('components.openWith.loadError')"
            :note="t('components.openWith.loadErrorNote')"
          >
            <p class="max-w-full break-all font-mono text-xs text-tx-muted">{{ fileName }}</p>
            <ActionButton :label="t('components.openWith.openWithSystem')" @click="openWithSystem" />
          </EmptyState>
        </div>
        <img
          v-else-if="ruta"
          :src="src"
          :alt="fileName"
          class="max-h-full max-w-full min-w-0 object-contain"
          @error="loadFailed = true"
        />
      </div>
    </DialogContent>
  </Dialog>
</template>
