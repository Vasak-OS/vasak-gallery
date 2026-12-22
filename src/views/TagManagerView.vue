<script setup lang="ts">
import { useI18n } from '@vasakgroup/tauri-plugin-i18n';
import {
	ActionButton,
	AlertMessage,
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
import TagTreeNode, { type TagAction } from '@/components/TagTreeNode.vue';
import { useNotification } from '@/composables/useNotification';
import {
	isDescendantOrSelf,
	normalizeTagPath,
	type TagNode,
	useTagTree,
} from '@/composables/useTagTree';

const { t } = useI18n();
const router = useRouter();
const { notify } = useNotification();
const { listTags, renameTag, deleteTag } = useTagTree();

const tree = ref<TagNode[]>([]);
const isLoading = ref(true);
const error = ref('');

// Cada carga lleva número; sólo la última manda, para que una recarga no la pise
// un resultado tardío de la anterior.
let latestRequest = 0;

async function load() {
	const request = ++latestRequest;
	isLoading.value = true;
	error.value = '';
	try {
		const result = await listTags();
		if (request === latestRequest) tree.value = result;
	} catch (e) {
		if (request === latestRequest) {
			error.value = t('views.tags.loadError').replace('{0}', () => String(e));
		}
	} finally {
		if (request === latestRequest) isLoading.value = false;
	}
}

onMounted(load);

/** Todas las rutas del árbol, para detectar que un renombrado es una fusión. */
const allPaths = computed(() => {
	const paths = new Set<string>();
	const walk = (nodes: TagNode[]) => {
		for (const node of nodes) {
			paths.add(node.path);
			walk(node.children);
		}
	};
	walk(tree.value);
	return paths;
});

// ─── Despacho de acciones de una fila ────────────────────────────────────────
function act(action: TagAction, node: TagNode) {
	if (action === 'filter') {
		// Ver en la galería las fotos de esta etiqueta y sus descendientes.
		void router.push({ name: 'gallery', query: { tag: node.path } });
	} else if (action === 'rename') {
		renameTarget.value = node;
		renameValue.value = node.path;
		renameFailed.value = false;
	} else {
		deleteTarget.value = node;
		deleteFailed.value = false;
	}
}

// ─── Renombrar / fusionar ────────────────────────────────────────────────────
const renameTarget = ref<TagNode | null>(null);
const renameValue = ref('');
const renaming = ref(false);
// Un renombrado que falló a mitad: la reescritura no es atómica entre imágenes,
// así que pudo tocar algunas antes del error. Se avisa dentro del diálogo —que
// queda abierto para reintentar— además del aviso efímero.
const renameFailed = ref(false);

/** La ruta escrita, normalizada como la normaliza el backend (tramos recortados). */
const renameNormalized = computed(() => normalizeTagPath(renameValue.value));

/**
 * El destino no puede caer dentro de la descendencia del origen (`"a"`→`"a|b"`):
 * no sería una fusión, movería el destino y, al reintentar, iría sumando tramos.
 * El backend también lo rechaza; acá se bloquea antes y se explica.
 */
const isInvalidDescendant = computed(() => {
	const target = renameTarget.value;
	return (
		target !== null &&
		renameNormalized.value !== '' &&
		renameNormalized.value !== target.path &&
		isDescendantOrSelf(renameNormalized.value, target.path)
	);
});

/** Es una fusión si el destino ya existe y no es la misma etiqueta de origen. */
const isMerge = computed(
	() =>
		!isInvalidDescendant.value &&
		renameNormalized.value !== '' &&
		renameNormalized.value !== renameTarget.value?.path &&
		allPaths.value.has(renameNormalized.value)
);

const canRename = computed(
	() =>
		renameNormalized.value !== '' &&
		renameNormalized.value !== renameTarget.value?.path &&
		!isInvalidDescendant.value &&
		!renaming.value
);

async function confirmRename() {
	const target = renameTarget.value;
	if (!target || !canRename.value) return;
	renaming.value = true;
	renameFailed.value = false;
	try {
		const changed = await renameTag(target.path, renameValue.value);
		renameTarget.value = null;
		notify(t('views.tags.renamed').replace('{0}', String(changed)));
		await load();
	} catch (e) {
		notify(
			t('views.tags.renameError').replace('{0}', () => String(e)),
			'error'
		);
		// El renombrado no es atómico entre imágenes: puede haber cambiado algunas
		// antes de fallar. Se recarga el árbol para que no muestre un estado viejo
		// y se avisa dentro del diálogo, que queda abierto para reintentar.
		renameFailed.value = true;
		await load();
	} finally {
		renaming.value = false;
	}
}

// ─── Borrar ──────────────────────────────────────────────────────────────────
const deleteTarget = ref<TagNode | null>(null);
const deleting = ref(false);
// Igual que el renombrado: un borrado que falló a mitad pudo tocar algunas fotos.
const deleteFailed = ref(false);

async function confirmDelete() {
	const target = deleteTarget.value;
	if (!target || deleting.value) return;
	deleting.value = true;
	deleteFailed.value = false;
	try {
		const changed = await deleteTag(target.path);
		deleteTarget.value = null;
		notify(t('views.tags.deleted').replace('{0}', String(changed)));
		await load();
	} catch (e) {
		notify(
			t('views.tags.deleteError').replace('{0}', () => String(e)),
			'error'
		);
		// Igual que al renombrar: pudo borrar en algunas imágenes antes de fallar.
		// Se recarga el árbol y se avisa dentro del diálogo, que queda abierto.
		deleteFailed.value = true;
		await load();
	} finally {
		deleting.value = false;
	}
}
</script>

<template>
  <div class="@container/window flex h-full w-full flex-col overflow-hidden">
    <PageHeader
      class="shrink-0 px-4 py-3"
      size="lg"
      :eyebrow="t('views.tags.section')"
      :title="t('views.tags.title')">
      <template #actions>
        <ActionButton
          variant="secondary"
          icon="go-previous"
          :label="t('views.tags.back')"
          @click="router.push({ name: 'gallery' })"
        />
        <ActionButton
          variant="secondary"
          icon="view-refresh"
          :label="t('views.tags.reload')"
          :disabled="isLoading"
          @click="load"
        />
      </template>
    </PageHeader>

    <main class="min-h-0 flex-1 overflow-y-auto px-4 pb-4">
      <LoadingState v-if="isLoading" :label="t('views.tags.loading')" />

      <AlertMessage v-else-if="error" tone="error" icon="dialog-error" class="mt-2">{{ error }}</AlertMessage>

      <EmptyState
        v-else-if="tree.length === 0"
        icon="tag"
        :title="t('views.tags.empty')"
      />

      <div v-else class="mx-auto max-w-2xl py-2">
        <TagTreeNode
          v-for="node in tree"
          :key="node.path"
          :node="node"
          :depth="0"
          :act="act"
        />
      </div>
    </main>

    <!-- Renombrar / fusionar. Si el destino ya existe, el renombrado funde las
         ramas; el aviso y el botón lo dicen antes de confirmar. -->
    <Dialog :open="renameTarget !== null" @update:open="(open) => { if (!open) renameTarget = null; }">
      <DialogContent size="md" :aria-label="t('views.tags.renameTitle')">
        <DialogHeader>
          <DialogTitle>{{ t('views.tags.renameTitle') }}</DialogTitle>
        </DialogHeader>
        <DialogBody>
          <p class="mb-2 text-body-m text-tx-muted">{{ t('views.tags.renameHint') }}</p>
          <TextInput
            v-model="renameValue"
            :aria-label="t('views.tags.renameLabel')"
            @keydown.enter.prevent="confirmRename"
          />
          <AlertMessage v-if="isInvalidDescendant" tone="error" icon="dialog-error" class="mt-3">
            {{ t('views.tags.invalidDescendant') }}
          </AlertMessage>
          <AlertMessage v-else-if="isMerge" tone="warning" icon="dialog-warning" class="mt-3">
            {{ t('views.tags.mergeWarning').replace('{0}', () => renameNormalized) }}
          </AlertMessage>
          <AlertMessage v-if="renameFailed" tone="warning" icon="dialog-warning" class="mt-3">
            {{ t('views.tags.partialChangeWarning') }}
          </AlertMessage>
        </DialogBody>
        <DialogFooter>
          <ActionButton variant="ghost" :label="t('views.tags.cancel')" @click="renameTarget = null" />
          <ActionButton
            variant="primary"
            :label="isMerge ? t('views.tags.mergeConfirm') : t('views.tags.renameConfirm')"
            :disabled="!canRename"
            @click="confirmRename"
          />
        </DialogFooter>
      </DialogContent>
    </Dialog>

    <!-- Borrar una etiqueta y toda su descendencia. -->
    <Dialog :open="deleteTarget !== null" @update:open="(open) => { if (!open) deleteTarget = null; }">
      <DialogContent size="md" :aria-label="t('views.tags.deleteTitle')">
        <DialogHeader>
          <DialogTitle>{{ t('views.tags.deleteTitle') }}</DialogTitle>
        </DialogHeader>
        <DialogBody>
          <p class="text-body-m text-tx-muted">
            {{ t('views.tags.deleteBody').replace('{0}', () => deleteTarget?.path ?? '') }}
          </p>
          <AlertMessage v-if="deleteFailed" tone="warning" icon="dialog-warning" class="mt-3">
            {{ t('views.tags.partialChangeWarning') }}
          </AlertMessage>
        </DialogBody>
        <DialogFooter>
          <ActionButton variant="ghost" :label="t('views.tags.cancel')" @click="deleteTarget = null" />
          <ActionButton
            variant="danger"
            :label="t('views.tags.deleteConfirm')"
            :disabled="deleting"
            @click="confirmDelete"
          />
        </DialogFooter>
      </DialogContent>
    </Dialog>
  </div>
</template>
