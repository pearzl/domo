export type ArtifactPreviewKind = 'html' | 'markdown' | 'image' | 'video' | 'text';

const IMAGE_EXT = new Set(['png', 'jpg', 'jpeg', 'gif', 'webp', 'svg', 'bmp', 'avif']);
const VIDEO_EXT = new Set(['mp4', 'm4v', 'webm', 'ogv', 'ogg', 'mov']);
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
  if (k === 'image' || k === 'img' || IMAGE_EXT.has(ext)) return 'image';
  if (k === 'video' || VIDEO_EXT.has(ext)) return 'video';
  return 'text';
}

export function artifactRawUrl(projectId: string, artifactId: string): string {
  return `/api/projects/${encodeURIComponent(projectId)}/artifacts/${encodeURIComponent(artifactId)}/raw`;
}
