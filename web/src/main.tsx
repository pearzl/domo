import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import App from './App';
import './styles/01-base.css';
import './styles/02-controls.css';
import './styles/03-project-workspace.css';
import './styles/04-chat-messages.css';
import './styles/05-tabs.css';
import './styles/06-management.css';
import './styles/07-preferences-responsive.css';
import './styles/08-agents-domo.css';

const container = document.getElementById('root');
if (!container) {
  throw new Error('未找到 #root 挂载节点');
}

createRoot(container).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
