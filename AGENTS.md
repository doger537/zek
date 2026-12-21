# Правила работы над Local AI Studio

## Контекст

Перед изменениями читать `README.md`, `docs/status.md` и документы соответствующего модуля. Исходные требования: `docs/requirements/master-prompt.txt`. Архитектурные решения: `docs/architecture/ADD.md`.

Текущая работа: Phase 6, `docs/architecture/PHASE6-integration.md`; Phase 7 не начинать без отдельного указания. Ручная приёмка P1.6 отложена. Для Holst/Kanban читать `docs/architecture/PHASE2-workspace.md`, для Gateway — `docs/architecture/PHASE3-ai-gateway.md`, для storage/network — контракты Phase 1. Применённые SQL migrations не переписывать. Local owner binding — административная граница OS user. Network transport использует session-checked repository methods; `Principal` нельзя брать из renderer/network payload.

## Последовательность

1. Выбрать небольшую задачу текущей фазы из `docs/roadmap.md`.
2. Проверить предпосылки и существующие изменения. Не перезаписывать чужую работу.
3. Изменить контракт и документацию до зависимых реализаций, если меняется поведение.
4. Реализовать рабочую логику, обработку ошибок и тесты.
5. Выполнить доступные проверки; явно записать, что не проверялось и почему.
6. Обновить `docs/status.md`. Не закрывать фазу без её критериев приёмки.

## Ограничения

- Backend/Core — Rust. Не заменять его временным Node/Python-сервером.
- Не делать фиктивные API/LLM/IDE-интеграции. Тестовые doubles допустимы только в тестах.
- Не выставлять сервер наружу до реализации защищённого транспорта, авторизации и RBAC.
- Не писать собственные криптографические алгоритмы. Использовать стандартные библиотеки и системные хранилища.
- Не хранить ключи, токены, приглашения или credentials в Git, логах и UI persistence.
- Не запускать произвольные команды из сообщений, контекста ИИ и файлов проекта.
- Не объявлять process timeout или worktree полноценной песочницей.
- Изменения main — только через проверяемую интеграцию с одобрением.
- Не устанавливать системные компоненты и не менять firewall без согласования.
- Не выбирать лицензии продукта и не публиковать репозиторий без решения владельца.

## Проверки

Сейчас: `npm ci`, `npm test`, `npm run test:ui`, `npm run build`, `npm run check:environment`, `npm audit`.
Rust workspace: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace --locked`.
Windows desktop: `npm run desktop:build`, затем `npm run test:desktop` и `npm run test:network`. Network smoke создаёт два настоящих desktop-процесса с разными БД и test-generated UUID entries в OS keyring; удаляет только эти entries. Оба smoke используют временный loopback CDP, не настоящие секреты пользователя. Отдельный JS linter пока не настроен; TypeScript check/tests не называются lint. Два процесса не выдавать за два физических компьютера.

Все пути в документации должны различать существующие и планируемые файлы. Draft-спецификация не равна реализации. Не делегировать работу дополнительным агентам без отдельного указания пользователя.
