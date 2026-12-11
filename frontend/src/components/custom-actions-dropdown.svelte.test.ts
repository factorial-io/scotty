import { afterEach, describe, expect, it, vi } from 'vitest';
import { flushSync, mount, unmount } from 'svelte';

vi.mock('#lib', () => ({
	authenticatedApiCall: vi.fn().mockResolvedValue({
		blueprints: {
			bp: {
				actions: {
					status: { description: 'Show status', permission: 'action_read' },
					migrate: { description: 'Migrate', permission: 'action_write' },
					post_run: { description: 'hook', permission: 'action_write' }
				}
			}
		}
	})
}));
vi.mock('$app/navigation', () => ({ goto: vi.fn() }));
vi.mock('../stores/appsStore', () => ({ runCustomAction: vi.fn() }));
vi.mock('../stores/sessionStore', async () => {
	const { readable } = await import('svelte/store');
	return { sessionStore: readable({ isAuthenticated: true, isInitialized: true }) };
});

import CustomActionsDropdown from './custom-actions-dropdown.svelte';
import type { App } from '../types';

function app(
	operation: App['operation'] = null,
	settings: Record<string, unknown> = { app_blueprint: 'bp' }
): App {
	return {
		name: 'shop',
		status: 'Running',
		services: [],
		settings,
		operation
	} as unknown as App;
}

function own(name: string, extra: Record<string, unknown> = {}) {
	return {
		name,
		description: `own ${name}`,
		permission: 'action_write',
		status: 'approved',
		...extra
	};
}

const all = { canRead: true, canWrite: true };

const rebuild = { operation: 'rebuild', task_id: 't9', started_at: '2026-01-01T00:00:00Z' };

async function render(props: { app: App; canRead: boolean; canWrite: boolean }, count = 2) {
	const component = mount(CustomActionsDropdown, { target: document.body, props });
	await vi.waitFor(() => {
		flushSync();
		expect(document.body.querySelector('button.btn')).not.toBeNull();
	});
	const trigger = document.body.querySelector<HTMLButtonElement>('button.btn')!;
	trigger.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
	await vi.waitFor(() => {
		flushSync();
		expect(document.body.querySelectorAll('[data-action]').length).toBe(count);
	});
	// The menu item is disabled through bits-ui's data-disabled attribute.
	const buttons = Object.fromEntries(
		[...document.body.querySelectorAll<HTMLElement>('[data-action]')].map((b) => [
			b.dataset.action!,
			{ disabled: b.hasAttribute('data-disabled'), text: b.textContent ?? '' }
		])
	);
	return { component, buttons };
}

describe('custom-actions-dropdown', () => {
	let component: ReturnType<typeof mount> | null = null;

	afterEach(() => {
		if (component) unmount(component);
		component = null;
		document.body.innerHTML = '';
	});

	it('keeps read actions enabled and disables write actions while busy', async () => {
		const result = await render({ app: app(rebuild), ...all });
		component = result.component;
		expect(result.buttons.status.disabled).toBe(false);
		expect(result.buttons.migrate.disabled).toBe(true);
	});

	it('enables all actions while idle', async () => {
		const result = await render({ app: app(), ...all });
		component = result.component;
		expect(result.buttons.status.disabled).toBe(false);
		expect(result.buttons.migrate.disabled).toBe(false);
	});

	it('lists approved app actions next to blueprint actions', async () => {
		const settings = {
			app_blueprint: 'bp',
			custom_actions: {
				deploy: own('deploy'),
				draft: own('draft', { status: 'pending' }),
				old: own('old', { expires_at: '2000-01-01T00:00:00Z' }),
				future: own('future', { expires_at: '2999-01-01T00:00:00Z' })
			}
		};
		const result = await render({ app: app(null, settings), ...all }, 4);
		component = result.component;
		expect(Object.keys(result.buttons).sort()).toEqual([
			'deploy',
			'future',
			'migrate',
			'status'
		]);
	});

	it('lists app actions of an app without blueprint', async () => {
		const settings = { custom_actions: { 'reset-u01': own('reset-u01') } };
		const result = await render({ app: app(null, settings), ...all }, 1);
		component = result.component;
		expect(Object.keys(result.buttons)).toEqual(['reset-u01']);
	});

	it('lets an app action win over a blueprint action of the same name', async () => {
		const settings = {
			app_blueprint: 'bp',
			custom_actions: { migrate: own('migrate', { permission: 'action_read' }) }
		};
		const result = await render({ app: app(rebuild, settings), ...all });
		component = result.component;
		expect(result.buttons.migrate.text).toContain('own migrate');
		// The app action needs only action_read, so it stays enabled while busy.
		expect(result.buttons.migrate.disabled).toBe(false);
	});

	it('hides a blueprint action shadowed by an app action that cannot run', async () => {
		const settings = {
			app_blueprint: 'bp',
			custom_actions: { migrate: own('migrate', { status: 'pending' }) }
		};
		const result = await render({ app: app(null, settings), ...all }, 1);
		component = result.component;
		expect(Object.keys(result.buttons)).toEqual(['status']);
	});

	it('shows no menu when the app has nothing runnable', async () => {
		const settings = { custom_actions: { deploy: own('deploy', { status: 'pending' }) } };
		component = mount(CustomActionsDropdown, {
			target: document.body,
			props: { app: app(null, settings), ...all }
		});
		flushSync();
		expect(document.body.querySelector('button.btn')).toBeNull();
	});

	it('updates the list when the app changes', async () => {
		const pending = { custom_actions: { deploy: own('deploy', { status: 'pending' }) } };
		const props = $state({ app: app(null, pending), ...all });
		component = mount(CustomActionsDropdown, { target: document.body, props });
		flushSync();
		expect(document.body.querySelector('button.btn')).toBeNull();
		props.app = app(null, { custom_actions: { deploy: own('deploy') } });
		flushSync();
		expect(document.body.querySelector('button.btn')).not.toBeNull();
	});

	describe('permissions', () => {
		const settings = {
			app_blueprint: 'bp',
			custom_actions: {
				peek: own('peek', { permission: 'action_read' }),
				deploy: own('deploy')
			}
		};

		it('lists only action_read actions to a read-only user', async () => {
			const result = await render(
				{ app: app(null, settings), canRead: true, canWrite: false },
				2
			);
			component = result.component;
			expect(Object.keys(result.buttons).sort()).toEqual(['peek', 'status']);
		});

		it('lists only action_write actions to a user without action_read', async () => {
			const result = await render(
				{ app: app(null, settings), canRead: false, canWrite: true },
				2
			);
			component = result.component;
			expect(Object.keys(result.buttons).sort()).toEqual(['deploy', 'migrate']);
		});

		it('shows no menu without any action permission', async () => {
			component = mount(CustomActionsDropdown, {
				target: document.body,
				props: { app: app(null, settings), canRead: false, canWrite: false }
			});
			flushSync();
			expect(document.body.querySelector('button.btn')).toBeNull();
		});
	});
});
