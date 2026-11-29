import { describe, expect, it } from 'vitest';
import { collectShareableFolders, formatSharedContent, resolveShareFolderId } from '../src/share-inbox';

describe('formatSharedContent', () => {
  it('formats plain text and link into a memo without duplicating url', () => {
    const withSeparateUrl = formatSharedContent({
      id: '1',
      target: 'memo',
      text: '这个观点很有意思',
      url: 'https://example.com/post',
      createdAt: 1_700_000_000_000,
    });
    expect(withSeparateUrl).toEqual({
      target: 'memo',
      title: '',
      source: '这个观点很有意思\n\nhttps://example.com/post',
    });

    const withInlineUrl = formatSharedContent({
      id: '2',
      target: 'memo',
      text: '看看这篇 https://example.com/post 写得不错',
      url: 'https://example.com/post',
      createdAt: 1_700_000_000_000,
    });
    expect(withInlineUrl).toEqual({
      target: 'memo',
      title: '',
      source: '看看这篇 https://example.com/post 写得不错',
    });
  });

  it('formats url-only share with page title as markdown link for memo', () => {
    const result = formatSharedContent({
      id: '3',
      target: 'memo',
      title: 'SwiftUI [Notes]',
      text: '',
      url: 'https://example.com/swiftui',
      createdAt: 1_700_000_000_000,
    });
    expect(result).toEqual({
      target: 'memo',
      title: '',
      source: '[SwiftUI \\[Notes\\]](https://example.com/swiftui)',
    });
  });

  it('formats note with heading, body and url', () => {
    const result = formatSharedContent({
      id: '4',
      target: 'note',
      title: '好文章摘录',
      text: '第一段想法',
      url: 'https://example.com/article',
      createdAt: 1_700_000_000_000,
    });
    expect(result).toEqual({
      target: 'note',
      title: '好文章摘录',
      source: '# 好文章摘录\n\n第一段想法\n\nhttps://example.com/article',
    });
  });

  it('does not add duplicate heading when note body already starts with one', () => {
    const result = formatSharedContent({
      id: '5',
      target: 'note',
      title: '原标题',
      text: '# 自定义标题\n\n正文内容',
      createdAt: 1_700_000_000_000,
    });
    expect(result).toEqual({
      target: 'note',
      title: '原标题',
      source: '# 自定义标题\n\n正文内容',
    });
  });

  it('returns null for completely empty payloads', () => {
    expect(formatSharedContent({
      id: '6',
      target: 'memo',
      text: '   \n  ',
      url: '   ',
      title: '',
      createdAt: 0,
    })).toBeNull();
  });
});

describe('shareable folders', () => {
  const folders = [
    { id: 'default', name: '全部笔记' },
    { id: 'memo-id', name: '随记', path: '随记' },
    { id: 'work', name: '工作', path: '工作' },
    { id: 'work-sub', name: '项目', path: '工作/项目' },
  ];

  it('excludes memo folder and labels root folder clearly', () => {
    expect(collectShareableFolders(folders, '笔记库顶层')).toEqual([
      { id: 'default', name: '笔记库顶层' },
      { id: 'work', name: '工作', path: '工作' },
      { id: 'work-sub', name: '工作/项目', path: '工作/项目' },
    ]);
  });

  it('resolves valid folder id and falls back to default when missing or memo', () => {
    expect(resolveShareFolderId('work-sub', folders)).toBe('work-sub');
    expect(resolveShareFolderId('memo-id', folders)).toBe('default');
    expect(resolveShareFolderId('deleted', folders)).toBe('default');
    expect(resolveShareFolderId(undefined, folders)).toBe('default');
  });
});
