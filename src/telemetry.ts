import { version } from '../package.json';
import { interfaceLanguage, mobile, native, preferences } from './preferences';
import { isServerLibrary } from './server-library';

export const TELEMETRY_ENDPOINT = 'https://nom.telemetrydeck.com/v2/';
export const DEFAULT_TELEMETRY_APP_ID = '';
const USER_STORAGE_KEY = 'qingyu.telemetry.user';

export type TelemetryPayload = Record<string, string>;

export interface TelemetryOptions {
  appID?: string;
  endpoint?: string;
  isTestMode?: boolean;
  enabled?: () => boolean;
  fetch?: typeof globalThis.fetch;
  storage?: Pick<Storage, 'getItem' | 'setItem'> | null;
  systemPayload?: () => TelemetryPayload;
}

function randomId(): string {
  if (typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function') return crypto.randomUUID();
  return `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 12)}`;
}

async function sha256Hex(input: string): Promise<string> {
  if (typeof crypto !== 'undefined' && crypto.subtle && typeof TextEncoder !== 'undefined') {
    const data = new TextEncoder().encode(input);
    const digest = await crypto.subtle.digest('SHA-256', data);
    return Array.from(new Uint8Array(digest), b => b.toString(16).padStart(2, '0')).join('');
  }
  // Fallback deterministic 64-char hex digest when Web Crypto subtle is unavailable (e.g. non-secure HTTP dev).
  let h1 = 0x811c9dc5;
  let h2 = 0x9e3779b9;
  for (let i = 0; i < input.length; i++) {
    const ch = input.charCodeAt(i);
    h1 = Math.imul(h1 ^ ch, 0x01000193) >>> 0;
    h2 = Math.imul(h2 ^ (ch + i), 0x85ebca6b) >>> 0;
  }
  return `${h1.toString(16).padStart(8, '0')}${h2.toString(16).padStart(8, '0')}`.repeat(4);
}

export function detectOperatingSystem(userAgent = navigator.userAgent, platform = navigator.platform): string {
  if (/iPhone|iPad|iPod/i.test(userAgent) || (platform === 'MacIntel' && navigator.maxTouchPoints > 1)) return 'iOS';
  if (/Android/i.test(userAgent)) return 'Android';
  if (/Mac/i.test(platform) || /Mac OS X/i.test(userAgent)) return 'macOS';
  if (/Win/i.test(platform) || /Windows/i.test(userAgent)) return 'Windows';
  if (/Linux/i.test(platform) || /Linux/i.test(userAgent)) return 'Linux';
  return 'Web';
}

function defaultSystemPayload(): TelemetryPayload {
  return {
    'TelemetryDeck.AppInfo.version': version,
    'TelemetryDeck.Device.operatingSystem': detectOperatingSystem(),
    'TelemetryDeck.RunContext.locale': interfaceLanguage(),
    'TelemetryDeck.SDK.name': 'qingyu-web',
    'TelemetryDeck.SDK.version': version,
    'qingyu.runtime': native ? 'app' : isServerLibrary() ? 'web-server' : 'web',
    'qingyu.formFactor': mobile ? 'mobile' : 'desktop',
  };
}

export function createTelemetry(options: TelemetryOptions = {}) {
  const appID = options.appID ?? DEFAULT_TELEMETRY_APP_ID;
  const endpoint = options.endpoint ?? TELEMETRY_ENDPOINT;
  const isTestMode = options.isTestMode ?? false;
  const isEnabled = options.enabled ?? (() => preferences.value.telemetry);
  const fetchFn = options.fetch ?? (typeof globalThis.fetch === 'function' ? globalThis.fetch.bind(globalThis) : undefined);
  const storage = options.storage === undefined ? (typeof localStorage !== 'undefined' ? localStorage : null) : options.storage;
  const systemPayload = options.systemPayload ?? defaultSystemPayload;

  const sessionID = randomId();
  let cachedUserHash: Promise<string> | undefined;

  function getClientUser(): Promise<string> {
    if (cachedUserHash) return cachedUserHash;
    let raw = '';
    try {
      raw = storage?.getItem(USER_STORAGE_KEY) ?? '';
      if (!raw) {
        raw = randomId();
        storage?.setItem(USER_STORAGE_KEY, raw);
      }
    } catch {
      raw = randomId();
    }
    cachedUserHash = sha256Hex(`${appID}:${raw}`);
    return cachedUserHash;
  }

  async function track(type: string, extra?: TelemetryPayload): Promise<boolean> {
    if (!appID || !type || !fetchFn || !isEnabled()) return false;
    try {
      const clientUser = await getClientUser();
      const payload: TelemetryPayload = { ...systemPayload(), ...extra };
      const body = JSON.stringify([{
        appID,
        clientUser,
        sessionID,
        type,
        isTestMode,
        payload,
      }]);
      const response = await fetchFn(endpoint, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json; charset=utf-8' },
        body,
        keepalive: true,
      });
      return response.ok;
    } catch {
      return false;
    }
  }

  return { track, sessionID };
}

const env = import.meta.env;
const configuredAppID = (env?.VITE_TELEMETRYDECK_APP_ID as string | undefined) || DEFAULT_TELEMETRY_APP_ID;
const defaultClient = createTelemetry({
  appID: configuredAppID,
  isTestMode: Boolean(env?.DEV),
  enabled: () => env?.MODE !== 'test' && preferences.value.telemetry,
});

/**
 * Send an anonymous TelemetryDeck event.
 * Never throws and silently no-ops when disabled or offline.
 */
export function trackEvent(type: string, payload?: TelemetryPayload): void {
  void defaultClient.track(type, payload);
}
