<script setup lang="ts">
import { useI18n } from '@vasakgroup/tauri-plugin-i18n';
import {
	ActionButton,
	AlertMessage,
	Chip,
	Dialog,
	DialogBody,
	DialogContent,
	DialogFooter,
	DialogHeader,
	DialogTitle,
	EmptyState,
	LoadingState,
	PageHeader,
	TextInput,
} from '@vasakgroup/vue-libvasak';
import { computed, onMounted, ref } from 'vue';
import { useRouter } from 'vue-router';
import Lightbox from '@/components/Lightbox.vue';
import Slideshow from '@/components/Slideshow.vue';
import MediaCard from '@/components/ui/MediaCard.vue';
import { normalizeAlbumName, useAlbums } from '@/composables/useAlbums';
import { useGalleryContextMenu } from '@/composables/useGalleryContextMenu';
import { useNotification } from '@/composables/useNotification';
import { buildSlideshowSequence } from '@/composables/useSlideshow';
import type { Album, LightboxState, MediaItem } from '@/types/gallery';

const { t } = useI18n();
const router = useRouter();
const { notify } = useNotification();
const { listAlbums, createAlbum, renameAlbum, deleteAlbum, albumItems, removeFromAlbum } =
	useAlbums();

// ─── Lista de álbumes ─────────────────────────────────────────────────────────
const albums = ref<Album[]>([]);
const albumsLoading = ref(true);
const albumsError = ref('');
const selectedId = ref<number | null>(null);

const selectedAlbum = computed(() => albums.value.find((a) => a.id === selectedId.value) ?? null);

// Cada carga de álbumes lleva número: una recarga no la pisa un resultado tardío.
let latestAlbumsRequest = 0;

async function loadAlbums() {
	const request = ++latestAlbumsRequest;
	albumsLoading.value = true;
	albumsError.value = '';
	try {
		const result = await listAlbums();
		if (request !== latestAlbumsRequest) return;
		albums.value = result;
		// Si el álbum elegido ya no está (lo borró otra cosa), se deselecciona.
		if (selectedId.value !== null && !result.some((a) => a.id === selectedId.value)) {
			selectedId.value = null;
			items.value = [];
		}
	} catch (e) {
		if (request === latestAlbumsRequest)
			albumsError.value = t('views.albums.loadError').replace('{0}', () => String(e));
	} finally {
		if (request === latestAlbumsRequest) albumsLoading.value = false;
	}
}

onMounted(loadAlbums);

// ─── Ítems del álbum elegido ──────────────────────────────────────────────────
const items = ref<MediaItem[]>([]);
const itemsLoading = ref(false);
const itemsError = ref('');

let latestItemsRequest = 0;

async function selectAlbum(id: number) {
	selectedId.value = id;
	await loadItems();
}

async function loadItems() {
	const id = selectedId.value;
	if (id === null) {
		items.value = [];
		return;
	}
	const request = ++latestItemsRequest;
	itemsLoading.value = true;
	itemsError.value = '';
	try {
		const result = await albumItems(id);
		if (request === latestItemsRequest) items.value = result;
	} catch (e) {
		if (request === latestItemsRequest)
			itemsError.value = t('views.albums.itemsError').replace('{0}', () => String(e));
	} finally {
		if (request === latestItemsRequest) itemsLoading.value = false;
	}
}

/**
 * «Actualizar»: recarga la lista de álbumes y, si sigue habiendo uno elegido,
 * también sus ítems. Reconsultar sólo la lista dejaba el panel con un
 * `itemsError` viejo aunque el backend ya se hubiera recuperado.
 */
async function reloadAll() {
	await loadAlbums();
	if (selectedId.value !== null) await loadItems();
}

// ─── Crear ────────────────────────────────────────────────────────────────────
const createOpen = ref(false);
const createName = ref('');
const creating = ref(false);
const canCreate = computed(() => normalizeAlbumName(createName.value) !== '' && !creating.value);

function openCreate() {
	createName.value = '';
	createOpen.value = true;
}

async function confirmCreate() {
	if (!canCreate.value) return;
	creating.value = true;
	try {
		const album = await createAlbum(createName.value);
		createOpen.value = false;
		await loadAlbums();
		// Recién creado: se abre, aunque todavía esté vacío.
		await selectAlbum(album.id);
	} catch (e) {
		notify(
			t('views.albums.createError').replace('{0}', () => String(e)),
			'error'
		);
	} finally {
		creating.value = false;
	}
}

// ─── Renombrar ────────────────────────────────────────────────────────────────
const renameOpen = ref(false);
const renameName = ref('');
const renaming = ref(false);
const canRename = computed(() => normalizeAlbumName(renameName.value) !== '' && !renaming.value);

function openRename() {
	if (!selectedAlbum.value) return;
	renameName.value = selectedAlbum.value.name;
	renameOpen.value = true;
}

async function confirmRename() {
	const album = selectedAlbum.value;
	if (!album || !canRename.value) return;
	renaming.value = true;
	try {
		await renameAlbum(album.id, renameName.value);
		renameOpen.value = false;
		await loadAlbums();
	} catch (e) {
		notify(
			t('views.albums.renameError').replace('{0}', () => String(e)),
			'error'
		);
	} finally {
		renaming.value = false;
	}
}

// ─── Borrar ───────────────────────────────────────────────────────────────────
const deleteOpen = ref(false);
const deleting = ref(false);

function openDelete() {
	if (selectedAlbum.value) deleteOpen.value = true;
}

async function confirmDelete() {
	const album = selectedAlbum.value;
	if (!album || deleting.value) return;
	deleting.value = true;
	try {
		await deleteAlbum(album.id);
		deleteOpen.value = false;
		selectedId.value = null;
		items.value = [];
		await loadAlbums();
	} catch (e) {
		notify(
			t('views.albums.deleteError').replace('{0}', () => String(e)),
			'error'
		);
	} finally {
		deleting.value = false;
	}
}

// ─── Quitar un ítem del álbum ─────────────────────────────────────────────────
async function removeItem(item: MediaItem) {
	const id = selectedId.value;
	if (id === null) return;
	try {
		await removeFromAlbum(id, [item.id]);
		notify(t('views.albums.removed'));
		await loadItems();
		await loadAlbums();
	} catch (e) {
		notify(
			t('views.albums.removeError').replace('{0}', () => String(e)),
			'error'
		);
	}
}

// ─── Visor ────────────────────────────────────────────────────────────────────
const lightbox = ref<LightboxState>({ isOpen: false, currentItem: null, items: [] });

function openLightbox(item: MediaItem) {
	lightbox.value = { isOpen: true, currentItem: item, items: items.value };
}

// ─── Presentación (slideshow) ─────────────────────────────────────────────────
// La secuencia es el álbum abierto (sólo imágenes). Si no tiene ninguna, avisa.
const slideshow = ref<{ isOpen: boolean; items: MediaItem[] }>({ isOpen: false, items: [] });

function startSlideshow() {
	// Mientras el álbum elegido todavía carga (o falló), `items` puede ser el del
	// álbum anterior: no se arranca con esa secuencia vieja.
	if (itemsLoading.value || itemsError.value) return;
	const sequence = buildSlideshowSequence(items.value);
	if (sequence.length === 0) {
		notify(t('views.albums.slideshow.empty'), 'warning');
		return;
	}
	slideshow.value = { isOpen: true, items: sequence };
}

/**
 * Refleja en la grilla del álbum y en el visor el puntaje, las etiquetas o la
 * fecha que se acaban de guardar desde el visor. Sin esto, el visor seguiría
 * mostrando los datos viejos de sus props al navegar y volver, y un segundo
 * guardado pisaría al primero (el backend reemplaza la lista de etiquetas con la
 * que recibe). Se actualiza por `id`: el ítem en `items`, la copia en
 * `lightbox.items` y, si es el abierto, `lightbox.currentItem`.
 */
function applyItemUpdate(updated: MediaItem) {
	items.value = items.value.map((item) =>
		item.id === updated.id ? { ...item, ...updated } : item
	);
	lightbox.value.items = lightbox.value.items.map((item) =>
		item.id === updated.id ? { ...item, ...updated } : item
	);
	if (lightbox.value.currentItem?.id === updated.id) {
		lightbox.value.currentItem = { ...lightbox.value.currentItem, ...updated };
	}
}

// ─── Menú contextual ──────────────────────────────────────────────────────────
const { showMenu } = useGalleryContextMenu({
	open: openLightbox,
	removeFromAlbum: removeItem,
});

function findContextItem(event: MouseEvent): MediaItem | null {
	const target = event.target as HTMLElement | null;
	const id = target?.closest('[data-media-id]')?.getAttribute('data-media-id');
	if (!id) return null;
	return items.value.find((item) => String(item.id) === id) ?? null;
}

function handleContextMenu(event: MouseEvent) {
	const item = findContextItem(event);
	if (item) void showMenu(event, item);
}
</script>

<template>
  <div class="@container/window flex h-full w-full flex-col overflow-hidden">
    <PageHeader
      class="shrink-0 px-4 py-3"
      size="lg"
      :eyebrow="t('views.albums.section')"
      :title="t('views.albums.title')">
      <template #actions>
        <ActionButton
          variant="secondary"
          icon="go-previous"
          :label="t('views.albums.back')"
          @click="router.push({ name: 'gallery' })"
        />
        <ActionButton
          variant="primary"
          icon="folder-new"
          :label="t('views.albums.new')"
          @click="openCreate"
        />
        <ActionButton
          variant="secondary"
          icon="view-refresh"
          :label="t('views.albums.reload')"
          :disabled="albumsLoading"
          @click="reloadAll"
        />
      </template>
    </PageHeader>

    <div class="flex min-h-0 flex-1">
      <!-- Barra lateral: la lista de álbumes con su conteo. -->
      <aside class="flex w-56 shrink-0 flex-col overflow-y-auto border-r border-ui-line p-2">
        <LoadingState v-if="albumsLoading" :label="t('views.albums.loading')" />
        <AlertMessage v-else-if="albumsError" tone="error" icon="dialog-error">{{ albumsError }}</AlertMessage>
        <EmptyState
          v-else-if="albums.length === 0"
          icon="folder"
          :title="t('views.albums.empty')"
        />
        <ul v-else class="space-y-1">
          <li v-for="album in albums" :key="album.id">
            <button
              type="button"
              class="flex w-full items-center justify-between gap-2 rounded-corner-m px-3 py-2 text-left text-tx-main transition-colors duration-150 hover:bg-ui-hover"
              :class="album.id === selectedId ? 'bg-ui-hover' : ''"
              :aria-pressed="album.id === selectedId"
              @click="selectAlbum(album.id)"
            >
              <span class="min-w-0 truncate text-body-m">{{ album.name }}</span>
              <Chip :label="String(album.item_count)" />
            </button>
          </li>
        </ul>
      </aside>

      <!-- Cuerpo: los ítems del álbum elegido. -->
      <main class="min-w-0 flex-1 overflow-y-auto" @contextmenu="handleContextMenu">
        <EmptyState
          v-if="selectedId === null"
          icon="folder-open"
          :title="t('views.albums.pick')"
        />
        <template v-else>
          <!-- Barra del álbum: su nombre y las acciones sobre él. -->
          <div class="flex flex-wrap items-center gap-2 border-b border-ui-line px-4 py-3">
            <h2 class="min-w-0 flex-1 truncate text-heading-s text-tx-main">
              {{ selectedAlbum?.name }}
            </h2>
            <ActionButton
              variant="secondary"
              icon="media-playback-start"
              :label="t('views.albums.slideshow.start')"
              :disabled="items.length === 0 || itemsLoading || Boolean(itemsError)"
              @click="startSlideshow"
            />
            <ActionButton
              variant="secondary"
              icon="document-edit"
              :label="t('views.albums.rename')"
              @click="openRename"
            />
            <ActionButton
              variant="danger"
              icon="user-trash"
              :label="t('views.albums.delete')"
              @click="openDelete"
            />
          </div>

          <LoadingState v-if="itemsLoading" :label="t('views.albums.itemsLoading')" />
          <div v-else-if="itemsError" class="p-4">
            <AlertMessage tone="error" icon="dialog-error">{{ itemsError }}</AlertMessage>
          </div>
          <EmptyState
            v-else-if="items.length === 0"
            icon="photo"
            :title="t('views.albums.emptyAlbum')"
          />
          <div
            v-else
            class="grid gap-2 p-2 @min-[40rem]:p-3"
            style="grid-template-columns: repeat(auto-fill, minmax(180px, 1fr))"
          >
            <MediaCard v-for="item in items" :key="item.id" :item="item" @click="openLightbox" />
          </div>
        </template>
      </main>
    </div>

    <!-- Crear un álbum. -->
    <Dialog :open="createOpen" @update:open="(open) => { if (!open) createOpen = false; }">
      <DialogContent size="md" :aria-label="t('views.albums.newTitle')">
        <DialogHeader>
          <DialogTitle>{{ t('views.albums.newTitle') }}</DialogTitle>
        </DialogHeader>
        <DialogBody>
          <TextInput
            v-model="createName"
            :aria-label="t('views.albums.nameLabel')"
            :placeholder="t('views.albums.namePlaceholder')"
            @keydown.enter.prevent="confirmCreate"
          />
        </DialogBody>
        <DialogFooter>
          <ActionButton variant="ghost" :label="t('views.albums.cancel')" @click="createOpen = false" />
          <ActionButton
            variant="primary"
            :label="t('views.albums.create')"
            :disabled="!canCreate"
            @click="confirmCreate"
          />
        </DialogFooter>
      </DialogContent>
    </Dialog>

    <!-- Renombrar el álbum elegido. -->
    <Dialog :open="renameOpen" @update:open="(open) => { if (!open) renameOpen = false; }">
      <DialogContent size="md" :aria-label="t('views.albums.renameTitle')">
        <DialogHeader>
          <DialogTitle>{{ t('views.albums.renameTitle') }}</DialogTitle>
        </DialogHeader>
        <DialogBody>
          <TextInput
            v-model="renameName"
            :aria-label="t('views.albums.nameLabel')"
            @keydown.enter.prevent="confirmRename"
          />
        </DialogBody>
        <DialogFooter>
          <ActionButton variant="ghost" :label="t('views.albums.cancel')" @click="renameOpen = false" />
          <ActionButton
            variant="primary"
            :label="t('views.albums.renameConfirm')"
            :disabled="!canRename"
            @click="confirmRename"
          />
        </DialogFooter>
      </DialogContent>
    </Dialog>

    <!-- Borrar el álbum (las fotos quedan). -->
    <Dialog :open="deleteOpen" @update:open="(open) => { if (!open) deleteOpen = false; }">
      <DialogContent size="md" :aria-label="t('views.albums.deleteTitle')">
        <DialogHeader>
          <DialogTitle>{{ t('views.albums.deleteTitle') }}</DialogTitle>
        </DialogHeader>
        <DialogBody>
          <p class="text-body-m text-tx-muted">
            {{ t('views.albums.deleteBody').replace('{0}', () => selectedAlbum?.name ?? '') }}
          </p>
        </DialogBody>
        <DialogFooter>
          <ActionButton variant="ghost" :label="t('views.albums.cancel')" @click="deleteOpen = false" />
          <ActionButton
            variant="danger"
            :label="t('views.albums.deleteConfirm')"
            :disabled="deleting"
            @click="confirmDelete"
          />
        </DialogFooter>
      </DialogContent>
    </Dialog>

    <Lightbox
      :is-open="lightbox.isOpen"
      :current-item="lightbox.currentItem"
      :items="lightbox.items"
      @close="lightbox.isOpen = false"
      @navigate="lightbox.currentItem = $event"
      @metadata-updated="applyItemUpdate"
      @capture-date-updated="applyItemUpdate"
    />

    <!-- Presentación a pantalla completa del álbum abierto. -->
    <Slideshow
      :is-open="slideshow.isOpen"
      :items="slideshow.items"
      @close="slideshow.isOpen = false"
    />
  </div>
</template>
