/** The System page tabs, as named by the `?tab=` query parameter. */
export type SystemTab = 'general' | 'business' | 'users';

/** Where each System tab lives: the path (and query) that selects it. */
export const SYSTEM_TAB_PATHS: Record<SystemTab, string> = {
	general: '/system',
	business: '/system?tab=business',
	users: '/system?tab=users'
};

/** The tab a `?tab=` value selects: `business`/`users`, everything else general. */
export function systemTabFromParam(param: string | null): SystemTab {
	return param === 'business' || param === 'users' ? param : 'general';
}
