<script setup lang="ts">
import { convertFileSrc, invoke } from '@tauri-apps/api/core';
import { useI18n } from '@vasakgroup/tauri-plugin-i18n';
import {
	ActionButton,
	AlertMessage,
	Dialog,
	DialogContent,
	DialogDescription,
	DialogFooter,
	DialogHeader,
	DialogTitle,
	EmptyState,
	LoadingState,
	PageHeader,
} from '@vasakgroup/vue-libvasak';
import { onMounted, ref } from 'vue';
import { useRouter } from 'vue-router';
import { useNotification } from '@/composables/useNotification';
import type { MediaItem } from '@/types/gallery';

const { t, locale } = useI18n();
const { notify } = useNotification();
const router = useRouter();

// Los grupos de candidatos a duplicado llegan ya armados del backend: cada uno
// es una lista de dos o más fotos con hash perceptual parecido. Acá sólo se
// muestran, se pide confirmación y se manda a la papelera; la detección y el
// agrupamiento viven en Rust.
const groups = ref<MediaItem[][]>([]);
const isLoading = ref(true);
const error = ref('');

/** La foto que espera confirmación para ir a la papelera; `null` si no hay. */
const pendingDelete = ref<MediaItem | null>(null);
const isDeleting = ref(false);

// Cada carga lleva un número; sólo la última manda. Sin esto, si se recarga
// mientras una carga anterior sigue en vuelo, el resultado o el error tardío de
// la vieja pisarían a los de la nueva.
let latestRequest = 0;

async function load() {
	const request = ++latestRequest;
	isLoading.value = true;
	error.value = '';
	try {
		const result = await invoke<MediaItem[][]>('find_duplicate_groups');
		if (request === latestRequest) groups.value = result;
	} catch (e) {
		// El callback de `replace` inserta el texto literal: un nombre o un error
		// con `$&`, `$1`, etc. no se interpreta como patrón de reemplazo.
		if (request === latestRequest) {
			error.value = t('views.duplicates.loadError').replace('{0}', () => String(e));
		}
	} finally {
		if (request === latestRequest) isLoading.value = false;
	}
}

/** El nombre del archivo, el último tramo de la ruta. */
function fileName(item: MediaItem): string {
	return item.original_path.split('/').pop() ?? item.original_path;
}

function formattedDate(item: MediaItem): string {
	return new Date(item.created_at).toLocaleDateString(locale.value, {
		year: 'numeric',
		month: 'short',
		day: 'numeric',
	});
}

function askDelete(item: MediaItem) {
	pendingDelete.value = item;
}

function cancelDelete() {
	if (isDeleting.value) return;
	pendingDelete.value = null;
}

async function confirmDelete() {
	const item = pendingDelete.value;
	if (!item) return;
	isDeleting.value = true;
	try {
		await invoke('delete_to_trash', { path: item.original_path });
		notify(t('views.duplicates.deleted'));
		pendingDelete.value = null;
		// Se vuelven a pedir los grupos al backend en vez de sacar la foto de la
		// lista a mano: los grupos son transitivos (A–B y B–C juntan A–C), así
		// que borrar el del medio puede deshacer el grupo entero, y eso sólo lo
		// sabe el backend. Recalcular evita dejar en pantalla un «grupo» que ya
		// no lo es.
		await load();
	} catch (e) {
		notify(
			t('views.duplicates.deleteError').replace('{0}', () => String(e)),
			'error'
		);
	} finally {
		isDeleting.value = false;
	}
}

onMounted(load);
</script>

<template>
  <div class="flex h-full w-full flex-col overflow-hidden">
    <PageHeader
      class="shrink-0 px-4 py-3"
      size="lg"
      :eyebrow="t('views.duplicates.section')"
      :title="t('views.duplicates.title')">
      <template #actions>
        <ActionButton
          variant="secondary"
          icon="go-previous"
          :label="t('views.duplicates.back')"
          @click="router.push({ name: 'gallery' })"
        />
        <ActionButton
          variant="secondary"
          icon="view-refresh"
          :label="t('views.duplicates.reload')"
          @click="load"
        />
      </template>
    </PageHeader>

    <main class="min-h-0 flex-1 overflow-y-auto px-4 pb-6">
      <LoadingState v-if="isLoading" :label="t('views.duplicates.loading')" />

      <div v-else-if="error" class="flex min-h-64 flex-col items-center justify-center gap-4 p-8">
        <AlertMessage tone="error" icon="dialog-error">{{ error }}</AlertMessage>
        <ActionButton variant="secondary" :label="t('common.retry')" @click="load" />
      </div>

      <EmptyState
        v-else-if="groups.length === 0"
        :title="t('views.duplicates.empty')"
        icon="edit-copy"
      />

      <template v-else>
        <p class="py-3 text-body-s text-tx-muted">
          {{ t('views.duplicates.summary').replace('{0}', String(groups.length)) }}
        </p>
        <section
          v-for="(group, index) in groups"
          :key="group[0]?.id ?? index"
          class="mb-4 rounded-corner-m border border-ui-line bg-ui-surface/60 p-3 shadow-surface-s"
        >
          <h2 class="mb-2 px-1 text-label-m text-tx-muted">
            {{ t('views.duplicates.groupCount').replace('{0}', String(group.length)) }}
          </h2>
          <ul class="flex flex-wrap gap-3">
            <li
              v-for="item in group"
              :key="item.id"
              class="flex w-40 flex-col gap-2"
            >
              <div class="relative aspect-square overflow-hidden rounded-corner-m border border-ui-line bg-ui-surface">
                <img
                  :src="convertFileSrc(item.thumbnail_path)"
                  :alt="fileName(item)"
                  class="h-full w-full object-cover"
                  loading="lazy"
                  decoding="async"
                />
              </div>
              <div class="min-w-0">
                <p class="truncate text-sm font-medium text-tx-main" :title="item.original_path">
                  {{ fileName(item) }}
                </p>
                <p class="text-xs text-tx-muted">{{ formattedDate(item) }}</p>
              </div>
              <ActionButton
                variant="danger"
                icon="user-trash"
                size="sm"
                :label="t('views.duplicates.delete')"
                @click="askDelete(item)"
              />
            </li>
          </ul>
        </section>
      </template>
    </main>

    <!-- Confirmación antes de mandar a la papelera: el borrado nunca es directo
         ni sin preguntar. -->
    <Dialog :open="pendingDelete !== null" @update:open="cancelDelete">
      <DialogContent size="sm" :ariaLabel="t('views.duplicates.confirmTitle')">
        <DialogHeader>
          <DialogTitle>{{ t('views.duplicates.confirmTitle') }}</DialogTitle>
          <DialogDescription>
            {{ t('views.duplicates.confirmBody').replace('{0}', () => (pendingDelete ? fileName(pendingDelete) : '')) }}
          </DialogDescription>
        </DialogHeader>
        <DialogFooter>
          <ActionButton
            variant="secondary"
            :label="t('views.duplicates.cancel')"
            :disabled="isDeleting"
            @click="cancelDelete"
          />
          <ActionButton
            variant="danger"
            icon="user-trash"
            :label="t('views.duplicates.delete')"
            :loading="isDeleting"
            :disabled="isDeleting"
            @click="confirmDelete"
          />
        </DialogFooter>
      </DialogContent>
    </Dialog>
  </div>
</template>
