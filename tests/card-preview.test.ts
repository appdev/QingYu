import { describe, expect, it } from 'vitest';
import fixture from './fixtures/card-preview.json';
import { notePreview } from '../src/card-preview';
import { boundedText, noteText, PREVIEW_SCAN_BYTES } from '../src/document-text';

describe('card preview', () => {
  // 与 Rust 端 card_preview::tests::matches_shared_fixture 共用同一份用例。
  it.each(fixture.map(entry => [entry.name, entry] as const))('matches the Rust output for %s', (_name, entry) => {
    expect(JSON.parse(JSON.stringify(notePreview(entry.source)))).toEqual(entry.expected);
  });

  it('cuts text on a UTF-8 character boundary', () => {
    expect(boundedText('a轻羽', 2)).toBe('a');
    expect(boundedText('a轻羽', 4)).toBe('a轻');
    expect(boundedText('a😀b', 4)).toBe('a');
    expect(boundedText('a😀b', 5)).toBe('a😀');
  });

  it('only scans the first 32 KiB', () => {
    const source = `开头\n${'x'.repeat(PREVIEW_SCAN_BYTES)}\n![](late.png)\n# 末尾标题\n`;
    const preview = notePreview(source);
    expect(preview.images).toBeUndefined();
    expect(preview.blocks.some(block => block.kind === 'heading')).toBe(false);
  });

  it('keeps list titles within the scan limit', () => {
    expect(noteText(`${'\n'.repeat(PREVIEW_SCAN_BYTES)}标题`, '').title).toBe('');
  });
});
