// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest';
import { bounce, canAnimate, fadeDuration, reducedMotion, springEasing } from '../src/motion';

const stubReduced = (reduced: boolean) =>
  vi.stubGlobal('matchMedia', (query: string) => ({ matches: reduced && query.includes('reduce'), addEventListener() {}, removeEventListener() {} }));

afterEach(() => { vi.unstubAllGlobals(); vi.useRealTimers(); document.body.replaceChildren(); });

it('reads the reduced motion preference and survives a window without matchMedia', () => {
  stubReduced(true);
  expect(reducedMotion()).toBe(true);
  stubReduced(false);
  expect(reducedMotion()).toBe(false);
  expect(reducedMotion({} as Window & typeof globalThis)).toBe(false);
  expect(reducedMotion(null)).toBe(false);
});

it('only lets elements with Web Animations move, and not under reduced motion', () => {
  const box = document.body.appendChild(document.createElement('div'));
  stubReduced(false);
  expect(canAnimate(box)).toBe(false); // jsdom 没有 Element.animate
  box.animate = vi.fn() as unknown as Element['animate'];
  expect(canAnimate(box)).toBe(true);
  stubReduced(true);
  expect(canAnimate(box)).toBe(false);
  expect(canAnimate(null)).toBe(false);
});

it('caps fades at 90ms under reduced motion instead of dropping them', () => {
  expect(fadeDuration(200, false)).toBe(200);
  expect(fadeDuration(200, true)).toBe(90);
  expect(fadeDuration(60, true)).toBe(60);
});

it('samples a spring into a linear() curve that starts at 0 and lands on 1', () => {
  const values = (easing: string) => easing.slice('linear('.length, -1).split(', ').map(Number);

  const bouncy = springEasing(0.36, 0.72);
  const points = values(bouncy.easing);
  expect(points).toHaveLength(41);
  expect(points[0]).toBe(0);
  expect(points.at(-1)).toBe(1);
  expect(Math.max(...points)).toBeGreaterThan(1); // 阻尼比小于 1 会轻微回弹
  expect(bouncy.duration).toBeGreaterThan(300);
  expect(bouncy.duration).toBeLessThan(600);

  // 阻尼比到 1 以后不回弹，也不会除以零。
  const calm = springEasing(0.3, 1);
  const calmPoints = values(calm.easing);
  expect(calmPoints.every(Number.isFinite)).toBe(true);
  expect(Math.max(...calmPoints)).toBeLessThanOrEqual(1);
  expect(calm.duration).toBeGreaterThan(0);
});

it('bounces by kicking a spring, continues from the current size when kicked again, and ends clean', () => {
  stubReduced(false);
  let now = 0;
  const frames: FrameRequestCallback[] = [];
  vi.stubGlobal('requestAnimationFrame', (callback: FrameRequestCallback) => frames.push(callback));
  vi.spyOn(performance, 'now').mockImplementation(() => now);
  const tick = (ms: number) => { now += ms; const batch = frames.splice(0); for (const frame of batch) frame(now); };

  const icon = document.body.appendChild(document.createElement('span'));
  icon.animate = vi.fn() as unknown as Element['animate'];
  bounce(icon);
  tick(16); tick(16); tick(16);
  const first = Number(icon.style.scale);
  expect(first).toBeGreaterThan(1);

  // 弹到一半再触发一次：接着当前大小继续放大，而不是跳回 1 重来。
  bounce(icon);
  tick(16);
  expect(Number(icon.style.scale)).toBeGreaterThan(first);

  for (let i = 0; i < 200 && frames.length; i++) tick(16);
  expect(icon.style.scale).toBe('');
});

it('does not bounce under reduced motion', () => {
  stubReduced(true);
  const icon = document.body.appendChild(document.createElement('span'));
  icon.animate = vi.fn() as unknown as Element['animate'];
  bounce(icon);
  expect(icon.style.scale).toBe('');
});
