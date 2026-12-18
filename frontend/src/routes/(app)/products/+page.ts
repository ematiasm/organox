import {
	api,
	ApiError,
	type Category,
	type Movement,
	type Product,
	type ProductGroup
} from '$lib/api/client';

/** Products per page. The API defaults to 50 and caps at 200.
 *
 * Deliberately not exported: SvelteKit treats every export of a `+page.ts` as
 * routing metadata and rejects names it does not know (`validate_page_exports`,
 * used in dev), so an exported constant breaks the route. Nothing else imports
 * it, and a value that must match the screen lives next to the screen.
 */
const PAGE_SIZE = 50;

/**
 * Groups per page. The panel is secondary to the product table and loads the
 * first page only (the search box stays product-only); the response carries the
 * real total so the panel can say how much it is not showing.
 */
const GROUP_PAGE_SIZE = 50;
const CATEGORY_PAGE_SIZE = 200;

// `ssr = false` is inherited from the private layout's +layout.ts.
export async function load({ url }: { url: URL }) {
	const search = url.searchParams.get('search') ?? '';
	const productCategoryId = url.searchParams.get('category_id') ?? '';

	// `page` is 1-based in the URL because it is what a human shares, and
	// `offset` is 0-based in the API because it is what SQL takes. Converting
	// here keeps both honest: the URL never shows `page=0` and the request never
	// sends `offset=-50`.
	const page = Math.max(1, Number(url.searchParams.get('page') ?? '1') || 1);

	// Deactivated products are hidden until the operator asks for them. The
	// shareable URL keeps that choice across search, paging and drawer navigation.
	const includeInactive = url.searchParams.get('include_inactive') === '1';

	// The page hosts four panels (products, groups, categories, units) and the URL says
	// which one is on screen, exactly like the search and the page: Back returns to
	// the previous tab and a link opens the panel it names. Anything unknown is the
	// products panel, so a hand-typed or stale parameter never lands on a blank tab.
	const requestedTab = url.searchParams.get('tab');
	const tab =
		requestedTab === 'groups' || requestedTab === 'categories' || requestedTab === 'units'
			? requestedTab
			: 'products';

	const [list, groups, categories] = await Promise.all([
		api.listProducts({
			search: search || undefined,
			categoryId: productCategoryId || undefined,
			includeInactive,
			limit: PAGE_SIZE,
			offset: (page - 1) * PAGE_SIZE
		}),
		// Inactive groups are always listed: the panel shows their state, and an edit
		// is the only way back to active. The product drawer filters them out of the
		// selector itself, because an inactive group cannot receive new variants.
		api.listProductGroups({
			includeInactive: true,
			limit: GROUP_PAGE_SIZE
		}),
		api.listCategories({
			includeInactive: true,
			limit: CATEGORY_PAGE_SIZE
		})
	]);

	const total = list.total ?? 0;

	// `id` selects the drawer's product, `group` the group drawer of the groups
	// panel, `category_drawer` the category drawer of the categories panel and
	// `unit` the unit drawer of the units panel; `?new` opens the drawer the
	// current tab owns empty for creation. `category_id` is the catalog filter and
	// never opens a drawer. The URL is the source of truth for the same reason as
	// `search` and `page`: Back closes the drawer and a link to an item is
	// shareable.
	const id = url.searchParams.get('id') ?? '';
	const creating = url.searchParams.get('new') === '1';
	const groupId = url.searchParams.get('group') ?? '';
	const categoryDrawerId = url.searchParams.get('category_drawer') ?? '';
	const unitId = url.searchParams.get('unit') ?? '';

	// A stale `?id=` (removed elsewhere, hand-typed URL) must not take the whole
	// list down: the drawer says "not found" and the list stays usable. Any
	// other error is the server's to report.
	let product: Product | null = null;
	let movements: Movement[] = [];
	if (id) {
		try {
			product = await api.getProduct(id);
		} catch (error) {
			if (error instanceof ApiError && error.status === 404) {
				product = null;
			} else {
				throw error;
			}
		}
		// Same tolerance as the movements screen: a failed movements fetch must
		// not cost the drawer its product data.
		movements = product ? await api.listMovements(id).catch(() => [] as Movement[]) : [];
	}

	// The panel lists the first page of groups only, so a group beyond it (or a
	// shared link to one) resolves through the detail endpoint. A stale id is
	// tolerated like a stale product one: the drawer stays closed and the list
	// keeps working.
	let group: ProductGroup | null = null;
	if (groupId) {
		group = (groups.items ?? []).find((item) => item.id === groupId) ?? null;
		if (!group) {
			try {
				group = (await api.getProductGroup(groupId)).group;
			} catch (error) {
				if (error instanceof ApiError && error.status === 404) {
					group = null;
				} else {
					throw error;
				}
			}
		}
	}

	// Same contract for the categories panel: the list is capped, so a category
	// beyond it (or a shared link to one) resolves through the detail endpoint. A
	// stale id leaves the drawer closed and the list usable.
	let drawerCategory: Category | null = null;
	if (categoryDrawerId) {
		drawerCategory =
			(categories.items ?? []).find((item) => item.id === categoryDrawerId) ?? null;
		if (!drawerCategory) {
			try {
				drawerCategory = await api.getCategory(categoryDrawerId);
			} catch (error) {
				if (error instanceof ApiError && error.status === 404) {
					drawerCategory = null;
				} else {
					throw error;
				}
			}
		}
	}

	// Units are a handful of rows without pagination, so the units panel fetches
	// its own list (inactive included) and the page resolves `?unit=` client-side:
	// a slow or failing unit detail never gates the route or the catalog tabs, and
	// its failure stays panel-local; a stale id leaves the drawer closed and the
	// page usable.

	return {
		search,
		productCategoryId,
		page,
		includeInactive,
		tab,
		id,
		creating,
		product,
		movements,
		group,
		drawerCategory,
		unitId,
		items: list.items ?? [],
		limit: list.limit ?? PAGE_SIZE,
		// The offset the server actually used, not the one requested: the screen
		// shows the range it received, so it must read the server's answer.
		offset: list.offset ?? 0,
		total,
		// Last page, never below 1: an empty catalog is still "page 1 of 1", which
		// is what the screen shows.
		lastPage: Math.max(1, Math.ceil(total / (list.limit ?? PAGE_SIZE))),
		groups: groups.items ?? [],
		groupsTotal: groups.total ?? 0,
		categories: categories.items ?? [],
		categoriesTotal: categories.total ?? 0
	} satisfies {
		search: string;
		productCategoryId: string;
		page: number;
		includeInactive: boolean;
		tab: 'products' | 'groups' | 'categories' | 'units';
		id: string;
		creating: boolean;
		product: Product | null;
		movements: Movement[];
		items: Product[];
		limit: number;
		offset: number;
		total: number;
		lastPage: number;
		groups: ProductGroup[];
		group: ProductGroup | null;
		drawerCategory: Category | null;
		unitId: string;
		groupsTotal: number;
		categories: Category[];
		categoriesTotal: number;
	};
}
