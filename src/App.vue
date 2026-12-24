<script setup lang="ts">
import { invoke } from '@tauri-apps/api/core';
import { onMounted } from 'vue';
import OpenWithViewer from '@/components/OpenWithViewer.vue';

onMounted(() => {
	// Afina el WebKit de la ventana para bajar su consumo de memoria.
	invoke('tune_webview').catch(() => {});
});
</script>

<template>
    <RouterView />
    <!-- Visor "abrir con": overlay sobre cualquier ruta, independiente de la galería. -->
    <OpenWithViewer />
</template>
