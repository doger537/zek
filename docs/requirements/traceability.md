# Трассировка требований

Первоисточник: `master-prompt.txt` — неизменённая копия приложенного документа. Номера разделов соответствуют ему. Технические решения в ADD уточняют требования, но не означают реализацию.

SHA-256 сохранённого файла: `E2D4F5CDE884D2E9C8957F484511D01C02043BA28D7A7C641E89015453F91E9D`.

| Раздел ТЗ | Покрытие проектированием | План реализации |
| --- | --- | --- |
| 1. Роль и задача | ADD §1–4, AGENTS.md | Поэтапно, без фиктивных функций |
| 2. Концепция | README, ADD §1, §3 | Весь roadmap |
| 3. Host/Client, комната, роли | ADD §6–7, data-model Phase 1, security §2–3 | Phase 1 |
| 4A. Scheduler | ADD §10, state-machines | Phase 4; расширение 9 |
| 4B. Pre-review/Contract Linter | ADD §10–11, data-model Phase 6 | Phase 6 |
| 4C. Test Runner | ADD §11, §13; security §6 | Phase 6 |
| 4D. Auto-Integrator/dependencies | ADD §11, state-machines §4 | Phase 6; зависимости только по policy/approval |
| 4E. Recovery | ADD §7, §14; state-machines | Базовый recovery 1; execution recovery 5–6 |
| 5. Мультиагентная система | ADD §8–10, scoped context/data-model | Phase 4 и 6 |
| 6. AI Gateway/три режима/ключи | ADD §8, security §5 | Phase 3; конкретный external adapter 5 |
| 7. Bridge/LASP | ADD §9, LASP-v0.1.md, JSON Schema | Phase 5 |
| 8. Git/параллельная разработка | ADD §11, data-model Phase 6 | Phase 6 |
| 9. Holst | ADD §12, data-model Phase 2 | Phase 2 |
| 10. Kanban | state-machines §1, data-model Phase 2 | Phase 2 |
| 11. Development | ADD §4, §11; roadmap Phase 6 | Phase 6 |
| 12. Preview | ADD §13, security §6 | Phase 7; visual feedback 9 |
| 13. Presentation | ADD §12, data-model Phase 8 | Phase 8 |
| 14. Единое состояние/синхронизация | ADD §7, data-model Phase 1 | Базовое ядро 1, расширение по фазам |
| 15. Безопасность | THREAT-MODEL.md | С Phase 1; gate до сети/исполнения |
| 16. Стек | ADD §2–5 | Rust/Tauri/React; дополнительные зависимости только по задаче |
| 17. Структура приложения | ADD §3–5 | UI capabilities появляются по готовности функций |
| 18. Интерфейс | Ниже — UI baseline | Начиная с Phase 1 |
| 19. Полный сценарий | ADD §1, roadmap phase demos | Поэтапная проверка; сквозная после Phase 8 |
| 20. Девять фаз | roadmap.md | Без перестановки major gates |
| 21. Правила | AGENTS.md, ADD, security | Обязательны для всех изменений |
| 22. Первый результат | Материалы ниже | Этап 0 перед Phase 1 |

## UI baseline из раздела 18

Тёмный минималистичный desktop UI: фон `#0E1013`, панели `#14161A`, границы `#22252B`, текст `#E8EAF0` / `#8A909B`. Акценты: tools `#3B82F6`, AI review `#8B5CF6`, спокойный зелёный для подтверждённого success. Компактность не должна ухудшать keyboard navigation, focus и контраст. Различать disconnected, pending, failed, unavailable и committed.

Без неона, случайных градиентов, выдуманных процентов, демонстрационных online-агентов и пустых декоративных панелей. Навигация будущих пространств скрыта или явно обозначена как недоступная — не имитирует рабочую функцию.

## Проверка 14 архитектурных результатов раздела 22

| Результат | Документ |
| --- | --- |
| 1. ADD | `../architecture/ADD.md` |
| 2. Схема компонентов | ADD §3 |
| 3. Каталоги | ADD §5 |
| 4. Host/Client | ADD §6–7 |
| 5. AI Gateway | ADD §8 |
| 6. External Agent Bridge | ADD §9 |
| 7. LASP | `../protocols/LASP-v0.1.md`, `../../contracts/lasp/v0.1.schema.json` |
| 8. Модели данных | `../architecture/data-model.md` |
| 9. Жизненный цикл задач | `../architecture/state-machines.md` §1–2 |
| 10. Жизненный цикл агента | Там же §3 |
| 11. Git-интеграция | ADD §11, state-machines §4 |
| 12. Безопасность | `../security/THREAT-MODEL.md` |
| 13. План фаз | `../roadmap.md` |
| 14. Риски/ограничения | ADD §16, security, `../status.md` |

## Фактическое покрытие Phase 1

Реализованы P1.1–P1.5: Tauri/Rust, local rooms/SQLite, HTTPS/WSS Host/Client, invitation/session auth, preset roles/change/revoke, общий chat, snapshot/replay/ACK/reconnect, OS keyring, backup/restore и аудит. Конкретные контракты: `../architecture/PHASE1-network.md`, `../../contracts/room/openapi.json`, `../../contracts/room/sync.schema.json`.

P1.6: автоматические Windows/multi-process checks пройдены; **ручная демонстрация двух физических компьютеров и Linux/macOS platform builds не выполнены**. Checklist: `../phase1-acceptance.md`. Настраиваемые permission sets/multi-role/ownership transfer и full history pagination не реализованы. Рабочий объём Holst/Kanban описан в `../architecture/PHASE2-workspace.md`. Phase 3: OpenAI/OpenAI-compatible/Anthropic/Gemini/DeepSeek, локальный учёт стоимости и общий пул с подтверждением владельца, ручной Personal API. Контракт: `../architecture/PHASE3-ai-gateway.md`. Автоматические IDE-адаптеры и реальная проверка платных API пока не выполнены.
