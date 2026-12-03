// @vitest-environment jsdom
import './fixtures/chinese-ui';
import { beforeEach, expect, it, vi } from 'vitest';
import { libraryStorageUsage } from '../src/library-settings';

vi.hoisted(() => { vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener() {} })); });

beforeEach(() => {
  vi.resetModules();
  document.querySelector('meta[name="qingyu-web-auth"]')?.remove();
  delete (window as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__;
  document.body.innerHTML = '<div id="app-shell"></div>';
  localStorage.clear();
});

it('shows the backend-required notice in the browser language instead of loading a standalone browser library', async () => {
  await import('../src/boot');
  await vi.waitFor(() => expect(document.querySelector('.backend-required h1')?.textContent).toBe('需要连接轻羽服务'));
  expect(document.querySelector('.backend-required p')?.textContent).toContain('qingyu-api');
  expect(document.querySelector('#app-shell')).toBeNull();
  expect(localStorage.length).toBe(0);
  await expect(libraryStorageUsage()).rejects.toThrow('需要连接轻羽服务');
});
