import { useState } from 'react';
import { RoomWorkspace } from './RoomWorkspace';
import { NetworkWorkspace } from './NetworkWorkspace';
import { PlanningWorkspace } from './PlanningWorkspace';
import { AiGateway } from './AiGateway';
import { DevelopmentWorkspace } from './DevelopmentWorkspace';

const sections = { work: 'Работа', rooms: 'Локальные комнаты', network: 'Командное подключение', holst: 'Holst', kanban: 'Kanban', agents: 'Планирование ИИ', ai: 'AI Gateway' } as const;
const symbols = { work: '⌘', rooms: '▣', network: '⌁', holst: '◫', kanban: '▥', agents: '✦', ai: '◇' } as const;
type Section = keyof typeof sections;
const navigation = Object.keys(sections) as Section[];

export function App() {
  const [section, setSection] = useState<Section>('work');

  return (
    <div className={`app-shell${section === 'holst' ? ' holst-focus' : section === 'work' ? ' dev-focus' : section === 'kanban' || section === 'ai' || section === 'agents' ? ' dashboard-focus' : ''}`}
      onDragOver={(event) => { if (event.dataTransfer.types.includes('Files')) event.preventDefault(); }}
      onDrop={(event) => { if (event.dataTransfer.files.length) event.preventDefault(); }}>
      <nav className="sidebar" aria-label="Разделы приложения">
        <div className="brand"><span className="brand-mark" aria-hidden="true">LA</span><div>Local AI Studio</div></div>
        {navigation.map((key) => <button key={key} className={`nav-button ${section === key ? 'current-section' : ''}`} data-tooltip={sections[key]} aria-current={section === key ? 'page' : undefined} onClick={() => setSection(key)}><span className="nav-symbol" aria-hidden="true">{symbols[key]}</span><span className="nav-title">{sections[key]}</span></button>)}
      </nav>

      <main>
        <header className="topbar">
          <span>{sections[section]}</span>
          <select className="mobile-section" aria-label="Рабочее пространство" value={section} onChange={(event) => setSection(event.target.value as Section)}>{navigation.map((key) => <option key={key} value={key}>{sections[key]}</option>)}</select>
        </header>
        <div className="development-view"><DevelopmentWorkspace visible={section === 'work'} openBoard={() => setSection('kanban')} /></div>
        {section === 'ai' && <AiGateway />}
        {(section === 'holst' || section === 'kanban' || section === 'agents') && <PlanningWorkspace mode={section} />}
        {section === 'network' && <NetworkWorkspace />}
        {section === 'rooms' && <RoomWorkspace />}
      </main>
    </div>
  );
}
