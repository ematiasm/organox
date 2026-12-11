import { api, type AppSettings, type Role } from '$lib/api/client';
import { systemTabFromParam } from '$lib/system-tabs.ts';

/**
 * System configuration (General settings, Business profile + Users). Owner-only:
 * managers keep the gate message without firing guaranteed-403 requests for
 * the user list or the business profile (bank data included).
 */
export async function load({
	parent,
	url
}: {
	parent: () => Promise<{ user: { id: string; role: Role }; settings: AppSettings }>;
	url: URL;
}) {
	const { user, settings } = await parent();
	const canManage = user.role === 'owner';
	const initialTab = systemTabFromParam(url.searchParams.get('tab'));

	return {
		canManage,
		currentUserId: user.id,
		settings,
		users: canManage ? await api.listUsers() : [],
		business: canManage ? await api.getBusinessProfile() : null,
		initialTab
	};
}
