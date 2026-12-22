<script setup lang="ts">
import { useI18n } from '@vasakgroup/tauri-plugin-i18n';
import { ActionButton, Chip, ThemeIcon } from '@vasakgroup/vue-libvasak';
import { ref } from 'vue';
import type { TagNode } from '@/composables/useTagTree';

/** Lo que se puede pedir sobre una etiqueta; el gestor lo resuelve. */
export type TagAction = 'filter' | 'rename' | 'delete';

const props = defineProps<{
	node: TagNode;
	/** La profundidad, para la sangría de la rama. La raíz es cero. */
	depth: number;
	/**
	 * El despacho de acciones. Se pasa como función y no como evento para que
	 * cualquier nivel de la recursión lo llame directo, sin reemitir rama por
	 * rama hasta la vista.
	 */
	act: (action: TagAction, node: TagNode) => void;
}>();

const { t } = useI18n();

// Cada rama recuerda si está abierta. Arranca abierta: el árbol suele ser chico
// y verlo entero es lo útil al entrar al gestor.
const expanded = ref(true);
</script>

<template>
  <div class="min-w-0">
    <!-- La fila de la etiqueta. La sangría va como relleno en línea (no es un
         color ni un radio): crece con la profundidad. -->
    <div
      class="group/tag flex min-w-0 items-center gap-1 rounded-corner-s py-1 pr-1 transition-colors duration-150 ease-ui-out hover:bg-ui-hover"
      :style="{ paddingInlineStart: `${props.depth * 1.25 + 0.25}rem` }"
    >
      <!-- Abrir/cerrar la rama, o un hueco del mismo ancho para alinear las hojas. -->
      <ActionButton
        v-if="props.node.children.length > 0"
        variant="ghost"
        size="sm"
        :icon="expanded ? 'pan-down' : 'pan-end'"
        icon-type="symbol"
        :label="''"
        :icon-alt="expanded ? t('views.tags.collapse') : t('views.tags.expand')"
        @click="expanded = !expanded"
      />
      <span v-else class="inline-block min-w-6 shrink-0" aria-hidden="true" />

      <ThemeIcon
        name="tag"
        type="symbol"
        :size="16"
        tint
        :alt="''"
        class="shrink-0"
      />

      <!-- La hoja: el último tramo de la ruta. El nombre completo va en el globo. -->
      <span class="min-w-0 flex-1 truncate text-body-m text-tx-main" :title="props.node.path">
        {{ props.node.name }}
      </span>

      <!-- Cuántas imágenes tienen esta etiqueta exacta. Un nodo intermedio sin
           uso propio (cuenta cero) no muestra pastilla. -->
      <Chip
        v-if="props.node.count > 0"
        :label="String(props.node.count)"
        class="shrink-0"
        :title="t('views.tags.photoCount').replace('{0}', String(props.node.count))"
      />

      <!-- Las acciones aparecen al pasar por la fila (o con el foco dentro). -->
      <div class="flex shrink-0 items-center gap-0.5 opacity-0 transition-opacity duration-150 ease-ui-out group-hover/tag:opacity-100 focus-within:opacity-100">
        <ActionButton
          variant="ghost"
          size="sm"
          icon="view-filter"
          icon-type="symbol"
          :label="''"
          :icon-alt="t('views.tags.filter')"
          :title="t('views.tags.filter')"
          @click="props.act('filter', props.node)"
        />
        <ActionButton
          variant="ghost"
          size="sm"
          icon="document-edit"
          icon-type="symbol"
          :label="''"
          :icon-alt="t('views.tags.rename')"
          :title="t('views.tags.rename')"
          @click="props.act('rename', props.node)"
        />
        <ActionButton
          variant="ghost"
          size="sm"
          icon="edit-delete"
          icon-type="symbol"
          :label="''"
          :icon-alt="t('views.tags.delete')"
          :title="t('views.tags.delete')"
          @click="props.act('delete', props.node)"
        />
      </div>
    </div>

    <!-- Los hijos, recursivos. La misma función de despacho baja sin cambios. -->
    <div v-if="expanded && props.node.children.length > 0" class="min-w-0">
      <TagTreeNode
        v-for="child in props.node.children"
        :key="child.path"
        :node="child"
        :depth="props.depth + 1"
        :act="props.act"
      />
    </div>
  </div>
</template>
