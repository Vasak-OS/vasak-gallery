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
			],
		},
		{
			path: '/:pathMatch(.*)*',
			redirect: { name: 'gallery' },
		},
	],
});
