import type { ReactNode } from 'react';
import { cx } from '../util';
import {
  isImageFilePath,
  resolveWorkspacePath,
  workspaceFileUrl,
} from '../artifactPreview';

// 轻量 Markdown 渲染（无第三方依赖、不注入 HTML）：
// 支持标题、段落、粗体/斜体/行内代码、围栏代码块、列表、引用、分割线、链接、图片与简单表格。
// 传入 projectId 时，相对链接与图片会解析到项目工作区文件接口，可直接在网页内查看。
const INLINE_RE =
  /(`[^`\n]+`|\*\*[^*\n]+\*\*|__[^_\n]+__|\*[^*\n]+\*|!\[[^\]\n]*\]\([^)\n]+\)|\[[^\]\n]+\]\([^)\n]+\))/g;

interface MarkdownContext {
  projectId?: string;
  basePath?: string;
}

const EXTERNAL_URL_RE = /^(https?:\/\/|mailto:)/i;

function resolveTargetUrl(
  target: string,
  ctx: MarkdownContext,
): { url: string; workspacePath?: string; external?: boolean } | null {
  const raw = target.trim();
  if (!raw) return null;
  if (EXTERNAL_URL_RE.test(raw)) return { url: raw, external: true };
  if (/^[a-z][a-z0-9+.-]*:/i.test(raw)) return null; // 拒绝 javascript:/data: 等协议
  if (!ctx.projectId) return null;
  const resolved = resolveWorkspacePath(ctx.basePath, raw);
  if (!resolved) return null;
  return { url: workspaceFileUrl(ctx.projectId, resolved), workspacePath: resolved };
}

function renderInline(text: string, keyPrefix: string, ctx: MarkdownContext): ReactNode[] {
  const nodes: ReactNode[] = [];
  let last = 0;
  let match: RegExpExecArray | null;
  INLINE_RE.lastIndex = 0;
  let idx = 0;
  while ((match = INLINE_RE.exec(text)) !== null) {
    if (match.index > last) nodes.push(text.slice(last, match.index));
    const token = match[0];
    const key = `${keyPrefix}-${idx++}`;
    if (token.startsWith('`')) {
      nodes.push(
        <code key={key} className="md-inline-code">
          {token.slice(1, -1)}
        </code>,
      );
    } else if (token.startsWith('**') || token.startsWith('__')) {
      nodes.push(<strong key={key}>{token.slice(2, -2)}</strong>);
    } else if (token.startsWith('*')) {
      nodes.push(<em key={key}>{token.slice(1, -1)}</em>);
    } else if (token.startsWith('![')) {
      const m = /^!\[([^\]]*)\]\(([^)\n]+)\)$/.exec(token);
      if (!m) {
        nodes.push(token);
      } else {
        const alt = m[1].trim();
        const resolved = resolveTargetUrl(m[2], ctx);
        const isImage = resolved
          ? resolved.external
            ? /^https?:\/\//i.test(resolved.url)
            : isImageFilePath(resolved.workspacePath || resolved.url)
          : false;
        if (resolved && isImage) {
          nodes.push(
            <a
              key={key}
              className="md-image-link"
              href={resolved.url}
              target="_blank"
              rel="noreferrer noopener"
              title={resolved.workspacePath ? `在工作区中打开 ${resolved.workspacePath}` : undefined}
            >
              <img
                className="md-image"
                src={resolved.url}
                alt={alt || resolved.workspacePath || '图片'}
                loading="lazy"
              />
            </a>,
          );
        } else if (resolved) {
          nodes.push(
            <a key={key} href={resolved.url} target="_blank" rel="noreferrer noopener">
              {alt || m[2].trim()}
            </a>,
          );
        } else {
          nodes.push(token);
        }
      }
    } else if (token.startsWith('[')) {
      const m = /^\[([^\]]+)\]\(([^)\n]+)\)$/.exec(token);
      if (m) {
        const resolved = resolveTargetUrl(m[2], ctx);
        if (resolved) {
          nodes.push(
            <a
              key={key}
              href={resolved.url}
              target="_blank"
              rel="noreferrer noopener"
              title={resolved.workspacePath ? `在工作区中打开 ${resolved.workspacePath}` : undefined}
            >
              {m[1]}
            </a>,
          );
        } else if (m[2].trim().startsWith('#')) {
          nodes.push(
            <a key={key} href={m[2].trim()}>
              {m[1]}
            </a>,
          );
        } else {
          nodes.push(token);
        }
      } else {
        nodes.push(token);
      }
    } else {
      nodes.push(token);
    }
    last = match.index + token.length;
  }
  if (last < text.length) nodes.push(text.slice(last));
  return nodes;
}

function splitRow(line: string): string[] {
  let s = line.trim();
  if (s.startsWith('|')) s = s.slice(1);
  if (s.endsWith('|')) s = s.slice(0, -1);
  return s.split('|').map((c) => c.trim());
}

function isTableSeparator(line: string): boolean {
  const cells = splitRow(line);
  if (cells.length === 0) return false;
  return cells.every((c) => /^:?-{2,}:?$/.test(c.replace(/\s+/g, '')));
}

function renderCode(code: string, lang: string | undefined, key: string): ReactNode {
  return (
    <div key={key} className="md-code-block">
      {lang ? <div className="md-code-lang">{lang}</div> : null}
      <pre>
        <code>{code}</code>
      </pre>
    </div>
  );
}

export function Markdown({
  text,
  className,
  projectId,
  basePath,
}: {
  text?: string | null;
  className?: string;
  projectId?: string;
  basePath?: string;
}) {
  const ctx: MarkdownContext = { projectId, basePath };
  const source = String(text ?? '').replace(/\r\n?/g, '\n');
  if (!source.trim()) return null;

  const lines = source.split('\n');
  const blocks: ReactNode[] = [];
  let i = 0;
  let bIdx = 0;
  const nextKey = (prefix: string) => `${prefix}-${bIdx++}`;

  while (i < lines.length) {
    const line = lines[i];

    // 空行
    if (!line.trim()) {
      i++;
      continue;
    }

    // 围栏代码块
    const fence = /^\s*```(.*)$/.exec(line);
    if (fence) {
      const lang = fence[1].trim();
      const buf: string[] = [];
      i++;
      while (i < lines.length && !/^\s*```\s*$/.test(lines[i])) {
        buf.push(lines[i]);
        i++;
      }
      if (i < lines.length) i++; // 跳过结束围栏
      blocks.push(renderCode(buf.join('\n'), lang || undefined, nextKey('code')));
      continue;
    }

    // 标题
    const heading = /^(#{1,4})\s+(.*)$/.exec(line);
    if (heading) {
      const level = Math.min(heading[1].length + 2, 5); // # -> h3 ... #### -> h5
      const content = renderInline(
        heading[2].replace(/\s+#+\s*$/, ''),
        nextKey('h'),
        ctx,
      );
      blocks.push(
        level === 3 ? (
          <h3 key={nextKey('he')}>{content}</h3>
        ) : level === 4 ? (
          <h4 key={nextKey('he')}>{content}</h4>
        ) : (
          <h5 key={nextKey('he')}>{content}</h5>
        ),
      );
      i++;
      continue;
    }

    // 分割线
    if (/^\s*([-*_])\s*(\1\s*){2,}$/.test(line)) {
      blocks.push(<hr key={nextKey('hr')} />);
      i++;
      continue;
    }

    // 引用块
    if (/^\s*>\s?/.test(line)) {
      const buf: string[] = [];
      while (i < lines.length && /^\s*>\s?/.test(lines[i])) {
        buf.push(lines[i].replace(/^\s*>\s?/, ''));
        i++;
      }
      blocks.push(
        <blockquote key={nextKey('q')}>
          {renderInline(buf.join('\n'), nextKey('qi'), ctx)}
        </blockquote>,
      );
      continue;
    }

    // 表格（表头行 + 分隔行）
    if (line.includes('|') && i + 1 < lines.length && isTableSeparator(lines[i + 1])) {
      const header = splitRow(line);
      const rows: string[][] = [];
      i += 2;
      while (i < lines.length && lines[i].trim() && lines[i].includes('|')) {
        rows.push(splitRow(lines[i]));
        i++;
      }
      const tk = nextKey('t');
      blocks.push(
        <div key={tk} className="md-table-wrap">
          <table>
            <thead>
              <tr>
                {header.map((cell, ci) => (
                  <th key={ci}>{renderInline(cell, `${tk}-h-${ci}`, ctx)}</th>
                ))}
              </tr>
            </thead>
            <tbody>
              {rows.map((row, ri) => (
                <tr key={ri}>
                  {header.map((_, ci) => (
                    <td key={ci}>{renderInline(row[ci] ?? '', `${tk}-${ri}-${ci}`, ctx)}</td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        </div>,
      );
      continue;
    }

    // 无序列表
    if (/^\s*[-*+]\s+/.test(line)) {
      const items: string[] = [];
      while (i < lines.length && /^\s*[-*+]\s+/.test(lines[i])) {
        items.push(lines[i].replace(/^\s*[-*+]\s+/, ''));
        i++;
        // 列表项的续行（非空且不是新列表或其他块）
        while (
          i < lines.length &&
          /^\s{2,}\S/.test(lines[i]) &&
          !/^\s*[-*+]\s+/.test(lines[i]) &&
          !/^\s*\d+[.)]\s+/.test(lines[i])
        ) {
          items[items.length - 1] += `\n${lines[i].trim()}`;
          i++;
        }
      }
      const lk = nextKey('ul');
      blocks.push(
        <ul key={lk}>
          {items.map((it, ii) => (
            <li key={ii}>{renderInline(it, `${lk}-${ii}`, ctx)}</li>
          ))}
        </ul>,
      );
      continue;
    }

    // 有序列表
    if (/^\s*\d+[.)]\s+/.test(line)) {
      const items: string[] = [];
      while (i < lines.length && /^\s*\d+[.)]\s+/.test(lines[i])) {
        items.push(lines[i].replace(/^\s*\d+[.)]\s+/, ''));
        i++;
        while (
          i < lines.length &&
          /^\s{2,}\S/.test(lines[i]) &&
          !/^\s*[-*+]\s+/.test(lines[i]) &&
          !/^\s*\d+[.)]\s+/.test(lines[i])
        ) {
          items[items.length - 1] += `\n${lines[i].trim()}`;
          i++;
        }
      }
      const lk = nextKey('ol');
      blocks.push(
        <ol key={lk}>
          {items.map((it, ii) => (
            <li key={ii}>{renderInline(it, `${lk}-${ii}`, ctx)}</li>
          ))}
        </ol>,
      );
      continue;
    }

    // 普通段落：直到空行或其他块起始
    const buf: string[] = [line];
    i++;
    while (i < lines.length) {
      const cur = lines[i];
      if (!cur.trim()) break;
      if (/^\s*```/.test(cur) || /^#{1,4}\s+/.test(cur) || /^\s*>\s?/.test(cur)) break;
      if (/^\s*[-*+]\s+/.test(cur) || /^\s*\d+[.)]\s+/.test(cur)) break;
      if (/^\s*([-*_])\s*(\1\s*){2,}$/.test(cur)) break;
      if (cur.includes('|') && i + 1 < lines.length && isTableSeparator(lines[i + 1])) break;
      buf.push(cur);
      i++;
    }
    blocks.push(<p key={nextKey('p')}>{renderInline(buf.join('\n'), nextKey('pi'), ctx)}</p>);
  }

  return <div className={cx('md', className)}>{blocks}</div>;
}
