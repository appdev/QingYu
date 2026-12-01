import { invoke } from '@tauri-apps/api/core';
import { version } from '../package.json';
import { formatLabel, translatedLabel } from './ui-language';

export const githubRepo = 'appdev/QingYu';
const stableReleaseTag = /^v?(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/;
const dismissedKey = 'qingyu.update.dismissed';

export async function checkForUpdate() {
  const request = new AbortController();
  const timeout = window.setTimeout(() => request.abort(), 10_000);
  try {
    const response = await fetch(`https://api.github.com/repos/${githubRepo}/releases/latest`, {
      cache: 'no-cache', signal: request.signal,
    });
    if (!response.ok) throw new Error(`GitHub returned ${response.status}`);
    const { tag_name: tag } = await response.json();
    const latest = typeof tag === 'string' ? stableReleaseTag.exec(tag) : null;
    const current = stableReleaseTag.exec(version);
    if (!latest || !current) throw new Error('Invalid release version');
    const difference = latest.slice(1).map((part, index) => BigInt(part) - BigInt(current[index + 1])).find(part => part !== 0n);
    return difference !== undefined && difference > 0n ? latest[0].replace(/^v/, '') : undefined;
  } finally {
    window.clearTimeout(timeout);
  }
}

export function startUpdateCheck() {
  window.setTimeout(async () => {
    try {
      const update = await checkForUpdate();
      if (!update) return;
      try { if (localStorage.getItem(dismissedKey) === update) return; } catch { /* Storage may be unavailable. */ }
      const show = () => {
        if (document.hidden) return;
        document.removeEventListener('visibilitychange', show);
        const notice = document.createElement('div');
        notice.className = 'editor-history-notice app-update-notice';
        const label = document.createElement('span');
        label.role = 'status'; label.ariaLive = 'polite';
        label.textContent = formatLabel('发现新版本 {version}', { version: update });
        const download = document.createElement('button');
        download.type = 'button'; download.className = 'button quiet-button';
        download.textContent = translatedLabel('前往下载');
        const close = document.createElement('button');
        close.type = 'button'; close.className = 'button quiet-button';
        close.textContent = translatedLabel('关闭');
        const dismiss = () => {
          try { localStorage.setItem(dismissedKey, update); } catch { /* Still dismiss for this launch. */ }
          notice.remove();
        };
        close.onclick = dismiss;
        download.onclick = async () => {
          download.disabled = true;
          try {
            await invoke('plugin:opener|open_url', { url: `https://github.com/${githubRepo}/releases/latest` });
            dismiss();
          } catch {
            label.textContent = translatedLabel('无法打开 GitHub 链接。');
          } finally { download.disabled = false; }
        };
        notice.append(label, download, close);
        document.body.append(notice);
      };
      if (document.hidden) document.addEventListener('visibilitychange', show);
      else show();
    } catch { /* Startup checks must not interrupt writing, including when offline. */ }
  }, 5000);
}
