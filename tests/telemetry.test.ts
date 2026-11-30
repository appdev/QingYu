// @vitest-environment jsdom
import { describe, expect, it, vi } from 'vitest';
vi.hoisted(() => { vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener() {} })); });
import { createTelemetry, DEFAULT_TELEMETRY_APP_ID, TELEMETRY_ENDPOINT } from '../src/telemetry';

const TEST_APP_ID = '00000000-0000-4000-8000-000000000001';

function memoryStorage() {
  const data = new Map<string, string>();
  return {
    getItem: (key: string) => data.get(key) ?? null,
    setItem: (key: string, value: string) => { data.set(key, value); },
  };
}

describe('TelemetryDeck anonymous analytics', () => {
  it('defaults to empty appID and skips sending when unconfigured', async () => {
    expect(DEFAULT_TELEMETRY_APP_ID).toBe('');
    const fetchMock = vi.fn().mockResolvedValue({ ok: true });
    const client = createTelemetry({
      fetch: fetchMock as unknown as typeof fetch,
      storage: memoryStorage(),
      enabled: () => true,
      systemPayload: () => ({}),
    });

    const ok = await client.track('app.launched');
    expect(ok).toBe(false);
    expect(fetchMock).not.toHaveBeenCalled();
  });

  it('sends a v2 signal with hashed anonymous clientUser and custom payload', async () => {
    const fetchMock = vi.fn().mockResolvedValue({ ok: true });
    const storage = memoryStorage();
    const client = createTelemetry({
      appID: TEST_APP_ID,
      fetch: fetchMock as unknown as typeof fetch,
      storage,
      enabled: () => true,
      isTestMode: true,
      systemPayload: () => ({
        'TelemetryDeck.AppInfo.version': '0.1.7',
        'TelemetryDeck.Device.operatingSystem': 'macOS',
      }),
    });

    const ok = await client.track('app.launched', { theme: 'default' });

    expect(ok).toBe(true);
    expect(fetchMock).toHaveBeenCalledTimes(1);
    const [url, init] = fetchMock.mock.calls[0];
    expect(url).toBe(TELEMETRY_ENDPOINT);
    expect(init.method).toBe('POST');
    expect(init.headers).toEqual({ 'Content-Type': 'application/json; charset=utf-8' });
    expect(init.keepalive).toBe(true);

    const signals = JSON.parse(init.body as string);
    expect(signals).toHaveLength(1);
    expect(signals[0].appID).toBe(TEST_APP_ID);
    expect(signals[0].type).toBe('app.launched');
    expect(signals[0].sessionID).toBe(client.sessionID);
    expect(signals[0].isTestMode).toBe(true);
    expect(signals[0].clientUser).toMatch(/^[a-f0-9]{64}$/);
    expect(signals[0].payload).toEqual({
      'TelemetryDeck.AppInfo.version': '0.1.7',
      'TelemetryDeck.Device.operatingSystem': 'macOS',
      theme: 'default',
    });
  });

  it('keeps the same hashed clientUser across events in the same storage', async () => {
    const fetchMock = vi.fn().mockResolvedValue({ ok: true });
    const storage = memoryStorage();
    const first = createTelemetry({ appID: TEST_APP_ID, fetch: fetchMock as unknown as typeof fetch, storage, enabled: () => true, systemPayload: () => ({}) });
    const second = createTelemetry({ appID: TEST_APP_ID, fetch: fetchMock as unknown as typeof fetch, storage, enabled: () => true, systemPayload: () => ({}) });

    await first.track('app.launched');
    await second.track('feature.note.created');

    const user1 = JSON.parse(fetchMock.mock.calls[0][1].body as string)[0].clientUser;
    const user2 = JSON.parse(fetchMock.mock.calls[1][1].body as string)[0].clientUser;
    expect(user1).toBe(user2);
    expect(user1).not.toBe(storage.getItem('qingyu.telemetry.user'));
  });

  it('does not send requests when telemetry is disabled', async () => {
    const fetchMock = vi.fn().mockResolvedValue({ ok: true });
    const client = createTelemetry({
      appID: TEST_APP_ID,
      fetch: fetchMock as unknown as typeof fetch,
      storage: memoryStorage(),
      enabled: () => false,
      systemPayload: () => ({}),
    });

    const ok = await client.track('app.launched');
    expect(ok).toBe(false);
    expect(fetchMock).not.toHaveBeenCalled();
  });

  it('silently swallows network errors', async () => {
    const fetchMock = vi.fn().mockRejectedValue(new Error('offline'));
    const client = createTelemetry({
      appID: TEST_APP_ID,
      fetch: fetchMock as unknown as typeof fetch,
      storage: memoryStorage(),
      enabled: () => true,
      systemPayload: () => ({}),
    });

    await expect(client.track('app.launched')).resolves.toBe(false);
  });
});
