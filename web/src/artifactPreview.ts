export type ArtifactPreviewKind =
  | 'html'
  | 'markdown'
  | 'image'
  | 'video'
  | 'audio'
  | 'pdf'
  | 'text';

const IMAGE_EXT = new Set(['png', 'jpg', 'jpeg', 'gif', 'webp', 'svg', 'bmp', 'avif']);
const VIDEO_EXT = new Set(['mp4', 'm4v', 'webm', 'ogv', 'mov']);
const AUDIO_EXT = new Set(['mp3', 'wav', 'ogg', 'oga', 'm4a', 'aac', 'flac']);
const MARKDOWN_EXT = new Set(['md', 'markdown', 'mdown', 'mkd']);

export function artifactExtension(path?: string | null): string {
  const clean = String(path || '').split(/[?#]/)[0].trim();
  const file = clean.split(/[\\/]/).pop() || '';
  const idx = file.lastIndexOf('.');
  if (idx <= 0 || idx === file.length - 1) return '';
  return file.slice(idx + 1).toLowerCase();
}

export function artifactPreviewKind(kind?: string | null, path?: string | null): ArtifactPreviewKind {
  const k = String(kind || '').trim().toLowerCase();
  const ext = artifactExtension(path);
  if (k === 'html' || k === 'htm' || ext === 'html' || ext === 'htm') return 'html';
  if (k === 'markdown' || k === 'md' || MARKDOWN_EXT.has(ext)) return 'markdown';
  if (k === 'pdf' || ext === 'pdf') return 'pdf';
  if (k === 'image' || k === 'img' || IMAGE_EXT.has(ext)) return 'image';
  if (k === 'video' || VIDEO_EXT.has(ext)) return 'video';
  if (k === 'audio' || AUDIO_EXT.has(ext)) return 'audio';
  return 'text';
}

export function artifactRawUrl(projectId: string, artifactId: string): string {
  return `/api/projects/${encodeURIComponent(projectId)}/artifacts/${encodeURIComponent(artifactId)}/raw`;
}

export type ArtifactOpenAction = 'open' | 'reveal' | 'folder' | 'workspace';

export function artifactOpenUrl(projectId: string, artifactId: string): string {
  return `/api/projects/${encodeURIComponent(projectId)}/artifacts/${encodeURIComponent(artifactId)}/open`;
}

export function projectWorkspaceOpenUrl(projectId: string): string {
  return `/api/projects/${encodeURIComponent(projectId)}/workspace/open`;
}

/** 项目工作区内相对路径文件的读取地址（用于文档内图片、相对链接与新窗口预览）。 */
export function workspaceFileUrl(projectId: string, path: string): string {
  return `/api/projects/${encodeURIComponent(projectId)}/workspace/file?path=${encodeURIComponent(path)}`;
}

/** 判断路径是否为可直接在网页中显示的图片文件。 */
export function isImageFilePath(path?: string | null): boolean {
  return IMAGE_EXT.has(artifactExtension(path));
}

/**
 * 把 Markdown 中的相对链接解析为相对项目工作区根目录的路径。
 * 例如 basePath = "output/qa/report.md"、target = "../images/a.png"
 * => "output/images/a.png"。
 */
export function resolveWorkspacePath(basePath: string | null | undefined, target: string): string | null {
  let raw = String(target || '').trim();
  if (!raw) return null;
  if (raw.startsWith('<') && raw.endsWith('>')) raw = raw.slice(1, -1).trim();
  // 去掉可选的 Markdown 链接标题： "a.png \"标题\""
  const titleCut = raw.search(/\s+["']/);
  if (titleCut > 0) raw = raw.slice(0, titleCut).trim();
  raw = raw.split(/[?#]/)[0].trim();
  if (!raw) return null;
  try {
    raw = decodeURIComponent(raw);
  } catch {
    /* 保留原始路径 */
  }
  if (/^[a-z][a-z0-9+.-]*:/i.test(raw)) return null; // http/https/mailto/data 等外部协议
  if (raw.startsWith('//')) return null;

  const baseDir = raw.startsWith('/')
    ? []
    : String(basePath || '')
        .replace(/\\/g, '/')
        .split('/')
        .slice(0, -1)
        .filter(Boolean);
  const parts = [...baseDir];
  for (const segment of raw.replace(/\\/g, '/').split('/')) {
    if (!segment || segment === '.') continue;
    if (segment === '..') {
      if (parts.length === 0) return null; // 拒绝越出工作区
      parts.pop();
      continue;
    }
    parts.push(segment);
  }
  if (parts.length === 0) return null;
  return parts.join('/');
}
