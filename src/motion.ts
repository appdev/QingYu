// 界面动效的公共约定：时长档位、缓动、减少动态效果的判断，以及弹簧。
// 弹簧本身用 vendor/liquid-glass/spring.ts，它按解析解逐帧求值，中途改目标时保留当前速度，
// 所以连点、快速悬停进出时动画会就地转向，不会从头再播或互相叠加。
import { createSpring, SPRINGS, springFrom, type Spring, type SpringConfig } from './vendor/liquid-glass/spring';

export { createSpring, SPRINGS, springFrom, type Spring, type SpringConfig };

/** 时长档位（毫秒），和 theme.css 的 --motion-* 一致。悬停离开比进入快，切换和展开略长，淡入淡出最长。 */
export const DURATION = {
  hoverIn: 160,
  hoverOut: 120,
  press: 120,
  switch: 150,
  expand: 180,
  fade: 200,
} as const;

/** 和 CSS 的 `ease` 相同。 */
export const EASE = 'cubic-bezier(0.25, 0.1, 0.25, 1)';

/** 减少动态效果时，淡入淡出和变色最多保留这么久，状态变化还看得出来，但不再有过程感。 */
const REDUCED_FADE = 90;

/** 系统是否要求减少动态效果。编辑器等可能在别的窗口里，传入元素所在的 window。 */
export function reducedMotion(view: (Window & typeof globalThis) | null | undefined = globalThis.window): boolean {
  try { return Boolean(view?.matchMedia?.('(prefers-reduced-motion: reduce)').matches); } catch { return false; }
}

/** 元素能不能做位移、缩放这类动画：要有 Web Animations，且系统没要求减少动态效果。 */
export function canAnimate(element: Element | null | undefined): element is Element {
  if (!element || typeof element.animate !== 'function') return false;
  return !reducedMotion(element.ownerDocument.defaultView);
}

/** 淡入淡出、变色用的时长。减少动态效果时压到 90ms 以内，不直接关掉。 */
export function fadeDuration(ms: number, reduced = reducedMotion()): number {
  return reduced ? Math.min(ms, REDUCED_FADE) : ms;
}

/**
 * 把从 0 弹到 1、初速为 0 的弹簧预先算成 CSS `linear()` 缓动，
 * 交给 Web Animations 在合成线程上跑。参数和 SwiftUI 一样，用响应时间（秒）和阻尼比。
 */
export function springEasing(response: number, dampingFraction: number): { duration: number; easing: string } {
  const w = (2 * Math.PI) / response;
  const z = Math.max(dampingFraction, 0.01);
  // 振幅衰减到 0.2% 算落定。阻尼比到 1 以后按临界阻尼算，曲线不再回弹。
  const seconds = z < 1 ? Math.log(500) / (z * w) : 8.45 / w;
  const wd = z < 1 ? w * Math.sqrt(1 - z * z) : 0;
  const points: string[] = [];
  for (let i = 0; i <= 40; i++) {
    const t = (seconds * i) / 40;
    const x = z < 1
      ? 1 - Math.exp(-z * w * t) * (Math.cos(wd * t) + ((z * w) / wd) * Math.sin(wd * t))
      : 1 - Math.exp(-w * t) * (1 + w * t);
    points.push(i === 40 ? '1' : x.toFixed(4));
  }
  return { duration: Math.round(seconds * 1000), easing: `linear(${points.join(', ')})` };
}

const bounces = new WeakMap<HTMLElement, Spring>();

/**
 * 让元素就地弹一下，比如东西放进文件夹后，文件夹图标弹一下。
 * 用的是给弹簧一个初速度：连着触发时从当前大小接着弹，不会从头重播。
 * 缩放写在独立的 `scale` 属性上，不影响元素原有的 transform。
 */
export function bounce(element: HTMLElement | null | undefined, velocity = 8): void {
  if (!element || !canAnimate(element)) return;
  let spring = bounces.get(element);
  if (!spring) {
    spring = createSpring(0, SPRINGS.release, value => {
      element.style.scale = Math.abs(value) < 1e-3 ? '' : String(1 + value);
    });
    bounces.set(element, spring);
  }
  spring.impulse(velocity);
}
