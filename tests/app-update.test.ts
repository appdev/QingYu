// @vitest-environment jsdom
import './fixtures/chinese-ui';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { invoke } from '@tauri-apps/api/core';
import { version } from '../package.json';
import { checkForUpdate, startUpdateCheck } from '../src/app-update';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));
const newer = `${Number(version.split('.')[0]) + 1}.0.0`;
const release = (tag = `v${newer}`) => new Response(JSON.stringify({ tag_name: tag }));
const notice = () => document.querySelector<HTMLElement>('.app-update-notice');

beforeEach(() => {
  vi.useFakeTimers();
  vi.spyOn(document, 'hidden', 'get').mockReturnValue(false);
  vi.stubGlobal('fetch', vi.fn(async () => release()));
  vi.mocked(invoke).mockReset().mockResolvedValue(undefined);
  localStorage.clear();
  document.body.innerHTML = '<textarea></textarea>';
});
afterEach(() => {
  vi.clearAllTimers();
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it('delays a single startup request and offers download without opening a dialog or moving focus', async () => {
  const editor = document.querySelector('textarea')!;
  editor.focus();
  startUpdateCheck();
  await vi.advanceTimersByTimeAsync(4999);
  expect(fetch).not.toHaveBeenCalled();
  await vi.advanceTimersByTimeAsync(1);
  expect(fetch).toHaveBeenCalledExactlyOnceWith('https://api.github.com/repos/appdev/QingYu/releases/latest', expect.objectContaining({ signal: expect.any(AbortSignal) }));
  expect(notice()?.textContent).toBe(`发现新版本 ${newer}前往下载关闭`);
  expect(notice()?.querySelector('[role=status]')?.getAttribute('aria-live')).toBe('polite');
  expect(document.activeElement).toBe(editor);
  expect(document.querySelector('dialog')).toBeNull();
  notice()!.querySelector('button')!.click();
  await vi.advanceTimersByTimeAsync(0);
  expect(invoke).toHaveBeenCalledExactlyOnceWith('plugin:opener|open_url', { url: 'https://github.com/appdev/QingYu/releases/latest' });
  expect(notice()).toBeNull();
  await vi.advanceTimersByTimeAsync(60_000);
  expect(fetch).toHaveBeenCalledTimes(1);
});

it('remembers a dismissed version while manual checks and newer releases still work', async () => {
  startUpdateCheck();
  await vi.advanceTimersByTimeAsync(5000);
  notice()!.querySelectorAll('button')[1].click();
  startUpdateCheck();
  await vi.advanceTimersByTimeAsync(5000);
  expect(notice()).toBeNull();
  expect(await checkForUpdate()).toBe(newer);
  vi.mocked(fetch).mockResolvedValueOnce(release(`${newer.slice(0, -1)}1`));
  startUpdateCheck();
  await vi.advanceTimersByTimeAsync(5000);
  expect(notice()).not.toBeNull();
});

it.each([version, 'v0.0.0', 'unrecognized', `v${newer}-beta.1`])('stays quiet for a current, older or invalid release: %s', async tag => {
  vi.mocked(fetch).mockResolvedValueOnce(release(tag));
  startUpdateCheck();
  await vi.advanceTimersByTimeAsync(5000);
  expect(notice()).toBeNull();
  expect(invoke).not.toHaveBeenCalled();
});

it.each(['offline', 'private', 'timeout'])('silently stops a failed startup check: %s', async failure => {
  if (failure === 'offline') vi.mocked(fetch).mockRejectedValueOnce(new TypeError('Offline'));
  else if (failure === 'private') vi.mocked(fetch).mockResolvedValueOnce(new Response('', { status: 404 }));
  else vi.mocked(fetch).mockImplementationOnce((_url, init) => new Promise((_resolve, reject) => {
    init!.signal!.addEventListener('abort', () => reject(new DOMException('Aborted', 'AbortError')));
  }));
  startUpdateCheck();
  await vi.advanceTimersByTimeAsync(15_000);
  expect(notice()).toBeNull();
  expect(vi.getTimerCount()).toBe(0);
  expect(fetch).toHaveBeenCalledTimes(1);
});

it('waits until the app is visible before showing the notice', async () => {
  const hidden = vi.spyOn(document, 'hidden', 'get').mockReturnValue(true);
  startUpdateCheck();
  await vi.advanceTimersByTimeAsync(5000);
  expect(notice()).toBeNull();
  hidden.mockReturnValue(false);
  document.dispatchEvent(new Event('visibilitychange'));
  expect(notice()).not.toBeNull();
  document.dispatchEvent(new Event('visibilitychange'));
  expect(document.querySelectorAll('.app-update-notice')).toHaveLength(1);
});

it('allows retry if opening the download page fails', async () => {
  vi.mocked(invoke).mockRejectedValueOnce(new Error('Opener failed'));
  startUpdateCheck();
  await vi.advanceTimersByTimeAsync(5000);
  const download = notice()!.querySelector('button')!;
  download.click();
  await vi.advanceTimersByTimeAsync(0);
  expect(notice()?.textContent).toContain('无法打开 GitHub 链接。');
  expect(download.disabled).toBe(false);
  expect(localStorage.getItem('qingyu.update.dismissed')).toBeNull();
  download.click();
  await vi.advanceTimersByTimeAsync(0);
  expect(notice()).toBeNull();
});

it('can show and dismiss the notice when local storage is unavailable', async () => {
  vi.spyOn(Storage.prototype, 'getItem').mockImplementation(() => { throw new Error('Storage unavailable'); });
  vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => { throw new Error('Storage unavailable'); });
  startUpdateCheck();
  await vi.advanceTimersByTimeAsync(5000);
  notice()!.querySelectorAll('button')[1].click();
  expect(notice()).toBeNull();
});
