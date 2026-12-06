import { api, type AppSettings, type Role } from '$lib/api/client';

/**
 * System configuration (General settings + Users). Owner-only: managers keep
 * the gate message without firing guaranteed-403 requests for the user list.
 */
export async function load({
	parent,
	url
}: {
	parent: () => Promise<{ user: { role: Role }; settings: AppSettings }>;
	url: URL;
}) {
	const { user, settings } = await parent();
	const canManage = user.role === 'owner';
	const initialTab = url.searchParams.get('tab') === 'users' ? 'users' : 'general';

	return {
		canManage,
		settings,
		users: canManage ? await api.listUsers() : [],
		initialTab
	};
}
