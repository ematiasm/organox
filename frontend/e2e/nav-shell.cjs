/*
 * UI verification for the single navigation system.
 * R1: Every private screen has exactly one sidebar with the same links.
 * R2: Start a sale from the rail, not a page link.
 * R3: The expanded rail shows icons and labels and persists across navigation.
 * R4: Sign out lives in the user menu and ends the session.
 * R5: The rail never grows past the viewport and stays visible while the page scrolls.
 * R6: Without horizontal room the rail moves to the top and its nav becomes a horizontal reel.
 * Usage: node e2e/nav-shell.cjs (requires `vite dev` on :3000 and E2E_USERNAME/E2E_PASSWORD)
 */
const { chromium } = require('playwright');

const BASE = process.env.E2E_BASE ?? 'http://localhost:3000';
const EMAIL = process.env.E2E_USERNAME;
const PASSWORD = process.env.E2E_PASSWORD;

if (!EMAIL || !PASSWORD) {
	console.error('missing E2E_USERNAME / E2E_PASSWORD');
	process.exit(2);
}

const results = [];
function check(rule, name, ok, detail) {
	results.push({ rule, name, ok, detail });
	console.log(`${ok ? 'PASS' : 'FAIL'} [${rule}] ${name}${ok ? '' : ` — ${detail}`}`);
}

/** Visible sidebar landmarks with links, excluding nested landmarks. */
async function lateralNavs(page) {
	return page.evaluate(() => {
		const candidates = [...document.querySelectorAll('nav, aside[aria-label], aside')];
		const top = candidates.filter((el) => !candidates.some((other) => other !== el && other.contains(el)));
		return top
			.map((el) => {
				const box = el.getBoundingClientRect();
				const links = [...el.querySelectorAll('a[href]')].map((a) => a.textContent.trim());
				return {
					visible: box.width > 0 && box.height > 0,
					tag: el.tagName.toLowerCase(),
					links,
					label: (el.getAttribute('aria-label') ?? '').trim()
				};
			})
			.filter((n) => n.visible && n.links.length > 0);
	});
}

async function login(page) {
	await page.goto(`${BASE}/login`, { waitUntil: 'networkidle' });
	const inputs = page.locator('input');
	await inputs.nth(0).fill(EMAIL);
	await inputs.nth(1).fill(PASSWORD);
	await page.locator('button[type=submit]').first().click();
	await page.waitForURL(/\/(products|operations)/, { timeout: 15000 });
}

(async () => {
	const browser = await chromium.launch();
	const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 } });
	const page = await ctx.newPage();
	const errors = [];
	page.on('pageerror', (e) => errors.push(String(e)));

	await login(page);

	// `/pos` remains a redirect; the new path is the actual destination.
	const screens = ['/products', '/users', '/operations/pos', '/operations/adjustments', '/operations/movements'];
	const navSets = {};

	for (const path of screens) {
		await page.goto(`${BASE}${path}`, { waitUntil: 'networkidle' });
		await page.waitForTimeout(400);
		const navs = await lateralNavs(page);
		navSets[path] = navs;
		check('R1', `${path}: one sidebar`, navs.length === 1, `found ${navs.length}: ${JSON.stringify(navs)}`);
		if (navs.length === 1) {
			const links = navs[0].links.join(', ');
			// The list of charged sales is where credit notes are issued, so it sits
			// next to the point of sale in the rail; purchases, suppliers and
			// payables complete the trading pair next to their sale-side twins.
			// "Sales and stock" is the settings screen the owner opens to decide
			// whether a sale may complete without enough stock. Payroll is owner-only,
			// like the "Business" item that closes the System group (business profile
			// tab).
			const expected =
				'Sale, Sales, Purchases, Purchase orders, Payments, Expenses, Stock adjustments, Payroll, Products, Customers, Suppliers, Receivables, Payables, Movements, Wallets, Sales and stock, Orders, System, Business';
			check('R1', `${path}: canonical navigation`, links === expected, `"${links}" != "${expected}"`);
		}
	}

	// R2: start a sale from the rail
	await page.goto(`${BASE}/products`, { waitUntil: 'networkidle' });
	const startSale = page.locator('nav a[href="/operations/pos"], nav button[href="/operations/pos"], a[aria-label="Sale"], button[aria-label="Sale"]').first();
	check('R2', 'the rail has the start sale action', (await startSale.count()) > 0, 'no control in the rail');
	const pageLinksToPos = await page.locator('main a[href*="pos"], main button:has-text("sale")').count();
	check('R2', 'the page does not repeat the sale link', pageLinksToPos === 0, `${pageLinksToPos} sale link(s) outside the rail`);

	if ((await startSale.count()) > 0) {
		await startSale.click();
		await page.waitForURL(/\/operations\/pos/, { timeout: 10000 });
		check('R2', 'the rail action leads to the sale', page.url().includes('/operations/pos'), page.url());
	}

	// R4: Sign out is in the user menu
	const looseLogout = await page.locator('nav button:has-text("Sign out"), aside button:has-text("Sign out")').count();
	const userButton = page.locator('aside button[aria-haspopup="menu"]').first();
	check('R4', 'no standalone Sign out in the rail', looseLogout === 0, `${looseLogout} standalone button(s)`);
	check('R4', 'the rail has a user button', (await userButton.count()) > 0, 'no user button');
	if ((await userButton.count()) > 0) {
		await userButton.click();
		const logoutItem = page.getByRole('menuitem', { name: /sign out/i }).first();
		check('R4', 'the user menu offers Sign out', (await logoutItem.count()) > 0, 'no Sign out item');

		// R3: expanding the rail shows icons and labels
		await page.keyboard.press('Escape');
		const toggle = page.locator('aside button[aria-controls]').first();
		const collapsedWidth = await page.locator('aside').first().evaluate((el) => el.getBoundingClientRect().width);
		if ((await toggle.count()) > 0) {
			await toggle.click();
			await page.waitForTimeout(250);
			const expandedWidth = await page.locator('aside').first().evaluate((el) => el.getBoundingClientRect().width);
			check('R3', 'the rail expands', expandedWidth > collapsedWidth + 40, `${collapsedWidth} -> ${expandedWidth}`);
			const visibleLabels = await page.locator('aside nav a').evaluateAll((els) =>
				els.filter((el) => el.getBoundingClientRect().width > 40).map((el) => el.textContent.trim())
			);
			check('R3', 'the expanded rail shows labels', visibleLabels.includes('Products') && visibleLabels.includes('System'), JSON.stringify(visibleLabels));

			// persistence across navigation
			await page.locator('aside nav a[href="/products"]').first().click();
			await page.waitForTimeout(500);
			const stillExpanded = await page.locator('aside').first().evaluate((el) => el.getBoundingClientRect().width);
			check('R3', 'expansion persists across navigation', stillExpanded > collapsedWidth + 40, `${stillExpanded}`);
		} else {
			check('R3', 'the rail has an expand control', false, 'no button with aria-controls');
		}

		// R5: the rail is bounded by the viewport. A long listing makes the page
		// taller than the screen; the rail must not stretch with it, and it must
		// stay visible instead of scrolling away.
		const railGeometry = () =>
			page.locator('aside').first().evaluate((el) => {
				const box = el.getBoundingClientRect();
				const nav = el.querySelector('nav');
				return {
					top: Math.round(box.top),
					bottom: Math.round(box.bottom),
					height: Math.round(box.height),
					viewport: window.innerHeight,
					navScrolls: nav ? nav.scrollHeight > nav.clientHeight + 1 : false
				};
			});

		// A short screen plus a long listing is the reported break: the rail's own
		// items already exceed the viewport, and the page grows further.
		await page.setViewportSize({ width: 1440, height: 520 });
		await page.goto(`${BASE}/products`, { waitUntil: 'networkidle' });
		await page.evaluate(() => {
			const spacer = document.createElement('div');
			spacer.id = 'e2e-tall-listing';
			spacer.style.height = '3000px';
			document.querySelector('main').appendChild(spacer);
		});
		await page.waitForTimeout(200);

		const railTop = await railGeometry();
		check('R5', 'the rail fits the viewport', railTop.height <= railTop.viewport + 1, `rail ${railTop.height}px > viewport ${railTop.viewport}px`);
		check('R5', 'the rail nav scrolls instead of growing', railTop.navScrolls, 'the nav does not scroll: the rail absorbed the extra height');
		// Bounded alone is not enough: the rows must keep their size instead of
		// compressing to absorb the overflow, or the rail stops being usable.
		const rowHeight = await page.locator('aside nav a').first().evaluate((el) => Math.round(el.getBoundingClientRect().height));
		check('R5', 'nav rows keep their size instead of compressing', rowHeight >= 39, `row ${rowHeight}px`);

		await page.evaluate(() => window.scrollTo(0, document.body.scrollHeight));
		await page.waitForTimeout(200);
		const railBottom = await railGeometry();
		check('R5', 'the rail stays visible while the page scrolls', railBottom.top >= -1 && railBottom.bottom <= railBottom.viewport + 1, `rail ${railBottom.top}..${railBottom.bottom} of ${railBottom.viewport}`);
		const userMenuBottom = await page
			.locator('aside button[aria-haspopup="menu"]')
			.first()
			.evaluate((el) => Math.round(el.getBoundingClientRect().bottom));
		check('R5', 'the user menu stays reachable', userMenuBottom <= railBottom.viewport + 1, `user button bottom ${userMenuBottom}px of ${railBottom.viewport}`);

		// The collapsed rail (icons only) is bounded the same way.
		const toggleRail = page.locator('aside button[aria-controls]').first();
		await toggleRail.click();
		await page.waitForTimeout(250);
		const collapsedRail = await railGeometry();
		check('R5', 'the collapsed rail fits the viewport', collapsedRail.height <= collapsedRail.viewport + 1, `rail ${collapsedRail.height}px > viewport ${collapsedRail.viewport}px`);
		check('R5', 'the collapsed rail nav scrolls', collapsedRail.navScrolls, 'the collapsed nav does not scroll: rows compressed');
		await toggleRail.click();
		await page.waitForTimeout(250);

		await page.evaluate(() => document.getElementById('e2e-tall-listing')?.remove());
		await page.setViewportSize({ width: 1440, height: 900 });

		// R6: no horizontal room -> the rail loads on top as a horizontal reel.
		await page.setViewportSize({ width: 390, height: 844 });
		await page.goto(`${BASE}/operations/movements`, { waitUntil: 'networkidle' });
		await page.waitForTimeout(500);
		const reel = await page.locator('aside').first().evaluate((el) => {
			const nav = el.querySelector('nav');
			const active = nav.querySelector('a.on');
			const navBox = nav.getBoundingClientRect();
			const activeBox = active?.getBoundingClientRect();
			const box = el.getBoundingClientRect();
			const main = document.querySelector('main').getBoundingClientRect();
			const toggle = el.querySelector('button[aria-controls]');
			return {
				top: Math.round(box.top),
				width: Math.round(box.width),
				height: Math.round(box.height),
				viewport: window.innerWidth,
				navDirection: getComputedStyle(nav).flexDirection,
				navOverflows: nav.scrollWidth > nav.clientWidth + 40,
				activeVisible: activeBox
					? activeBox.left >= navBox.left - 1 && activeBox.right <= navBox.right + 1
					: false,
				activeWidth: activeBox ? Math.round(activeBox.width) : 0,
				mainBelow: Math.round(main.top) >= Math.round(box.bottom) - 1,
				toggleVisible: toggle ? getComputedStyle(toggle).display !== 'none' : false
			};
		});
		check(
			'R6',
			'the rail spans the top on a narrow screen',
			reel.top === 0 && reel.width >= reel.viewport - 1 && reel.height <= 110,
			JSON.stringify(reel)
		);
		check('R6', 'the content starts below the top rail', reel.mainBelow, JSON.stringify(reel));
		check(
			'R6',
			'the nav is a horizontal reel',
			reel.navDirection === 'row' && reel.navOverflows,
			JSON.stringify(reel)
		);
		check(
			'R6',
			'the current item is scrolled into view with its label',
			reel.activeVisible && reel.activeWidth > 60,
			JSON.stringify(reel)
		);
		check('R6', 'the expand toggle is hidden in the top rail', reel.toggleVisible === false, JSON.stringify(reel));

		// The user menu hangs from the top rail, so it must open downward.
		await page.locator('aside button[aria-haspopup="menu"]').first().click();
		await page.waitForTimeout(300);
		const menuBox = await page
			.getByRole('menu')
			.first()
			.evaluate((el) => {
				const b = el.getBoundingClientRect();
				return { top: Math.round(b.top), bottom: Math.round(b.bottom), viewport: window.innerHeight };
			});
		check(
			'R6',
			'the user menu opens downward within the viewport',
			menuBox.top > 0 && menuBox.bottom <= menuBox.viewport + 1,
			JSON.stringify(menuBox)
		);
		await page.keyboard.press('Escape');
		await page.setViewportSize({ width: 1440, height: 900 });

		// R4 actual sign out
		await page.goto(`${BASE}/products`, { waitUntil: 'networkidle' });
		await page.locator('aside button[aria-haspopup="menu"]').first().click();
		await page.getByRole('menuitem', { name: /sign out/i }).first().click();
		await page.waitForURL(/\/login/, { timeout: 10000 }).catch(() => {});
		check('R4', 'Sign out ends the session', page.url().includes('/login'), page.url());
	}

	check('R1', 'no page errors', errors.length === 0, errors.join(' | '));

	await browser.close();

	const failed = results.filter((r) => !r.ok);
	console.log(`\n${results.length - failed.length}/${results.length} checks OK`);
	process.exit(failed.length === 0 ? 0 : 1);
})().catch((e) => {
	console.error('ERROR', e);
	process.exit(3);
});
