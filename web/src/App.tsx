import { useEffect, useMemo, useRef, useState } from 'react';
import { cx, navigate, parseHash } from './util';
import { ToastProvider } from './components/Toast';
import { Icon } from './components/Icon';
import { DomoPage } from './pages/DomoPage';
import { ProjectsPage } from './pages/ProjectsPage';
import { ProjectWorkspacePage } from './pages/ProjectWorkspacePage';
import { TeamsPage } from './pages/TeamsPage';
import { TeamEditorPage } from './pages/TeamEditorPage';
import { AgentsPage } from './pages/AgentsPage';
import { PreferencesPage } from './pages/PreferencesPage';

type SectionKey = 'domo' | 'projects' | 'teams' | 'agents' | 'preferences';

const NAV_ITEMS: Array<{ key: SectionKey; label: string; icon: string; href: string }> = [
  { key: 'domo', label: 'Domo 助理', icon: 'sparkles', href: '#/domo' },
  { key: 'projects', label: '项目', icon: 'folder', href: '#/projects' },
  { key: 'teams', label: '团队与角色', icon: 'users', href: '#/teams' },
  { key: 'agents', label: 'Agent 接入', icon: 'terminal', href: '#/agents' },
  { key: 'preferences', label: '偏好与记忆', icon: 'sparkles', href: '#/preferences' },
];

function useHashPath(): string {
  const [path, setPath] = useState<string>(() => parseHash(window.location.hash));
  useEffect(() => {
    const onChange = () => setPath(parseHash(window.location.hash));
    window.addEventListener('hashchange', onChange);
    return () => window.removeEventListener('hashchange', onChange);
  }, []);
  return path;
}

function safeDecode(seg: string): string {
  try {
    return decodeURIComponent(seg);
  } catch {
    return seg;
  }
}

function BrandLogo() {
  return (
    <span className="brand-mark" aria-hidden="true">
      <svg width="22" height="22" viewBox="0 0 32 32" fill="none">
        <path
          d="M8 7h7c5.6 0 9.2 3.6 9.2 9S20.6 25 15 25H8z"
          stroke="white"
          strokeWidth="3.2"
          strokeLinejoin="round"
        />
        <circle cx="23.4" cy="8.6" r="2.3" fill="white" fillOpacity="0.9" />
      </svg>
    </span>
  );
}

export default function App() {
  const path = useHashPath();
  const mainRef = useRef<HTMLElement>(null);

  const { section, node } = useMemo(() => {
    const clean = path.split('?')[0].split('#')[0];
    const segments = clean.split('/').filter(Boolean).map(safeDecode);
    const head = segments[0] || 'projects';

    if (!segments[0]) {
      return {
        section: 'projects' as SectionKey,
        node: <ProjectsPage />,
      };
    }

    if (head === 'domo') {
      return { section: 'domo' as SectionKey, node: <DomoPage /> };
    }

    if (head === 'projects') {
      if (segments[1]) {
        return {
          section: 'projects' as SectionKey,
          node: <ProjectWorkspacePage key={segments[1]} projectId={segments[1]} />,
        };
      }
      return { section: 'projects' as SectionKey, node: <ProjectsPage /> };
    }

    if (head === 'teams') {
      if (!segments[1]) {
        return { section: 'teams' as SectionKey, node: <TeamsPage /> };
      }
      const teamId = segments[1] === 'new' ? undefined : segments[1];
      return {
        section: 'teams' as SectionKey,
        node: <TeamEditorPage key={teamId || 'new'} teamId={teamId} />,
      };
    }

    if (head === 'agents') {
      return { section: 'agents' as SectionKey, node: <AgentsPage /> };
    }

    if (head === 'preferences') {
      return { section: 'preferences' as SectionKey, node: <PreferencesPage /> };
    }

    return {
      section: 'projects' as SectionKey,
      node: (
        <div className="page">
          <div className="error-page card">
            <div className="error-page-icon">
              <Icon name="alert" size={26} />
            </div>
            <h2>页面不存在</h2>
            <p className="muted">你访问的地址没有对应的页面。</p>
            <button type="button" className="btn btn-primary" onClick={() => navigate('/projects')}>
              返回项目列表
            </button>
          </div>
        </div>
      ),
    };
  }, [path]);

  // 空 hash 规范化为 #/projects
  useEffect(() => {
    if (!window.location.hash || window.location.hash === '#' || window.location.hash === '#/') {
      navigate('/projects', { replace: true });
    }
  }, []);

  // 路由切换时回到顶部
  useEffect(() => {
    mainRef.current?.scrollTo({ top: 0, left: 0 });
  }, [path]);

  return (
    <ToastProvider>
      <div className="app">
        <aside className="sidebar" aria-label="主导航">
          <a className="brand" href="#/projects" aria-label="DOMO 首页">
            <BrandLogo />
            <span className="brand-text">
              <span className="brand-name">DOMO</span>
              <span className="brand-sub">AI 团队工作空间</span>
            </span>
          </a>

          <nav className="nav" aria-label="功能导航">
            <div className="nav-label">工作空间</div>
            {NAV_ITEMS.map((item) => (
              <a
                key={item.key}
                href={item.href}
                className={cx('nav-item', section === item.key && 'is-active')}
                aria-current={section === item.key ? 'page' : undefined}
                title={item.label}
              >
                <span className="nav-icon">
                  <Icon name={item.icon} size={18} />
                </span>
                <span className="nav-text">{item.label}</span>
              </a>
            ))}
          </nav>

          <div className="sidebar-spacer" />

          <div className="sidebar-note" title="DOMO 在本机运行，项目与团队数据保存在本机">
            <span className="sidebar-note-dot" />
            <span className="sidebar-note-text">本地运行 · 数据保存在本机</span>
          </div>
        </aside>

        <main className="main" ref={mainRef} id="main">
          {node}
        </main>
      </div>
    </ToastProvider>
  );
}
