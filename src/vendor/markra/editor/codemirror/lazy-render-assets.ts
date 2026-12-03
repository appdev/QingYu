import { StateEffect } from "@codemirror/state";
import { ViewPlugin, type EditorView } from "@codemirror/view";
import { onMarkraCodeHighlightReady } from "../code-support.ts";
import { onMarkraMathReady } from "../math-render.ts";

/** KaTeX 或高亮库按需加载完成，公式、代码块和表格需要重画。 */
export const renderAssetsLoaded = StateEffect.define<null>();

function notify(view: EditorView) {
  let destroyed = false;
  const refresh = () => {
    if (destroyed) return;
    // 输入法组字时重建块装饰会打断组字，等组完再画。
    if (view.compositionStarted) { setTimeout(refresh, 100); return; }
    view.dispatch({ effects: renderAssetsLoaded.of(null) });
  };
  const unsubscribe = [onMarkraMathReady(refresh), onMarkraCodeHighlightReady(refresh)];
  return {
    destroy() {
      destroyed = true;
      for (const stop of unsubscribe) stop();
    },
  };
}

export const renderAssetsRefresh = ViewPlugin.define(notify);

export function hasRenderAssetsLoaded(transactions: readonly { effects: readonly StateEffect<unknown>[] }[]) {
  return transactions.some((transaction) => transaction.effects.some((effect) => effect.is(renderAssetsLoaded)));
}
