#!/usr/bin/env node
// DOMO 一键启动脚本：确保前端与服务端可执行文件已构建，然后启动本地服务并打开浏览器。
// 用法：node run.mjs
// 环境变量：DOMO_PORT（默认 4310）、DOMO_DATA_DIR（默认 ./data）、DOMO_NO_OPEN=1 不自动打开浏览器
import { spawn, spawnSync } from 'node:child_process';
import { existsSync, statSync, mkdirSync, readdirSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = dirname(fileURLToPath(import.meta.url));
const webDir = join(root, 'web');
const serverDir = join(root, 'server');
const isWin = process.platform === 'win32';
const exeName = isWin ? 'domo-server.exe' : 'domo-server';

function run(cmd, args, cwd) {
  console.log(`\n$ ${cmd} ${args.join(' ')}  (${cwd})`);
  const res = spawnSync(cmd, args, { cwd, stdio: 'inherit', shell: isWin });
  if (res.status !== 0) {
    console.error(`命令失败（退出码 ${res.status ?? 'unknown'}）：${cmd} ${args.join(' ')}`);
    process.exit(res.status ?? 1);
  }
}

// 递归取目录/文件中最新的修改时间；忽略构建产物与依赖目录。
function newestMtime(target, ignoreNames = new Set()) {
  if (!existsSync(target)) return 0;
  const info = statSync(target);
  if (!info.isDirectory()) return info.mtimeMs;
  let newest = 0;
  for (const entry of readdirSync(target, { withFileTypes: true })) {
    if (ignoreNames.has(entry.name)) continue;
    const childNewest = newestMtime(join(target, entry.name), ignoreNames);
    if (childNewest > newest) newest = childNewest;
  }
  return newest;
}

// 1) 前端构建产物：缺失或任何前端源码/配置比产物新时重新构建。
const webIndex = join(webDir, 'dist', 'index.html');
const newestWebSrc = newestMtime(webDir, new Set(['node_modules', 'dist']));
const needsWebBuild = !existsSync(webIndex) || statSync(webIndex).mtimeMs < newestWebSrc;
if (needsWebBuild) {
  console.log(
    existsSync(webIndex)
      ? '前端源码有更新，正在构建 web/ ...'
      : '未找到前端构建产物，正在构建 web/ ...',
  );
  if (!existsSync(join(webDir, 'node_modules'))) {
    run('npm', ['install'], webDir);
  }
  run('npm', ['run', 'build'], webDir);
}

// 2) 服务端可执行文件（优先 release，其次 debug）
const candidates = [
  join(serverDir, 'target', 'release', exeName),
  join(serverDir, 'target', 'debug', exeName),
];
let exe = candidates.find((p) => existsSync(p));
const newestSrc = Math.max(
  newestMtime(join(serverDir, 'src')),
  newestMtime(join(serverDir, 'Cargo.toml')),
  newestMtime(join(serverDir, 'Cargo.lock')),
  newestMtime(join(serverDir, 'build.rs')),
);
if (!exe || statSync(exe).mtimeMs < newestSrc) {
  console.log('正在构建服务端（cargo build --release）...');
  run('cargo', ['build', '--release'], serverDir);
  exe = candidates[0];
}
if (!existsSync(exe)) {
  console.error('未找到 domo-server 可执行文件，请检查 cargo build 输出。');
  process.exit(1);
}

// 3) 启动服务
const port = process.env.DOMO_PORT || '4310';
const dataDir = process.env.DOMO_DATA_DIR
  ? resolve(process.cwd(), process.env.DOMO_DATA_DIR)
  : join(root, 'data');
mkdirSync(dataDir, { recursive: true });

const env = { ...process.env, DOMO_PORT: port, DOMO_DATA_DIR: dataDir };
if (!env.DOMO_WEB_DIST) env.DOMO_WEB_DIST = join(webDir, 'dist');

console.log(`\n启动 DOMO：http://127.0.0.1:${port}  数据目录：${dataDir}`);
console.log('页面会立即就绪；本机 Agent 的发现与握手探测随后在后台异步进行。');
console.log('按 Ctrl+C 停止服务。\n');
const child = spawn(exe, [], { cwd: root, env, stdio: 'inherit' });

if (!process.env.DOMO_NO_OPEN) {
  const url = `http://127.0.0.1:${port}`;
  const openBrowser = () => {
    try {
      if (isWin) spawn('cmd', ['/c', 'start', '', url], { detached: true, stdio: 'ignore' }).unref();
      else if (process.platform === 'darwin') spawn('open', [url], { detached: true, stdio: 'ignore' }).unref();
      else spawn('xdg-open', [url], { detached: true, stdio: 'ignore' }).unref();
    } catch {
      /* 浏览器打不开时忽略，手动访问控制台地址即可 */
    }
  };
  // 首次启动会自动探测本机 Agent，等服务就绪后再打开浏览器，避免打开时连接失败。
  (async () => {
    const deadline = Date.now() + 90000;
    while (Date.now() < deadline) {
      try {
        const res = await fetch(`${url}/api/health`);
        if (res.ok) {
          openBrowser();
          return;
        }
      } catch {
        /* 服务尚未就绪 */
      }
      await new Promise((r) => setTimeout(r, 500));
    }
    openBrowser();
  })();
}

const stop = () => {
  try { child.kill(); } catch { /* ignore */ }
  process.exit(0);
};
process.on('SIGINT', stop);
process.on('SIGTERM', stop);
child.on('exit', (code) => process.exit(code ?? 0));
