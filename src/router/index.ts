import { createRouter, createWebHashHistory } from 'vue-router';

export const router = createRouter({
	history: createWebHashHistory(),
	routes: [
		{
			path: '/',
			component: () => import('@/layouts/WindowAppLayout.vue'),
			children: [
				{
					path: '',
					name: 'gallery',
					component: () => import('@/views/GalleryView.vue'),
				},
				{
					path: 'duplicates',
					name: 'duplicates',
					component: () => import('@/views/DuplicatesView.vue'),
				},
				{
					path: 'map',
					name: 'map',
					component: () => import('@/views/MapView.vue'),
				},
				{
					path: 'tags',
					name: 'tags',
					component: () => import('@/views/TagManagerView.vue'),
				},
				{
					path: 'albums',
					name: 'albums',
					component: () => import('@/views/AlbumsView.vue'),
				},
			],
		},
		{
			path: '/:pathMatch(.*)*',
			redirect: { name: 'gallery' },
		},
	],
});
