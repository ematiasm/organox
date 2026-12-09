import { api, type AppSettings, type Role } from '$lib/api/client';

/**
 * User list route (`/users`). Preserved for direct navigation and bookmarks,
 * rendering the System screen with the Users tab active. Owner-only so managers
 * keep the gate message without firing a guaranteed-403 request.
 */
export async function load({
	parent
}: {
	parent: () => Promise<{ user: { id: string; role: Role }; settings: AppSettings }>;
}) {
	const { user, settings } = await parent();
	const canManage = user.role === 'owner';

	return {
		canManage,
		currentUserId: user.id,
		settings,
		users: canManage ? await api.listUsers() : []
	};
}
