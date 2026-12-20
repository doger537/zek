import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import { App } from './App';

describe('initial UI truthfulness', () => {
  it('renders the real workspace entry with a desktop-only empty state', () => {
    const html = renderToStaticMarkup(<App />);
    expect(html).toContain('Рабочий стол');
    expect(html).toContain('Запусти desktop-приложение');
    expect(html).toContain('Нет активных задач');
    expect(html).not.toContain('OpenCode завершил запрос');
  });
  it('renders a separate preview pane without fabricating a running server', () => {
    const html = renderToStaticMarkup(<App />);
    expect(html).toContain('Предпросмотр проекта');
    expect(html).not.toContain('Состояние системы');
    expect(html).not.toContain('Проверить Rust-ядро');
    expect(html).not.toContain('Phase 3');
    expect(html).not.toContain('<iframe');
  });
});
